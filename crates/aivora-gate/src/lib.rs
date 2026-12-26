//! The single permission gate. Every tool call passes through here
//! before it runs; there is no second path. Decisions are recorded so
//! a session can be audited after the fact.
//!
//! # How a decision is reached
//!
//! [`Gate::decide`] (and friends) evaluate a [`CallRequest`] through
//! these layers, in order; the first layer that decides wins and is
//! named in the [`Verdict`] and the [`DecisionRecord`]:
//!
//! 1. **Blocklist** — a small set of catastrophic shell commands
//!    (recursive delete of a root/home/system directory, `format`,
//!    `mkfs`, `dd` onto a device, fork bombs) is denied in every
//!    mode. No rule or grant can allow it. Best-effort pattern
//!    matching, not a sandbox; see the `blocklist` module.
//! 2. **Pattern rules** — config rules with an argument pattern, e.g.
//!    `bash(git status*)`, `write(~/secrets/*)`, `grep(*)`. The glob
//!    is matched against the call's main argument (command, path, or
//!    search pattern). Pattern rules beat plain tool rules; among
//!    matching pattern rules the strongest decision wins
//!    (deny > ask > allow). Bash patterns are evaluated per shell
//!    segment (split on `;`, `&&`, `||`, `|`, `&`, newline, outside
//!    quotes): a deny/ask pattern matching any segment decides, while
//!    an allow pattern decides only if *every* segment matches an
//!    allow pattern and the command contains no substitution.
//! 3. **Plain rules** — config rules naming a tool only (`write`,
//!    `read*`, `*`). The most specific match wins (exact name over
//!    glob over `*`; ties keep config order), so a `*` rule cannot
//!    shadow a tool-specific one regardless of map ordering.
//! 4. **Session grants** — "accept all <group> for this session"
//!    (groups: file edits, bash, web, and one MCP server's table at a
//!    time). A grant satisfies the ask that the mode would otherwise
//!    raise; it does not override an explicit rule, the blocklist, or a
//!    read-only/plan mode.
//! 5. **Mode** — the session posture: `read-only`, `ask` (default),
//!    `accept-edits`, `full-access`, `plan` (read-only behaviour;
//!    plan approval itself lives outside the gate). See [`Mode`].
//!
//! # MCP tools
//!
//! A tool an MCP server advertises is called `mcp__<server>__<tool>` and is
//! [`ToolKind::Mcp`]. It is not a read, whatever it is named: a schema says
//! what a tool's arguments are, never what the tool does, and the same server
//! may offer one tool that reads a file and another that writes one, reaches
//! the network or starts a process. So the modes treat an MCP call the way
//! they treat a shell command — `ask` and `accept-edits` ask, `read-only` and
//! `plan` refuse it, `full-access` allows it — and a rule is what opens it in
//! the two cautious modes.
//!
//! The rules name the server and the tool rather than the qualified name:
//! `mcp(git/status)` for one tool, `mcp(git/*)` for one server's whole table,
//! `mcp(*)` for every server, and a bare `mcp` that means `mcp(*)`. The glob
//! is the same one every other rule uses, so `*` means what it already means.
//!
//! Between the rule layers and the mode, a caller may run pre-tool
//! hooks: [`Gate::hard_deny`] exposes layers 1-3's deny (blocklist
//! and deny rules, which no hook can override), a hook may then
//! veto anything else via [`Gate::decide_hook_blocked`] (its block
//! beats a rule/mode/grant allow), and a hook allow is only "no
//! objection" — grants, mode and the approver still decide.
//! 6. **Approver** — an `ask` verdict is put to the approver callback
//!    if one is supplied. With nobody to approve (approver marked
//!    unavailable, e.g. print mode without `--yes`) the verdict
//!    becomes a deny that names the rule/flag that would allow it.
//!
//! # Fail-closed contract
//!
//! Anything the gate cannot classify or inspect asks or denies; it
//! never silently allows. [`Gate::decide_logged`] writes the decision
//! record to a JSONL file *before* returning the verdict: if that
//! write fails it returns `Err` and no verdict, and the caller must
//! not run the tool. Callers using [`Gate::append_log_jsonl`]
//! directly must likewise treat a write error as a denial.

mod blocklist;
mod glob;
mod sha256;
mod shell;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

pub use blocklist::blocklist_hit;
pub use glob::glob_match;
pub use sha256::sha256_hex;
pub use shell::{
    check_read_only_bash, check_read_only_bash_for, split_segments, split_segments_for, ShellKind,
};

// ---------------------------------------------------------------------------
// Decisions, modes, layers, grants
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

impl Decision {
    pub fn as_str(&self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Ask => "ask",
            Decision::Deny => "deny",
        }
    }

    /// Strength ordering used when several pattern rules match:
    /// deny > ask > allow.
    fn rank(&self) -> u8 {
        match self {
            Decision::Allow => 1,
            Decision::Ask => 2,
            Decision::Deny => 3,
        }
    }
}

impl FromStr for Decision {
    type Err = RuleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().as_str() {
            "allow" => Ok(Decision::Allow),
            "ask" => Ok(Decision::Ask),
            "deny" => Ok(Decision::Deny),
            other => Err(RuleError(format!(
                "unknown decision `{other}` (expected allow|ask|deny)"
            ))),
        }
    }
}

/// Session permission posture.
///
/// - `ReadOnly`: read/search/list tools allowed; write/edit denied;
///   bash only for an allowlist of inspecting commands (`dir`,
///   `type`, `cat`, `ls`, `pwd`, `echo`, `findstr`, `grep`, and
///   read-only git subcommands `status`/`log`/`diff`/`show`/`branch`
///   in listing form), with redirection, assignments, substitution
///   and unknown commands refused. Web and unknown tools denied.
/// - `Ask` (default): rules decide; built-in defaults allow
///   read/search/list and ask for write/edit, bash, web and unknown
///   tools.
/// - `AcceptEdits`: like `Ask`, but write/edit inside the workspace
///   root (the git root containing the cwd, else the cwd;
///   symlink-resolved where feasible) is allowed without asking.
///   Edits outside the root, and edits touching `.git/` or `.env*`
///   paths anywhere, still ask.
/// - `FullAccess`: everything allowed except the hard blocklist.
/// - `Plan`: read-only behaviour while a plan is being formed. The
///   gate only exposes the mode; presenting/approving a plan is the
///   caller's concern.
///
/// Caveat: explicit config rules (layers 2-3) are evaluated before
/// the mode, so an allow rule beats `ReadOnly`/`Plan` — a rule is
/// the user's own standing instruction, and `write: allow` in
/// config means edits run even in read-only mode. Remove or deny
/// the rule if that is not intended. The one thing no rule can
/// override is the hard blocklist (layer 1): a plain or pattern
/// allow never resurrects a blocklisted command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    ReadOnly,
    #[default]
    Ask,
    AcceptEdits,
    FullAccess,
    Plan,
}

impl Mode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Mode::ReadOnly => "read-only",
            Mode::Ask => "ask",
            Mode::AcceptEdits => "accept-edits",
            Mode::FullAccess => "full-access",
            Mode::Plan => "plan",
        }
    }

    /// True for `read-only` and `plan` (identical gate behaviour).
    pub fn is_read_only(&self) -> bool {
        matches!(self, Mode::ReadOnly | Mode::Plan)
    }
}

impl FromStr for Mode {
    type Err = RuleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().replace('_', "-").as_str() {
            "read-only" | "readonly" | "ro" => Ok(Mode::ReadOnly),
            "ask" | "default" => Ok(Mode::Ask),
            "accept-edits" | "acceptedits" | "edits" => Ok(Mode::AcceptEdits),
            "full-access" | "fullaccess" | "full" => Ok(Mode::FullAccess),
            "plan" => Ok(Mode::Plan),
            other => Err(RuleError(format!(
                "unknown mode `{other}` (expected read-only|ask|accept-edits|full-access|plan)"
            ))),
        }
    }
}

/// Which layer produced a decision. Recorded on every verdict/record
/// so an audit can tell a configured rule from a mode default from a
/// human approval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    Rule,
    #[default]
    Mode,
    Grant,
    Blocklist,
    Approver,
    NoApprover,
    /// A pre-tool hook vetoed the call (see
    /// [`Gate::decide_hook_blocked`]).
    Hook,
}

impl Layer {
    pub fn as_str(&self) -> &'static str {
        match self {
            Layer::Rule => "rule",
            Layer::Mode => "mode",
            Layer::Grant => "grant",
            Layer::Blocklist => "blocklist",
            Layer::Approver => "approver",
            Layer::NoApprover => "no_approver",
            Layer::Hook => "hook",
        }
    }
}

/// A group of tools the user can accept wholesale for the session
/// ("accept all file edits / bash / web / mcp for this session").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GrantGroup {
    FileEdits,
    Bash,
    Web,
    /// Every MCP tool this session, whichever server offers it.
    ///
    /// Written by a grant that named no server — the shape a stored session has
    /// when the answer covers the whole surface — so it is what a bare `mcp` rule
    /// means applied to grants, and `mcp(*)` is the config spelling of the same
    /// thing.
    Mcp,
    /// One MCP server's whole table, by the id its qualified names carry.
    ///
    /// The server is part of the group because "always" is answered about one
    /// tool on one screen: accepting `mcp__git__status` says the reader trusts
    /// `git`, and says nothing about the server beside it in the list. One flag
    /// for the whole prefix would hand every other server's tools over on the
    /// strength of that answer, which is more than the question asked.
    /// What the group must not do is stand for more than it says: it opens MCP
    /// tools and nothing else, so accepting one server's tools never turns a
    /// shell command or a file edit into a silent pass.
    McpFor(String),
}

impl GrantGroup {
    /// The group in the spelling a config and a log use: `file-edits`, `bash`,
    /// `web`, `mcp`, and `mcp(<server>)` for one server's table.
    pub fn as_str(&self) -> String {
        match self {
            GrantGroup::FileEdits => "file-edits".to_string(),
            GrantGroup::Bash => "bash".to_string(),
            GrantGroup::Web => "web".to_string(),
            GrantGroup::Mcp => "mcp".to_string(),
            GrantGroup::McpFor(server) => format!("mcp({server})"),
        }
    }

    /// The grant group a tool belongs to, if any.
    /// The group a tool's approval is remembered under.
    ///
    /// Deleting and moving are grouped with editing: `file-edits` already means
    /// "this session may change the workspace", so one group keeps the config
    /// surface a caller already knows. A separate delete group would need its own
    /// key, parsing and docs for an approval nobody asked to give apart.
    ///
    /// An MCP tool is grouped under the server its qualified name carries, which
    /// every name of that kind has: `classify_tool` reports [`ToolKind::Mcp`] only
    /// for a name with a server and a tool in it, so the group always names one.
    pub fn for_tool(tool: &str) -> Option<GrantGroup> {
        match classify_tool(tool) {
            ToolKind::Write | ToolKind::Delete | ToolKind::Move => Some(GrantGroup::FileEdits),
            ToolKind::Bash => Some(GrantGroup::Bash),
            ToolKind::Web => Some(GrantGroup::Web),
            ToolKind::Mcp => {
                mcp_parts(tool).map(|(server, _)| GrantGroup::McpFor(server.to_string()))
            }
            _ => None,
        }
    }
}

impl FromStr for GrantGroup {
    type Err = RuleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_lowercase().replace('_', "-").as_str() {
            "file-edits" | "edits" | "files" => Ok(GrantGroup::FileEdits),
            "bash" | "shell" => Ok(GrantGroup::Bash),
            "web" => Ok(GrantGroup::Web),
            // A bare `mcp` is the whole surface, since a config that names no
            // server has not been told which server to leave alone. A group for
            // one server comes from [`GrantGroup::for_tool`], where the name it
            // was asked about is in hand.
            "mcp" => Ok(GrantGroup::Mcp),
            other => Err(RuleError(format!(
                "unknown grant group `{other}` (expected file-edits|bash|web|mcp)"
            ))),
        }
    }
}

/// Which MCP servers a session's "always" answers cover.
///
/// Named servers rather than one flag, because a grant recorded from
/// `mcp__git__status` must open `git`'s table and no other server's. `all` is the
/// part that is not a name: it is what the whole surface means, and it is also
/// what the field meant before it held names — a stored `"mcp": true` — so a
/// session saved by an earlier build keeps the grant it was given. Keeping
/// "every server" apart from the names, rather than spelling it as a wildcard
/// entry, is what lets a server called `*` (or anything else) stay one server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpGrant {
    all: bool,
    servers: BTreeSet<String>,
}

impl McpGrant {
    /// Whether the grant covers every server, including ones a config adds later.
    pub fn covers_all(&self) -> bool {
        self.all
    }

    /// The servers granted by name, in the order a `BTreeSet` keeps.
    pub fn servers(&self) -> impl Iterator<Item = &str> {
        self.servers.iter().map(String::as_str)
    }

    /// Grants nothing: no server, and not the whole surface either.
    pub fn is_empty(&self) -> bool {
        !self.all && self.servers.is_empty()
    }

    /// Grant one server's table.
    pub fn grant(&mut self, server: &str) {
        self.servers.insert(server.to_string());
    }

    /// Grant every server's table.
    pub fn grant_all(&mut self) {
        self.all = true;
    }

    /// Take one server's table back.
    pub fn revoke(&mut self, server: &str) {
        self.servers.remove(server);
    }

    /// Take the whole surface back: the names go with the flag, because a
    /// `mcp(*)` that has been revoked opening `git` would be the revoke failing.
    pub fn revoke_all(&mut self) {
        self.all = false;
        self.servers.clear();
    }

    /// Whether `server`'s tools are granted, by name or through the flag.
    pub fn covers(&self, server: &str) -> bool {
        self.all || self.servers.contains(server)
    }
}

/// The stored form, and the reason it is not derived: the field was one boolean
/// before it held names, so a blob that says `"mcp": true` has to load as "every
/// server" and one that says `"mcp": ["git"]` as that one server. Written back as
/// `true` when it covers everything, so a reader of the record sees the same
/// shape whichever build wrote it, and as the list of names otherwise.
impl Serialize for McpGrant {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.all {
            serializer.serialize_bool(true)
        } else {
            self.servers.serialize(serializer)
        }
    }
}

impl<'de> Deserialize<'de> for McpGrant {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        /// The two shapes the field has ever had. `untagged`, so each is read by
        /// what it is rather than by a tag that the boolean never carried.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Stored {
            /// A blob from the build that had one `mcp` flag.
            All(bool),
            /// The servers granted by name.
            Named(BTreeSet<String>),
        }
        Ok(match Stored::deserialize(deserializer)? {
            Stored::All(all) => McpGrant {
                all,
                servers: BTreeSet::new(),
            },
            Stored::Named(servers) => McpGrant {
                all: false,
                servers,
            },
        })
    }
}

/// Serializable session-grant state. The gate holds one of these;
/// persisting/restoring it across processes is the runtime's concern
/// (serialize with serde, restore via [`Gate::set_grants`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantSet {
    #[serde(default)]
    pub file_edits: bool,
    #[serde(default)]
    pub bash: bool,
    #[serde(default)]
    pub web: bool,
    /// Which MCP servers this session may call. A field that held a single flag
    /// before it held names, and `default`, so the blobs a previous build wrote
    /// still load — the boolean ones as every server.
    #[serde(default)]
    pub mcp: McpGrant,
}

impl GrantSet {
    pub fn grant(&mut self, group: GrantGroup) {
        match group {
            GrantGroup::FileEdits => self.file_edits = true,
            GrantGroup::Bash => self.bash = true,
            GrantGroup::Web => self.web = true,
            GrantGroup::Mcp => self.mcp.grant_all(),
            GrantGroup::McpFor(server) => self.mcp.grant(&server),
        }
    }

    pub fn revoke(&mut self, group: GrantGroup) {
        match group {
            GrantGroup::FileEdits => self.file_edits = false,
            GrantGroup::Bash => self.bash = false,
            GrantGroup::Web => self.web = false,
            GrantGroup::Mcp => self.mcp.revoke_all(),
            GrantGroup::McpFor(server) => self.mcp.revoke(&server),
        }
    }

    pub fn contains(&self, group: &GrantGroup) -> bool {
        match group {
            GrantGroup::FileEdits => self.file_edits,
            GrantGroup::Bash => self.bash,
            GrantGroup::Web => self.web,
            GrantGroup::Mcp => self.mcp.covers_all(),
            GrantGroup::McpFor(server) => self.mcp.covers(server),
        }
    }

    /// Everything granted, the named servers included, one entry each.
    pub fn granted_groups(&self) -> Vec<GrantGroup> {
        let mut groups: Vec<GrantGroup> =
            [GrantGroup::FileEdits, GrantGroup::Bash, GrantGroup::Web]
                .into_iter()
                .filter(|group| self.contains(group))
                .collect();
        if self.mcp.covers_all() {
            // The flag says every server, named ones included, so it is the one
            // entry that describes the surface rather than the names it covers.
            groups.push(GrantGroup::Mcp);
        } else {
            groups.extend(
                self.mcp
                    .servers()
                    .map(|server| GrantGroup::McpFor(server.to_string())),
            );
        }
        groups
    }
}

/// Coarse tool classification driving mode defaults and grant groups.
/// Unknown tools are treated fail-closed (ask, or deny in read-only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Search,
    List,
    /// Plan/task-list bookkeeping (`todo`); no filesystem or
    /// network effect, so every mode allows it without asking.
    Todo,
    Write,
    /// Removing a path. A write to the file system like `Write`, but nothing can
    /// bring back what it took, so the modes name it on its own.
    Delete,
    /// Moving or renaming a path: the source is gone and the destination has
    /// appeared, which is neither a plain edit nor a plain delete.
    Move,
    Bash,
    Web,
    /// A tool an MCP server advertises, called `mcp__<server>__<tool>`.
    ///
    /// Its own class rather than an unknown name, because the decisions are its
    /// own: it is decided like a shell command (never like a read) and it has
    /// rules of its own that name a server and a tool.
    Mcp,
    Unknown,
}

/// The prefix every MCP tool's qualified name carries.
///
/// Repeated here rather than read from the client crate, for the reason
/// [`canonical_tool`] repeats the tool names: it is the spelling of a name that
/// arrives as a string, and taking it from the crate that builds the client
/// would put an HTTP client and an async runtime under the layer that has to
/// answer "may this run" in a few microseconds. The two-line split below is the
/// whole of what this crate needs to know about the naming, and
/// `aivora_mcp::parse_tool_name` is the other side of it.
const MCP_PREFIX: &str = "mcp__";

/// What separates the server from the tool in a qualified name.
const MCP_SEPARATOR: &str = "__";

/// The server and the tool a qualified MCP name is built from.
///
/// `None` for any name that is not one, including a prefix with a half missing.
/// The halves come back exactly as the name spells them, which is the spelling
/// a rule has to match and a person has to be able to write down.
pub fn mcp_parts(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix(MCP_PREFIX)?;
    let (server, tool) = rest.split_once(MCP_SEPARATOR)?;
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    Some((server, tool))
}

/// What a rule and a decision record call one MCP tool: `<server>/<tool>`.
///
/// The qualified name is how a call is addressed; the slash form is how it is
/// named in a rule and shown in a record. Both halves of a qualified name are
/// normalised without a double underscore, so the separator can be found again
/// on the way back. A name that is not qualified comes back unchanged, which is
/// what the summary of an unclassifiable call should say anyway.
fn mcp_subject(name: &str) -> String {
    match mcp_parts(name) {
        Some((server, tool)) => format!("{server}/{tool}"),
        None => name.to_string(),
    }
}

pub fn classify_tool(tool: &str) -> ToolKind {
    // Before the spellings below, and case-sensitively: `mcp__` is a prefix this
    // workspace puts on a name, not a name a config or a model made up, so a
    // name that carries it is an MCP tool and nothing else.
    if mcp_parts(tool).is_some() {
        return ToolKind::Mcp;
    }
    match tool.to_lowercase().as_str() {
        // New spellings first, then the pre-rename aliases aivora-tools still
        // answers to: both take the same class, so a stored session and a new
        // call are decided the same way.
        "read" | "read_file" | "view" | "view_file" | "cat" => ToolKind::Read,
        "read_lines" | "read_start" | "read_end" | "read_numbered" | "count_file"
        | "list_symbols" => ToolKind::Read,
        "file_info" | "compare_files" | "sort_lines" | "unique_lines" | "select_columns"
        | "translate_chars" | "query_json" | "process_fields" | "convert_encoding"
        | "path_file_name" | "path_dir_name" | "resolve_path" | "dir_size" | "find_program"
        | "hash_file" => ToolKind::Read,
        "grep" | "search_text" | "glob" | "find_files" | "search" | "find" | "ripgrep" => {
            ToolKind::Search
        }
        "ls" | "list_dir" | "list" | "list_files" | "dir" => ToolKind::List,
        "todo" | "update_todos" | "todos" | "todo_write" => ToolKind::Todo,
        "write" | "write_file" | "edit" | "edit_file" | "create" | "create_file" | "mkdir"
        | "make_dir" | "copy_path" | "stamp_path" | "write_many_files" | "patch"
        | "apply_patch" => ToolKind::Write,
        "delete" | "delete_file" | "remove" | "delete_path" | "rm" => ToolKind::Delete,
        "move" | "rename" | "move_path" => ToolKind::Move,
        "bash" | "shell" | "exec" | "run" | "run_command" | "terminal" => ToolKind::Bash,
        // Reading a job is reading: it changes nothing, so the cautious modes
        // let a reader see what a command that outlived its `shell` timeout
        // said, which is the only way to know whether to stop it.
        "job_output" | "job_list" => ToolKind::Read,
        // Stopping a job ends a process, and a job only exists because a
        // `shell` call was approved earlier. It carries no `command` to inspect,
        // so `read-only` and `plan` refuse it by name instead.
        "job_stop" => ToolKind::Bash,
        "web" | "web_fetch" | "web_search" | "fetch" | "fetch_url" | "http" | "http_get"
        | "browse" => ToolKind::Web,
        _ => ToolKind::Unknown,
    }
}

/// Whether `tool` reads, lists or ends a background job.
///
/// The two readers are `ToolKind::Read` and run freely; the one that ends a
/// process is `ToolKind::Bash` and carries no command line, so the read-only
/// checker has nothing to inspect and `read-only`/`plan` refuse it by name
/// rather than through that checker.
pub fn is_job_control(tool: &str) -> bool {
    matches!(
        tool.to_lowercase().as_str(),
        "job_output" | "job_list" | "job_stop"
    )
}

/// Whether `tool` ends a background job rather than reading one.
pub fn is_job_stop(tool: &str) -> bool {
    tool.to_lowercase() == "job_stop"
}

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleError(pub String);

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for RuleError {}

/// One configured rule. `tool` is either a plain tool glob (`write`,
/// `read*`, `*`) or a pattern rule key `tool(pattern)` such as
/// `bash(git status*)`, `write(~/secrets/*)` or `grep(*)`. The glob
/// in a pattern rule is matched against the call's main argument:
/// the command for bash, the path for file tools, the pattern for
/// search tools, the URL for web tools.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub tool: String,
    pub decision: Decision,
}

impl Rule {
    pub fn new(tool: impl Into<String>, decision: Decision) -> Self {
        Self {
            tool: tool.into(),
            decision,
        }
    }

    pub fn pattern(
        tool: impl Into<String>,
        pattern: impl Into<String>,
        decision: Decision,
    ) -> Self {
        Self {
            tool: format!("{}({})", tool.into(), pattern.into()),
            decision,
        }
    }

    /// Parse a config key (`bash(git status*)` or `write`) with an
    /// already-parsed decision.
    pub fn parse_key(key: &str, decision: Decision) -> Result<Self, RuleError> {
        let key = key.trim();
        if key.is_empty() {
            return Err(RuleError("empty rule key".to_string()));
        }
        match key.find('(') {
            Some(open) => {
                if !key.ends_with(')') || key.len() < open + 2 {
                    return Err(RuleError(format!(
                        "malformed pattern rule `{key}` (expected tool(pattern))"
                    )));
                }
                let tool = &key[..open];
                let pattern = &key[open + 1..key.len() - 1];
                if tool.is_empty() || tool.contains(char::is_whitespace) {
                    return Err(RuleError(format!(
                        "malformed pattern rule `{key}` (bad tool name)"
                    )));
                }
                if pattern.is_empty() {
                    return Err(RuleError(format!(
                        "malformed pattern rule `{key}` (empty pattern)"
                    )));
                }
                Ok(Self {
                    tool: key.to_string(),
                    decision,
                })
            }
            None => {
                if key.contains(')') || key.contains(char::is_whitespace) {
                    return Err(RuleError(format!("malformed rule key `{key}`")));
                }
                Ok(Self {
                    tool: key.to_string(),
                    decision,
                })
            }
        }
    }

    /// Parse a config key/value pair, e.g. (`bash(git status*)`,
    /// `"allow"`), as it appears in a config map.
    pub fn from_key_value(key: &str, value: &str) -> Result<Self, RuleError> {
        Self::parse_key(key, value.parse::<Decision>()?)
    }

    /// The tool part of the key (`bash` for `bash(git status*)`).
    pub fn tool_name(&self) -> &str {
        match self.tool.find('(') {
            Some(open) => &self.tool[..open],
            None => &self.tool,
        }
    }

    /// The argument pattern, if this is a pattern rule. The pattern
    /// runs to the *last* `)`, so patterns may contain parentheses.
    pub fn pattern_str(&self) -> Option<&str> {
        let open = self.tool.find('(')?;
        if self.tool.ends_with(')') && self.tool.len() > open + 1 {
            Some(&self.tool[open + 1..self.tool.len() - 1])
        } else {
            None
        }
    }

    pub fn is_pattern(&self) -> bool {
        self.pattern_str().is_some()
    }

    /// Canonical config key for this rule.
    pub fn key(&self) -> &str {
        &self.tool
    }
}

/// Build rules from a config map of `key -> decision`, e.g.
/// `{ "bash(git status*)": "allow", "write(~/secrets/*)": "deny" }`.
pub fn rules_from_map(map: &BTreeMap<String, String>) -> Result<Vec<Rule>, RuleError> {
    map.iter()
        .map(|(k, v)| Rule::from_key_value(k, v))
        .collect()
}

/// The advertised name for a tool, whatever spelling the caller used.
///
/// The tools were renamed, and an old spelling still answers to the same
/// tool, so `bash` and `shell` are one tool with two names. This table is a
/// mirror of `aivora_tools::canonical`, deliberately duplicated: `aivora-tools`
/// depends on this crate, so calling into it from here would be a cycle.
///
/// It maps exact names only, and it is only half of rule matching. A rule key
/// is a *glob* over tool names, so canonicalising the key would break the
/// globs a config already contains: `ba*` must keep governing the shell, and
/// it does not match `shell`. Rule matching therefore tests the key against
/// every spelling of the called tool — see [`any_spelling_matches`] — and
/// never rewrites the key.
///
/// Nothing user-facing goes through this: a decision record, its reason and
/// its subject all keep the name the model actually sent.
fn canonical_tool(name: &str) -> &str {
    match name {
        "read" => "read_file",
        "write" => "write_file",
        "edit" => "edit_file",
        "bash" => "shell",
        "grep" => "search_text",
        "glob" => "find_files",
        "ls" => "list_dir",
        "todo" => "update_todos",
        _ => name,
    }
}

/// The pre-rename spelling of an advertised tool, when it has one.
///
/// The inverse of [`canonical_tool`] for the eight tools that were renamed.
/// Everything else returns `None` — in particular the six readers
/// (`read_lines`, `read_start`, `read_end`, `read_numbered`, `count_file`,
/// `list_symbols`), which were never released under another name, so a rule
/// keyed `sl*` or `he*` does not start governing them.
fn legacy_tool(name: &str) -> Option<&str> {
    match name {
        "read_file" => Some("read"),
        "write_file" => Some("write"),
        "edit_file" => Some("edit"),
        "shell" => Some("bash"),
        "search_text" => Some("grep"),
        "find_files" => Some("glob"),
        "list_dir" => Some("ls"),
        "update_todos" => Some("todo"),
        _ => None,
    }
}

/// Whether a rule key names this call, under any spelling of the tool.
///
/// A rule key is a glob over spellings, not over canonical names: the name the
/// model sent, the advertised name, and the pre-rename name are all tested, so
/// `ba*` governs `shell` and `bash` alike, `sh*` governs both, and `*` still
/// governs everything. Rewriting the key instead would break every glob a
/// config already holds (`ba*`, `gr*`, `gl*`, `to*` do not match the new
/// names), which is how a deny would evaporate.
fn any_spelling_matches(rule_key: &str, called: &str) -> bool {
    let canonical = canonical_tool(called);
    glob_match(rule_key, called)
        || glob_match(rule_key, canonical)
        || legacy_tool(canonical).is_some_and(|old| glob_match(rule_key, old))
        // A bare `mcp` is the one spelling no glob test reaches: every MCP name
        // begins with it and goes on, so `mcp` matches none of them literally.
        // It is read the way a person writing it in a config means it — "every
        // MCP tool" — which is what keeps it a rule about a whole surface
        // rather than a glob that happens to share a prefix with names.
        || (mcp_parts(called).is_some() && rule_key.trim() == "mcp")
}

/// Specificity of a plain tool rule for ordering matches: an exact
/// name beats a glob, a longer glob beats a shorter one, `*` is last.
///
/// An exact rule scores `1000 + name length`, which settles the one case where
/// a config names the same tool twice under its two spellings: `bash` and
/// `shell` are one tool, the advertised spelling is the longer name, so it is
/// the more specific rule and it wins whatever order the two are written in.
/// A config that contradicts itself therefore resolves toward the advertised
/// name — a deny there is never weakened by an older allow, and an allow there
/// wins over an older deny. Deliberate, not incidental: it is deterministic,
/// and preferable to the order-dependent tie it replaced.
fn plain_specificity(tool_glob: &str) -> usize {
    let literal_len = tool_glob
        .chars()
        .take_while(|c| !matches!(c, '*' | '?' | '['))
        .count();
    let is_exact = literal_len == tool_glob.chars().count();
    if is_exact {
        1000 + literal_len
    } else {
        literal_len
    }
}

/// Serializable gate configuration, for the binary/config layer to
/// fill from a config file. All fields default: `ask` mode, no
/// rules, workspace root discovered from the cwd.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GateConfig {
    #[serde(default)]
    pub mode: Mode,
    /// Rule key -> `allow`|`ask`|`deny`, e.g.
    /// `{ "bash(git status*)": "allow", "write": "ask" }`.
    #[serde(default)]
    pub rules: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<PathBuf>,
}

// ---------------------------------------------------------------------------
// Calls, verdicts, records
// ---------------------------------------------------------------------------

/// Identifiers copied onto decision records when the caller has them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CallContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
}

impl CallContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_session(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = Some(session_id.into());
        self
    }

    pub fn with_turn(mut self, turn: u64) -> Self {
        self.turn_id = Some(turn.to_string());
        self
    }

    pub fn with_turn_id(mut self, turn_id: impl Into<String>) -> Self {
        self.turn_id = Some(turn_id.into());
        self
    }

    pub fn with_call(mut self, call_id: impl Into<String>) -> Self {
        self.call_id = Some(call_id.into());
        self
    }
}

/// One tool call presented to the gate. `subject` is the call's main
/// argument (command / path / search pattern / URL) used for pattern
/// rules, mode checks and the blocklist; `extra_subjects` holds the rest of a
/// call's path arguments, because a comparison reads two files and a rule that
/// names either side must decide the call. `args` is the full argument object,
/// used only for its SHA-256 fingerprint in the record — argument values are
/// never written to the log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallRequest {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Every further path the call carries, after `subject`. Empty for the
    /// single-path tools, which behave exactly as they did before it existed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_subjects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<serde_json::Value>,
    #[serde(default)]
    pub context: CallContext,
}

impl CallRequest {
    pub fn new(tool: impl Into<String>) -> Self {
        Self {
            tool: tool.into(),
            subject: None,
            extra_subjects: Vec::new(),
            args: None,
            context: CallContext::default(),
        }
    }

    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    /// Attach one more path the call carries, after the first.
    pub fn with_extra_subject(mut self, subject: impl Into<String>) -> Self {
        self.extra_subjects.push(subject.into());
        self
    }

    /// Every path (or command, pattern, host) this call carries, the main one
    /// first. A single-path call yields exactly one, so nothing that predates
    /// the second subject changes behaviour.
    pub fn subjects(&self) -> Vec<&str> {
        let mut all: Vec<&str> = self.subject.as_deref().into_iter().collect();
        all.extend(self.extra_subjects.iter().map(String::as_str));
        all
    }

    /// Attach the full arguments; the subjects are extracted from them
    /// (command/path/pattern/url, by tool kind) if no subject is set yet, and a
    /// file tool's further paths are kept as extra subjects.
    pub fn with_args(mut self, args: serde_json::Value) -> Self {
        if self.subject.is_none() {
            let mut subjects = extract_subjects(&self.tool, &args);
            if !subjects.is_empty() {
                self.subject = Some(subjects.remove(0));
                self.extra_subjects = subjects;
            }
        }
        self.args = Some(args);
        self
    }

    pub fn with_context(mut self, context: CallContext) -> Self {
        self.context = context;
        self
    }

    pub fn kind(&self) -> ToolKind {
        classify_tool(&self.tool)
    }
}

/// Every subject the call carries, in the order its kind reads them.
///
/// A file tool may name more than one path — a comparison names two — and each
/// of them is a subject, so a rule that matches either side decides the call.
/// The other kinds carry one subject (a command, a pattern and its search
/// directory, a URL), and only the first present one is taken, exactly as
/// before.
fn extract_subjects(tool: &str, args: &serde_json::Value) -> Vec<String> {
    let kind = classify_tool(tool);
    let keys: &[&str] = match kind {
        ToolKind::Bash => &["command", "cmd", "script"],
        ToolKind::Read | ToolKind::Write | ToolKind::Delete | ToolKind::Move | ToolKind::List => {
            &["path", "file_path", "file", "dir", "left", "right"]
        }
        ToolKind::Search => &["pattern", "query", "path"],
        ToolKind::Todo => &[],
        ToolKind::Web => &["url", "query"],
        // An MCP tool's arguments are whatever its server's schema says, so no
        // key in them is a path, a command or a URL this gate could read. The
        // subject of an MCP call is the server and the tool it names; see
        // `mcp_subject`.
        ToolKind::Mcp => &[],
        ToolKind::Unknown => &["command", "path", "pattern", "url", "query"],
    };
    let present = || {
        keys.iter()
            .filter_map(|key| args.get(*key).and_then(|value| value.as_str()))
    };
    if matches!(
        kind,
        ToolKind::Read | ToolKind::Write | ToolKind::Delete | ToolKind::Move | ToolKind::List
    ) {
        let mut subjects: Vec<String> = present().map(|subject| subject.to_string()).collect();
        // A copy or a move names both ends, and each end is a subject of the
        // call. `from`/`to` are paths only for those two tools: for
        // `convert_encoding` they name encodings, which no path rule should see.
        if matches!(tool.to_lowercase().as_str(), "copy_path" | "move_path") {
            subjects.extend(
                ["from", "to"]
                    .iter()
                    .filter_map(|key| args.get(*key).and_then(|value| value.as_str()))
                    .map(|subject| subject.to_string()),
            );
        }
        // `paths` is an array of targets — a tee writes every one of them — so
        // each element is a subject too.
        if let Some(items) = args.get("paths").and_then(|value| value.as_array()) {
            subjects.extend(
                items
                    .iter()
                    .filter_map(|value| value.as_str())
                    .map(|subject| subject.to_string()),
            );
        }
        subjects
    } else {
        present().take(1).map(|s| s.to_string()).collect()
    }
}

/// The gate's answer for one call, before/without execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Verdict {
    pub decision: Decision,
    pub layer: Layer,
    /// Config key of the deciding rule, when a rule decided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_key: Option<String>,
    pub mode: Mode,
    /// Human-readable explanation, safe to show the user and the model
    /// (never contains argument values beyond program/path/host).
    pub reason: String,
    /// Sanitised subject: program name(s) for bash, path for file
    /// tools, host for web, pattern length for search.
    pub subject_summary: String,
}

impl Verdict {
    pub fn is_allow(&self) -> bool {
        self.decision == Decision::Allow
    }
}

/// One auditable decision. Serialised one-per-line as JSONL by
/// [`append_record_jsonl`]. Contains no argument values: only the
/// sanitised subject summary and a SHA-256 fingerprint of the
/// serialised arguments, so a record can be correlated with a call
/// without leaking secrets into the log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionRecord {
    /// Milliseconds since the Unix epoch (0 for legacy records
    /// deserialised from before this field existed).
    #[serde(default)]
    pub timestamp_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    pub tool: String,
    /// Final outcome after any approver resolution.
    pub decision: Decision,
    /// `Some(true)` if the call was allowed to run, `Some(false)` if
    /// denied/rejected, `None` if an `ask` is still unresolved.
    pub approved: Option<bool>,
    #[serde(default)]
    pub layer: Layer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_key: Option<String>,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub subject_summary: String,
    /// Hex SHA-256 of the JSON-serialised arguments, when the caller
    /// supplied them. Computed by the gate itself (no hash dependency
    /// is required); see the `sha256` module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_sha256: Option<String>,
    #[serde(default)]
    pub reason: String,
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// The gate
// ---------------------------------------------------------------------------

/// Callback asked to resolve an `ask` verdict: given the request
/// and the pre-approval verdict, return true to allow the call.
pub type Approver<'a> = dyn FnMut(&CallRequest, &Verdict) -> bool + 'a;

#[derive(Debug, Clone)]
pub struct Gate {
    mode: Mode,
    rules: Vec<Rule>,
    /// Explicit default for `ask` mode, set via [`Gate::new`]. When
    /// set it replaces the built-in per-tool defaults in `ask` mode
    /// (preserving the original constructor's semantics); other modes
    /// ignore it.
    fallback: Option<Decision>,
    grants: GrantSet,
    workspace_root: Option<PathBuf>,
    /// Working directory of the session being gated. Set explicitly by
    /// the caller: the gate never reads the process cwd, because a daemon
    /// serves sessions in different directories.
    cwd: Option<PathBuf>,
    approver_available: bool,
    log: Vec<DecisionRecord>,
}

impl Default for Gate {
    fn default() -> Self {
        // Ask mode: reads/searches are free; anything that changes
        // the machine or reaches the network asks first.
        Self {
            mode: Mode::Ask,
            rules: Vec::new(),
            fallback: None,
            grants: GrantSet::default(),
            workspace_root: None,
            cwd: None,
            approver_available: true,
            log: Vec::new(),
        }
    }
}

impl Gate {
    /// Original constructor, kept working: rules plus the fallback
    /// decision for `ask` mode when no rule matches.
    pub fn new(rules: Vec<Rule>, fallback: Decision) -> Self {
        Self {
            rules,
            fallback: Some(fallback),
            ..Self::default()
        }
    }

    pub fn from_config(config: GateConfig) -> Result<Self, RuleError> {
        Ok(Self {
            mode: config.mode,
            rules: rules_from_map(&config.rules)?,
            workspace_root: config.workspace_root,
            ..Self::default()
        })
    }

    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_rules(mut self, rules: Vec<Rule>) -> Self {
        self.rules = rules;
        self
    }

    /// Add rules from a config map (`key -> "allow"|"ask"|"deny"`).
    pub fn with_rule_map(mut self, map: &BTreeMap<String, String>) -> Result<Self, RuleError> {
        self.rules.extend(rules_from_map(map)?);
        Ok(self)
    }

    pub fn with_workspace_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.workspace_root = Some(root.into());
        self
    }

    pub fn with_grants(mut self, grants: GrantSet) -> Self {
        self.grants = grants;
        self
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    pub fn add_rule(&mut self, rule: Rule) {
        self.rules.push(rule);
    }

    pub fn set_rules(&mut self, rules: Vec<Rule>) {
        self.rules = rules;
    }

    pub fn add_rule_map(&mut self, map: &BTreeMap<String, String>) -> Result<(), RuleError> {
        self.rules.extend(rules_from_map(map)?);
        Ok(())
    }

    /// Workspace root for `accept-edits`. When unset, the effective
    /// root is discovered per call: the nearest ancestor of the cwd
    /// containing `.git`, else the cwd itself.
    /// The directory tool calls run in. Set it from the session, never
    /// from the process: two sessions can share one process.
    pub fn set_cwd(&mut self, cwd: PathBuf) {
        self.cwd = Some(cwd);
    }

    /// The directory to resolve relative paths against: the session's own
    /// cwd, else the workspace root, else "." — never the process cwd.
    pub fn effective_cwd(&self) -> PathBuf {
        self.cwd
            .clone()
            .or_else(|| self.workspace_root.clone())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn set_workspace_root(&mut self, root: Option<PathBuf>) {
        self.workspace_root = root;
    }

    pub fn workspace_root(&self) -> Option<&Path> {
        self.workspace_root.as_deref()
    }

    pub fn effective_workspace_root(&self) -> PathBuf {
        match &self.workspace_root {
            Some(root) => root.clone(),
            None => discover_workspace_root(&self.effective_cwd()),
        }
    }

    /// Record a session grant ("accept all <group> for this session").
    pub fn grant(&mut self, group: GrantGroup) {
        self.grants.grant(group);
    }

    pub fn revoke_grant(&mut self, group: GrantGroup) {
        self.grants.revoke(group);
    }

    /// Whether `group` is granted for this session.
    ///
    /// By reference because an MCP group names its server: a caller that has the
    /// group and asks about it should not have to hand the name over to find out.
    pub fn has_grant(&self, group: &GrantGroup) -> bool {
        self.grants.contains(group)
    }

    pub fn grants(&self) -> GrantSet {
        self.grants.clone()
    }

    pub fn set_grants(&mut self, grants: GrantSet) {
        self.grants = grants;
    }

    pub fn clear_grants(&mut self) {
        self.grants = GrantSet::default();
    }

    /// Mark whether anyone can answer an `ask`. Set to `false` for
    /// non-interactive runs (print mode without `--yes`): an `ask`
    /// verdict then becomes a deny naming the rule/flag that would
    /// allow the call, instead of hanging or silently allowing.
    pub fn set_approver_available(&mut self, available: bool) {
        self.approver_available = available;
    }

    pub fn approver_available(&self) -> bool {
        self.approver_available
    }

    /// Legacy tool-name-only check, kept for existing callers. It
    /// applies mode, rules, grants and the no-approver conversion,
    /// but without a subject it cannot apply pattern rules, the
    /// blocklist, the read-only bash allowlist, or workspace checks —
    /// prefer [`Gate::decide`] with a full [`CallRequest`]. Does not
    /// record; pair with [`Gate::record`] as before.
    pub fn check(&self, tool: &str) -> Decision {
        let verdict = self.evaluate(&CallRequest::new(tool));
        if verdict.decision == Decision::Ask && !self.approver_available {
            Decision::Deny
        } else {
            verdict.decision
        }
    }

    /// Legacy recording entry point, kept for existing callers.
    pub fn record(&mut self, tool: &str, decision: Decision, approved: Option<bool>) {
        let layer = if decision == Decision::Ask && approved.is_some() {
            Layer::Approver
        } else {
            Layer::Mode
        };
        self.log.push(DecisionRecord {
            timestamp_unix_ms: now_unix_ms(),
            session_id: None,
            turn_id: None,
            call_id: None,
            tool: tool.to_string(),
            decision,
            approved,
            layer,
            rule_key: None,
            mode: self.mode,
            subject_summary: String::new(),
            args_sha256: None,
            reason: "recorded via legacy record()".to_string(),
        });
    }

    pub fn log(&self) -> &[DecisionRecord] {
        &self.log
    }

    pub fn take_log(&mut self) -> Vec<DecisionRecord> {
        std::mem::take(&mut self.log)
    }

    pub fn clear_log(&mut self) {
        self.log.clear();
    }

    /// Decide one call and append its record to the in-memory log.
    /// An `ask` verdict is returned unresolved unless the approver
    /// was marked unavailable, in which case it is denied with an
    /// explanation. Prefer [`Gate::decide_with_approver`] when a
    /// prompt is possible, so the record carries the final outcome.
    /// Evaluate without recording or asking: lets the async host
    /// flow know an interaction is needed before it asks.
    pub fn preview(&self, req: &CallRequest) -> Verdict {
        self.evaluate(req)
    }

    /// Record a decision whose approval was resolved asynchronously
    /// by the host. The gate still owns the final verdict + audit.
    pub fn decide_resolved(
        &mut self,
        req: &CallRequest,
        approved: bool,
        log_path: Option<&Path>,
    ) -> (Verdict, Option<std::io::Error>) {
        let mut approver = |_: &CallRequest, _: &Verdict| approved;
        self.decide_audited(req, Some(&mut approver), log_path)
    }

    pub fn decide(&mut self, req: &CallRequest) -> Verdict {
        self.decide_logged(req, None, None)
            .expect("decide without a log path cannot fail")
    }

    /// Decide one call, putting an `ask` verdict to `approver`
    /// (called with the request and the pre-approval verdict).
    /// Pass `None` when nobody can approve: combined with
    /// [`Gate::set_approver_available`]`(false)` the ask becomes a
    /// deny; otherwise the ask is returned unresolved.
    pub fn decide_with_approver(
        &mut self,
        req: &CallRequest,
        approver: Option<&mut Approver<'_>>,
    ) -> Verdict {
        self.decide_logged(req, approver, None)
            .expect("decide without a log path cannot fail")
    }

    /// Decide one call and append its record to `log_path` as JSONL
    /// before returning. **Fail-closed:** if the record cannot be
    /// written this returns `Err` and no verdict, and the caller must
    /// not run the tool.
    pub fn decide_logged(
        &mut self,
        req: &CallRequest,
        approver: Option<&mut Approver<'_>>,
        log_path: Option<&Path>,
    ) -> std::io::Result<Verdict> {
        let (verdict, audit_error) = self.decide_audited(req, approver, log_path);
        match audit_error {
            Some(error) => Err(error),
            None => Ok(verdict),
        }
    }

    /// Like [`Gate::decide_logged`], but always returns the verdict
    /// alongside any audit-write error instead of collapsing to
    /// `Err`. The caller owns the failure policy: it must not run
    /// an effectful call (write/bash/web/unknown) whose decision
    /// could not be recorded — fail closed — while a purely
    /// reading call may proceed with the failure surfaced. On an
    /// audit error the record is not added to the in-memory log
    /// either, so the log never pretends it was recorded.
    pub fn decide_audited(
        &mut self,
        req: &CallRequest,
        approver: Option<&mut Approver<'_>>,
        log_path: Option<&Path>,
    ) -> (Verdict, Option<std::io::Error>) {
        let mut verdict = self.evaluate(req);
        let mut approved: Option<bool> = match verdict.decision {
            Decision::Allow => Some(true),
            Decision::Deny => Some(false),
            Decision::Ask => None,
        };
        if verdict.decision == Decision::Ask {
            match approver {
                Some(approve) => {
                    let answer = approve(req, &verdict);
                    approved = Some(answer);
                    verdict.decision = if answer {
                        Decision::Allow
                    } else {
                        Decision::Deny
                    };
                    verdict.layer = Layer::Approver;
                    verdict.reason = format!(
                        "{}; {} by approver",
                        verdict.reason,
                        if answer { "approved" } else { "rejected" }
                    );
                }
                None if !self.approver_available => {
                    approved = Some(false);
                    verdict.decision = Decision::Deny;
                    verdict.layer = Layer::NoApprover;
                    verdict.reason = format!(
                        "{}; denied because no approver is available. {}",
                        verdict.reason,
                        allow_hint(req)
                    );
                }
                None => {}
            }
        }

        let record = DecisionRecord {
            timestamp_unix_ms: now_unix_ms(),
            session_id: req.context.session_id.clone(),
            turn_id: req.context.turn_id.clone(),
            call_id: req.context.call_id.clone(),
            tool: req.tool.clone(),
            decision: verdict.decision,
            approved,
            layer: verdict.layer,
            rule_key: verdict.rule_key.clone(),
            mode: verdict.mode,
            subject_summary: verdict.subject_summary.clone(),
            args_sha256: req.args.as_ref().and_then(|args| {
                serde_json::to_string(args)
                    .ok()
                    .map(|json| sha256_hex(json.as_bytes()))
            }),
            reason: verdict.reason.clone(),
        };
        if let Some(path) = log_path {
            // Only a reading call that was allowed is a line worth flushing
            // rather than syncing; see `audit_must_sync`.
            let durable = audit_must_sync(verdict.decision, req.kind());
            if let Err(error) = append_record_jsonl(path, &record, durable) {
                return (verdict, Some(error));
            }
        }
        self.log.push(record);
        (verdict, None)
    }

    /// Record a pre-tool hook veto as the decision for `req`: a
    /// deny at [`Layer::Hook`], appended to the audit log like any
    /// other decision. Callers must check [`Gate::hard_deny`]
    /// first — a blocklist/deny-rule verdict outranks the hook, so
    /// this is only for calls the rules did not already deny. The
    /// returned error is an audit-write failure; the call is
    /// denied either way.
    pub fn decide_hook_blocked(
        &mut self,
        req: &CallRequest,
        reason: &str,
        log_path: Option<&Path>,
    ) -> (Verdict, Option<std::io::Error>) {
        let verdict = Verdict {
            decision: Decision::Deny,
            layer: Layer::Hook,
            rule_key: None,
            mode: self.mode,
            reason: format!("blocked by hook: {reason}"),
            subject_summary: subject_summary(req, req.kind()),
        };
        let record = DecisionRecord {
            timestamp_unix_ms: now_unix_ms(),
            session_id: req.context.session_id.clone(),
            turn_id: req.context.turn_id.clone(),
            call_id: req.context.call_id.clone(),
            tool: req.tool.clone(),
            decision: verdict.decision,
            approved: Some(false),
            layer: verdict.layer,
            rule_key: None,
            mode: verdict.mode,
            subject_summary: verdict.subject_summary.clone(),
            args_sha256: req.args.as_ref().and_then(|args| {
                serde_json::to_string(args)
                    .ok()
                    .map(|json| sha256_hex(json.as_bytes()))
            }),
            reason: verdict.reason.clone(),
        };
        if let Some(path) = log_path {
            // Only a reading call that was allowed is a line worth flushing
            // rather than syncing; see `audit_must_sync`.
            let durable = audit_must_sync(verdict.decision, req.kind());
            if let Err(error) = append_record_jsonl(path, &record, durable) {
                return (verdict, Some(error));
            }
        }
        self.log.push(record);
        (verdict, None)
    }

    /// The blocklist/deny-rule verdict for `req`, if layers 1-3
    /// already deny it. This is the part of the decision no
    /// pre-tool hook (and no allow rule, grant or mode) can
    /// override: check it before running hooks, and when it is
    /// `Some`, record the decision through the normal
    /// `decide_*` path (which re-derives the same verdict) instead
    /// of letting a hook allow or re-reason it. `None` means the
    /// rules did not deny — an allow/ask rule, a grant, the mode
    /// or the approver may still decide, and a hook may veto.
    /// Does not record anything.
    pub fn hard_deny(&self, req: &CallRequest) -> Option<Verdict> {
        let kind = req.kind();
        let make = |layer: Layer, rule_key: Option<String>, reason: String| Verdict {
            decision: Decision::Deny,
            layer,
            rule_key,
            mode: self.mode,
            reason,
            subject_summary: subject_summary(req, kind),
        };
        if kind == ToolKind::Bash {
            if let Some(hit) = req.subject.as_deref().and_then(blocklist::blocklist_hit) {
                return Some(make(Layer::Blocklist, None, format!("blocked: {hit}")));
            }
        }
        if let Some((decision, key)) = self.pattern_rule_decision(req, kind) {
            return (decision == Decision::Deny).then(|| {
                make(
                    Layer::Rule,
                    Some(key.clone()),
                    format!("rule `{key}` -> deny"),
                )
            });
        }
        match self.plain_rule_decision(req) {
            Some((Decision::Deny, key)) => Some(make(
                Layer::Rule,
                Some(key.clone()),
                format!("rule `{key}` -> deny"),
            )),
            _ => None,
        }
    }

    /// Append the whole in-memory log to a JSONL file. The log is not
    /// cleared; call [`Gate::take_log`] first (or clear afterwards)
    /// to avoid writing the same records twice. A write error must be
    /// treated as a denial for any call not yet executed.
    pub fn append_log_jsonl(&self, path: &Path) -> std::io::Result<()> {
        // An explicit export is asked for once and read as a file, so it is
        // written through to the disk whoever asked for it.
        append_records_jsonl(path, &self.log, true)
    }
}

// ---------------------------------------------------------------------------
// Evaluation layers
// ---------------------------------------------------------------------------

impl Gate {
    /// Layers 1-5 (everything except approver resolution).
    fn evaluate(&self, req: &CallRequest) -> Verdict {
        let kind = req.kind();
        let subject_summary = subject_summary(req, kind);
        let make =
            |decision: Decision, layer: Layer, rule_key: Option<String>, reason: String| Verdict {
                decision,
                layer,
                rule_key,
                mode: self.mode,
                reason,
                subject_summary: subject_summary.clone(),
            };

        // 1. Hard blocklist, every mode, no exceptions. No rule,
        // grant, hook or mode below can resurrect it.
        let blocklist_hit = if kind == ToolKind::Bash {
            req.subject.as_deref().and_then(blocklist::blocklist_hit)
        } else {
            None
        };
        if let Some(hit) = blocklist_hit {
            return make(
                Decision::Deny,
                Layer::Blocklist,
                None,
                format!("blocked: {hit}"),
            );
        }

        // 2. Pattern rules beat plain rules; strongest match wins.
        if let Some((decision, key)) = self.pattern_rule_decision(req, kind) {
            return make(
                decision,
                Layer::Rule,
                Some(key.clone()),
                format!("rule `{}` -> {}", key, decision.as_str()),
            );
        }

        // 3. Plain tool rules: most specific match wins (exact name
        // over glob over `*`), ties keep config order.
        if let Some((decision, key)) = self.plain_rule_decision(req) {
            return make(
                decision,
                Layer::Rule,
                Some(key.clone()),
                format!("rule `{key}` -> {}", decision.as_str()),
            );
        }

        // 4. Session grants satisfy a mode ask, but never override a
        // rule (above), the blocklist (above), or read-only/plan.
        let grant_group = GrantGroup::for_tool(&req.tool).filter(|group| {
            matches!(self.mode, Mode::Ask | Mode::AcceptEdits) && self.grants.contains(group)
        });
        if let Some(group) = grant_group {
            return make(
                Decision::Allow,
                Layer::Grant,
                None,
                format!("session grant: accept all {}", group.as_str()),
            );
        }

        // 5. Mode semantics.
        let (decision, reason) = self.mode_decision(req, kind);
        make(decision, Layer::Mode, None, reason)
    }

    /// Plain (non-pattern) rule decision: most specific match wins
    /// (exact name over glob over `*`), ties keep config order.
    fn plain_rule_decision(&self, req: &CallRequest) -> Option<(Decision, String)> {
        let mut plain: Option<(&Rule, usize)> = None;
        for rule in &self.rules {
            if rule.is_pattern() || !any_spelling_matches(rule.tool_name(), &req.tool) {
                continue;
            }
            // Specificity is a property of the key as written: an exact name
            // beats a glob, and a longer literal beats a shorter one, whichever
            // spelling the key happens to use.
            let specificity = plain_specificity(rule.tool_name());
            let better = match plain {
                None => true,
                Some((_, current)) => specificity > current,
            };
            if better {
                plain = Some((rule, specificity));
            }
        }
        plain.map(|(rule, _)| (rule.decision, rule.key().to_string()))
    }

    fn pattern_rule_decision(
        &self,
        req: &CallRequest,
        kind: ToolKind,
    ) -> Option<(Decision, String)> {
        let mut best: Option<(Decision, String)> = None;
        for rule in &self.rules {
            let pattern = match rule.pattern_str() {
                Some(p) => p,
                None => continue,
            };
            if !any_spelling_matches(rule.tool_name(), &req.tool) {
                continue;
            }
            if !self.pattern_matches(req, kind, pattern, rule.decision) {
                continue;
            }
            let stronger = match &best {
                None => true,
                Some((current, _)) => rule.decision.rank() > current.rank(),
            };
            if stronger {
                best = Some((rule.decision, rule.key().to_string()));
            }
        }
        best
    }

    /// Whether a pattern rule of this decision names this call.
    ///
    /// A deny or an ask that names either side decides the call, exactly as it
    /// would with one subject; an allow has to cover every side, the way a bash
    /// allow has to cover every segment — otherwise the side it does not name
    /// would be waved through. With one subject (every single-path tool) the two
    /// readings are the same one the gate always used.
    fn pattern_matches(
        &self,
        req: &CallRequest,
        kind: ToolKind,
        pattern: &str,
        decision: Decision,
    ) -> bool {
        // An MCP call has no argument this gate can read, so its subject is the
        // server and the tool the name is built from — one subject, whatever the
        // arguments hold, and the same one every time the call is made.
        if kind == ToolKind::Mcp {
            let subject = mcp_subject(&req.tool);
            return self.pattern_matches_subject(&subject, kind, pattern, decision);
        }
        let subjects = req.subjects();
        if subjects.is_empty() {
            return self.pattern_matches_subject("", kind, pattern, decision);
        }
        match decision {
            Decision::Deny | Decision::Ask => subjects
                .iter()
                .any(|subject| self.pattern_matches_subject(subject, kind, pattern, decision)),
            Decision::Allow => subjects
                .iter()
                .all(|subject| self.pattern_matches_subject(subject, kind, pattern, decision)),
        }
    }

    fn pattern_matches_subject(
        &self,
        subject: &str,
        kind: ToolKind,
        pattern: &str,
        decision: Decision,
    ) -> bool {
        match kind {
            ToolKind::Bash => {
                // Both dialects: `cmd` does not honour `sh` quoting
                // (`\&`, `'...'`), so a segment boundary it would
                // see must be inspected too, whichever OS this is.
                let mut segments = shell::split_segments_for(subject, shell::ShellKind::Sh);
                segments.extend(shell::split_segments_for(subject, shell::ShellKind::Cmd));
                if segments.is_empty() {
                    return false;
                }
                match decision {
                    // Deny/ask: any segment matching decides.
                    Decision::Deny | Decision::Ask => {
                        segments.iter().any(|s| glob_match(pattern, s))
                    }
                    // Allow: every segment (under either reading)
                    // must match, and substitution (which could run
                    // uninspected commands) voids it.
                    Decision::Allow => {
                        !shell::has_substitution(subject)
                            && segments.iter().all(|s| glob_match(pattern, s))
                    }
                }
            }
            ToolKind::Read
            | ToolKind::Write
            | ToolKind::Delete
            | ToolKind::Move
            | ToolKind::List => {
                // Match against the path as written, expanded,
                // resolved, and relative to the workspace root / cwd,
                // so `write(src/*)`, `write(~/secrets/*)` and
                // `write(/abs/path/*)` all behave as authors expect.
                let pat = normalize_path_for_match(&expand_home_str(pattern));
                self.path_candidates(subject)
                    .iter()
                    .any(|candidate| glob_match(&pat, candidate))
            }
            // The server and the tool, read by the same glob every other rule
            // uses: `mcp(git/status)` names one tool, `mcp(git/*)` names a
            // server's whole table, `mcp(*)` names every server there is.
            ToolKind::Mcp => glob_match(pattern, subject),
            _ => glob_match(pattern, subject),
        }
    }

    fn path_candidates(&self, subject: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut push = |s: String| {
            let n = normalize_path_for_match(&s);
            if !out.contains(&n) {
                out.push(n);
            }
        };
        push(subject.to_string());
        push(expand_home_str(subject));
        let cwd = self.effective_cwd();
        let resolved = resolve_path(subject, &cwd);
        push(resolved.to_string_lossy().to_string());
        for base in [self.effective_workspace_root(), cwd] {
            let base_resolved = resolve_path(&base.to_string_lossy(), &base);
            if let Some(rel) = relative_within(&resolved, &base_resolved) {
                push(rel);
            }
        }
        out
    }

    fn mode_decision(&self, req: &CallRequest, kind: ToolKind) -> (Decision, String) {
        match self.mode {
            Mode::FullAccess => (
                Decision::Allow,
                "full-access mode allows everything except the blocklist".to_string(),
            ),
            Mode::ReadOnly | Mode::Plan => {
                let mode = self.mode.as_str();
                // Reading a job is reading and is allowed below, like any other
                // read. Stopping one ends a process the mode never saw approved
                // and carries no command line for the checker to inspect, so it
                // is refused by name: the reason says what happened instead of
                // "no command".
                if is_job_stop(&req.tool) {
                    return (
                        Decision::Deny,
                        format!(
                            "{mode} mode denies `{}`: stopping a job ends a process",
                            req.tool
                        ),
                    );
                }
                match kind {
                    ToolKind::Read | ToolKind::Search | ToolKind::List | ToolKind::Todo => (
                        Decision::Allow,
                        format!("{mode} mode allows read/search/list/todo tools"),
                    ),
                    ToolKind::Write | ToolKind::Delete | ToolKind::Move => (
                        Decision::Deny,
                        format!(
                            "{mode} mode denies file edits, deletions and moves; switch to ask \
                             or accept-edits mode to change the workspace"
                        ),
                    ),
                    ToolKind::Bash => match req.subject.as_deref() {
                        Some(command) => match shell::check_read_only_bash_in(
                            command,
                            Some(self.effective_cwd().as_path()),
                        ) {
                            Ok(()) => (Decision::Allow, format!("{mode} mode: read-only command")),
                            Err(why) => (Decision::Deny, format!("{mode} mode: {why}")),
                        },
                        None => (
                            Decision::Deny,
                            format!("{mode} mode: bash without a command to inspect"),
                        ),
                    },
                    ToolKind::Web => (
                        Decision::Deny,
                        format!(
                            "{} mode denies web access; add an allow rule \
                             (e.g. `{}(*)`) to permit it",
                            mode, req.tool
                        ),
                    ),
                    // Never read-only, whatever the tool is called: a server
                    // tool may write a file, reach the network or run a command,
                    // and neither its name nor its schema says which. A rule is
                    // the only way to open one in this mode.
                    ToolKind::Mcp => (
                        Decision::Deny,
                        format!(
                            "{} mode denies MCP tool `{}`: a server's tool may write, reach \
                             the network or run a command, and nothing it advertises says \
                             which; add an allow rule (e.g. `{}`) to permit it",
                            mode,
                            req.tool,
                            mcp_allow_hint(&req.tool)
                        ),
                    ),
                    ToolKind::Unknown => (
                        Decision::Deny,
                        format!("{} mode denies unknown tool `{}`", mode, req.tool),
                    ),
                }
            }
            Mode::Ask => {
                if let Some(fallback) = self.fallback {
                    return (
                        fallback,
                        format!(
                            "configured default decision for ask mode -> {}",
                            fallback.as_str()
                        ),
                    );
                }
                match kind {
                    ToolKind::Read | ToolKind::Search | ToolKind::List | ToolKind::Todo => (
                        Decision::Allow,
                        "ask mode allows read/search/list/todo tools".to_string(),
                    ),
                    ToolKind::Write | ToolKind::Delete | ToolKind::Move => (
                        Decision::Ask,
                        "ask mode asks before file edits, deletions and moves".to_string(),
                    ),
                    ToolKind::Bash => (
                        Decision::Ask,
                        "ask mode asks before running commands".to_string(),
                    ),
                    ToolKind::Web => (Decision::Ask, "ask mode asks before web access".to_string()),
                    // Asked like a command, not passed like a read: the same
                    // reasoning as the read-only refusal above.
                    ToolKind::Mcp => (
                        Decision::Ask,
                        format!("ask mode asks before calling MCP tool `{}`", req.tool),
                    ),
                    ToolKind::Unknown => (
                        Decision::Ask,
                        format!("ask mode asks before unknown tool `{}`", req.tool),
                    ),
                }
            }
            Mode::AcceptEdits => match kind {
                ToolKind::Read | ToolKind::Search | ToolKind::List | ToolKind::Todo => (
                    Decision::Allow,
                    "accept-edits mode allows read/search/list/todo tools".to_string(),
                ),
                ToolKind::Write | ToolKind::Delete | ToolKind::Move => {
                    self.accept_edits_decision(req)
                }
                ToolKind::Bash => (
                    Decision::Ask,
                    "accept-edits mode still asks before running commands".to_string(),
                ),
                ToolKind::Web => (
                    Decision::Ask,
                    "accept-edits mode still asks before web access".to_string(),
                ),
                // Accepting edits says nothing about what a server does with its
                // own files, its own network and its own processes.
                ToolKind::Mcp => (
                    Decision::Ask,
                    format!(
                        "accept-edits mode still asks before an MCP tool (`{}`)",
                        req.tool
                    ),
                ),
                ToolKind::Unknown => (
                    Decision::Ask,
                    format!("accept-edits mode asks before unknown tool `{}`", req.tool),
                ),
            },
        }
    }

    fn accept_edits_decision(&self, req: &CallRequest) -> (Decision, String) {
        let subject = match req.subject.as_deref() {
            Some(s) if !s.trim().is_empty() => s,
            _ => {
                return (
                    Decision::Ask,
                    "accept-edits mode asks when no path is given".to_string(),
                )
            }
        };
        let cwd = self.effective_cwd();
        let resolved = resolve_path(subject, &cwd);
        if is_sensitive_path(subject) || is_sensitive_path(&resolved.to_string_lossy()) {
            return (
                Decision::Ask,
                "accept-edits mode asks for .git/ and .env* paths".to_string(),
            );
        }
        let root = resolve_path(&self.effective_workspace_root().to_string_lossy(), &cwd);
        if path_is_within(&resolved, &root) {
            (
                Decision::Allow,
                "accept-edits mode allows edits inside the workspace root".to_string(),
            )
        } else {
            (
                Decision::Ask,
                "accept-edits mode asks for edits outside the workspace root".to_string(),
            )
        }
    }
}

/// The narrowest rule that would allow one MCP tool: its own server's table.
///
/// A rule names the `<server>/<tool>` pair, not the qualified name, so a hint
/// that said `mcp__git__status(*)` would be a rule that matches nothing. Naming
/// the whole table rather than the single tool is the one shape a reader can
/// act on without also deciding about every sibling the server offers later.
fn mcp_allow_hint(name: &str) -> String {
    match mcp_parts(name) {
        Some((server, _)) => format!("mcp({server}/*)"),
        None => "mcp(*)".to_string(),
    }
}

/// Explanation of what would allow a call that was denied for lack of
/// an approver: a rule, a grant, a mode, or the `--yes` flag.
fn allow_hint(req: &CallRequest) -> String {
    let kind = req.kind();
    let example_rule = match kind {
        ToolKind::Bash => {
            let program = req
                .subject
                .as_deref()
                .and_then(|cmd| {
                    shell::split_segments_for(cmd, shell::ShellKind::host())
                        .into_iter()
                        .next()
                })
                .and_then(|seg| {
                    shell::tokenize_words_for(&seg, shell::ShellKind::host())
                        .into_iter()
                        .next()
                })
                .and_then(|word| shell::program_name(&word));
            match program {
                Some(p) => format!("{}({}*)", req.tool, p),
                None => format!("{}(*)", req.tool),
            }
        }
        ToolKind::Mcp => mcp_allow_hint(&req.tool),
        _ => format!("{}(*)", req.tool),
    };
    let mut hint = format!("To allow it, add rule \"{example_rule}\": \"allow\"");
    if let Some(group) = GrantGroup::for_tool(&req.tool) {
        hint.push_str(&format!(
            ", grant \"accept all {}\" for the session",
            group.as_str()
        ));
    }
    if kind == ToolKind::Write {
        hint.push_str(", use accept-edits mode for edits inside the workspace");
    }
    hint.push_str(", use full-access mode, or run with --yes.");
    hint
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
}

fn expand_home_str(path: &str) -> String {
    if let Some(home) = home_dir() {
        if path == "~" {
            return home.to_string_lossy().to_string();
        }
        for prefix in ["~/", "~\\"] {
            if let Some(rest) = path.strip_prefix(prefix) {
                return home.join(rest).to_string_lossy().to_string();
            }
        }
    }
    path.to_string()
}

/// Resolve `path` against `base`: expand `~`, make absolute,
/// normalise `.`/`..` lexically, then symlink-resolve the longest
/// existing ancestor (the file itself may not exist yet for writes).
fn resolve_path(path: &str, base: &Path) -> PathBuf {
    let expanded = PathBuf::from(expand_home_str(path));
    let joined = if expanded.is_absolute() {
        expanded
    } else {
        base.join(expanded)
    };
    let normalized = normalize_lexical(&joined);

    let mut ancestor: &Path = &normalized;
    loop {
        if let Ok(canonical) = std::fs::canonicalize(ancestor) {
            let mut resolved = strip_verbatim_prefix(&canonical);
            if let Ok(rest) = normalized.strip_prefix(ancestor) {
                resolved.push(rest);
            }
            return normalize_lexical(&resolved);
        }
        match ancestor.parent() {
            Some(parent) => ancestor = parent,
            None => return normalized,
        }
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let rooted = out
                    .components()
                    .any(|c| matches!(c, Component::RootDir | Component::Prefix(_)));
                if !out.pop() && !rooted {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Windows `canonicalize` returns `\\?\C:\...` verbatim paths; strip
/// the prefix so prefix comparisons against ordinary paths work.
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{}", rest));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// String form used for path comparisons and pattern matching:
/// forward slashes, no leading `./`, no trailing slash, lower-cased
/// on Windows (or when a drive letter is present).
fn normalize_path_for_match(path: &str) -> String {
    let mut text = path.replace('\\', "/");
    while let Some(rest) = text.strip_prefix("./") {
        text = rest.to_string();
    }
    while text.len() > 1 && text.ends_with('/') {
        text.pop();
    }
    let has_drive = text.as_bytes().get(1) == Some(&b':');
    if cfg!(windows) || has_drive {
        text = text.to_lowercase();
    }
    text
}

fn path_is_within(child: &Path, root: &Path) -> bool {
    let child = normalize_path_for_match(&child.to_string_lossy());
    let root = normalize_path_for_match(&root.to_string_lossy());
    if child == root {
        return true;
    }
    if root == "/" {
        return child.starts_with('/');
    }
    child.starts_with(&format!("{root}/"))
}

fn relative_within(child: &Path, root: &Path) -> Option<String> {
    let child = normalize_path_for_match(&child.to_string_lossy());
    let root = normalize_path_for_match(&root.to_string_lossy());
    if child == root {
        return Some(".".to_string());
    }
    child
        .strip_prefix(&format!("{root}/"))
        .map(|rest| rest.to_string())
}

/// `.git` internals and `.env*` files always ask in accept-edits
/// mode, wherever they live.
fn is_sensitive_path(path: &str) -> bool {
    path.replace('\\', "/")
        .split('/')
        .any(|component| component == ".git" || component.starts_with(".env"))
}

/// Walk up from `start` to the nearest `.git`; `start` itself when there
/// is none. Takes the directory explicitly so nothing here depends on the
/// process cwd.
fn discover_workspace_root(start: &Path) -> PathBuf {
    let mut dir: &Path = start;
    loop {
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        match dir.parent() {
            Some(parent) => dir = parent,
            None => return start.to_path_buf(),
        }
    }
}

// ---------------------------------------------------------------------------
// Subject summaries (log-safe)
// ---------------------------------------------------------------------------

fn subject_summary(req: &CallRequest, kind: ToolKind) -> String {
    let subject = req.subject.as_deref().unwrap_or("");
    let summary = match kind {
        ToolKind::Bash => {
            let programs: Vec<String> =
                shell::split_segments_for(subject, shell::ShellKind::host())
                    .iter()
                    .map(|segment| {
                        let words = shell::tokenize_words_for(segment, shell::ShellKind::host());
                        program_summary(&words)
                    })
                    .collect();
            if programs.is_empty() {
                "bash".to_string()
            } else {
                programs.join(" ; ")
            }
        }
        ToolKind::Read | ToolKind::Write | ToolKind::Delete | ToolKind::Move | ToolKind::List => {
            // Every side of a comparison, every target of a tee, so the record
            // shows the whole call.
            req.subjects().join(" ")
        }
        ToolKind::Search => {
            // The pattern itself may contain anything; log its size,
            // plus the search path when the caller supplied one.
            match req
                .args
                .as_ref()
                .and_then(|a| a.get("path"))
                .and_then(|v| v.as_str())
            {
                Some(path) => path.to_string(),
                None => format!("pattern ({} chars)", subject.chars().count()),
            }
        }
        ToolKind::Todo => "todo".to_string(),
        ToolKind::Web => host_summary(subject),
        // Whose tool it is, in the spelling a rule and a server id share. The
        // call's arguments are the server's business and never reach the log.
        ToolKind::Mcp => mcp_subject(&req.tool),
        ToolKind::Unknown => String::new(),
    };
    sanitize_summary(&summary)
}

fn program_summary(words: &[String]) -> String {
    let first = match words.first() {
        Some(w) => w,
        None => return "shell".to_string(),
    };
    // Never echo an assignment value (`TOKEN=... cmd`).
    if first.contains('=') && !first.contains('/') && !first.contains('\\') {
        return match words.get(1) {
            Some(_) => program_summary(&words[1..]),
            None => "env-assignment".to_string(),
        };
    }
    let program = shell::program_name(first).unwrap_or_else(|| "shell".to_string());
    let wrapped = if matches!(program.as_str(), "sudo" | "doas") {
        words.get(1)
    } else {
        None
    };
    if let Some(next) = wrapped {
        let inner = shell::program_name(next).unwrap_or_else(|| "shell".to_string());
        return format!("{program} {inner}");
    }
    program
}

fn host_summary(url: &str) -> String {
    let after_scheme = match url.split_once("://") {
        Some((_, rest)) => rest,
        None => url,
    };
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    // Strip any userinfo (`user:pass@host`) — never log credentials.
    let host_port = match authority.rsplit_once('@') {
        Some((_, host)) => host,
        None => authority,
    };
    let host = if host_port.starts_with('[') {
        // IPv6 literal: keep up to the closing bracket.
        match host_port.find(']') {
            Some(end) => &host_port[..=end],
            None => host_port,
        }
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        "web".to_string()
    } else {
        host.to_string()
    }
}

fn sanitize_summary(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect();
    cleaned.trim().to_string()
}

// ---------------------------------------------------------------------------
// JSONL decision log
// ---------------------------------------------------------------------------

/// Append one decision record as a JSON line, creating parent
/// directories if needed. Callers must treat an error as a denial
/// for any call that has not run yet (fail-closed audit).
///
/// `durable` asks for the line to reach the disk, not just the kernel;
/// see [`append_records_jsonl`].
pub fn append_record_jsonl(
    path: &Path,
    record: &DecisionRecord,
    durable: bool,
) -> std::io::Result<()> {
    append_records_jsonl(path, std::slice::from_ref(record), durable)
}

/// Append decision records as JSON lines, creating parent directories if
/// needed, and answer once they are handed over.
///
/// `durable` decides how far they have to travel. A read-only call that the
/// gate allowed is recorded and flushed into the kernel's cache, which is all a
/// trail of reads needs: losing the last few of them to a power cut changes
/// nothing anyone acted on. A call that changed something, or one that was
/// asked about or refused, is additionally `sync_data`d, because the record of
/// why is the only thing that explains what the file system is about to show.
///
/// The error, when there is one, means the line was not written at all — the
/// fail-closed rule for a call that has not run yet — and is unchanged by this
/// flag.
pub fn append_records_jsonl(
    path: &Path,
    records: &[DecisionRecord],
    durable: bool,
) -> std::io::Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    for record in records {
        let line = serde_json::to_string(record)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
    }
    file.flush()?;
    if durable {
        file.sync_data()?;
    }
    Ok(())
}

/// Whether a decision has to be on the disk before the call it describes
/// touches anything.
///
/// Anything but a plain allow of a reading tool is recorded durably: a refusal,
/// an approval or a `plan`-mode veto is a decision someone may have to defend,
/// and a write is a change the file system will show even if the record of it
/// evaporated.
fn audit_must_sync(decision: Decision, kind: ToolKind) -> bool {
    if decision != Decision::Allow {
        return true;
    }
    !matches!(
        kind,
        ToolKind::Read | ToolKind::Search | ToolKind::List | ToolKind::Todo
    )
}

/// Which decisions have to be on the disk before their call runs.
///
/// The trail is read after the fact and, for a read, says nothing about what
/// the machine now holds; syncing it buys nothing. Everything else is the record
/// of a change, a refusal or a question, and is worth the round trip.
#[cfg(test)]
mod audit_durability {
    use super::*;

    /// Only a reading tool the gate allowed is written through to the buffer: it
    /// is the one case where the line explains nothing that outlives a crash.
    #[test]
    fn only_an_allowed_read_is_recorded_without_a_sync() {
        for kind in [
            ToolKind::Read,
            ToolKind::Search,
            ToolKind::List,
            ToolKind::Todo,
        ] {
            assert!(
                !audit_must_sync(Decision::Allow, kind),
                "{kind:?} allowed is a read"
            );
        }
        for kind in [
            ToolKind::Write,
            ToolKind::Delete,
            ToolKind::Move,
            ToolKind::Bash,
            ToolKind::Web,
            ToolKind::Unknown,
        ] {
            assert!(
                audit_must_sync(Decision::Allow, kind),
                "{kind:?} allowed still changes something"
            );
        }
    }

    /// A decision that is not a plain allow is always synced, whatever the tool
    /// does: a refusal or an approval is what a reader comes looking for.
    #[test]
    fn any_other_decision_is_synced() {
        for decision in [Decision::Deny, Decision::Ask] {
            for kind in [ToolKind::Read, ToolKind::Write, ToolKind::Bash] {
                assert!(
                    audit_must_sync(decision, kind),
                    "{decision:?} of {kind:?} is synced"
                );
            }
        }
    }
}

/// The rename must not open a hole in the rule layer: a config written under
/// the old spelling governs the new one and the other way round, while the
/// audit trail keeps naming the tool the model actually called.
#[cfg(test)]
mod alias_rules {
    use super::*;

    fn rules(pairs: &[(&str, Decision)]) -> Vec<Rule> {
        pairs
            .iter()
            .map(|(key, decision)| Rule::parse_key(key, *decision).unwrap())
            .collect()
    }

    fn gate(mode: Mode, pairs: &[(&str, Decision)]) -> Gate {
        Gate::default().with_mode(mode).with_rules(rules(pairs))
    }

    fn decide_tool(gate: &mut Gate, tool: &str, subject: &str) -> Verdict {
        gate.decide(&CallRequest::new(tool).with_subject(subject))
    }

    /// A rule keyed with the old name still denies the new one, and only the
    /// calls it names: `full-access` allows everything, so a deny here is the
    /// rule talking.
    #[test]
    fn an_old_rule_governs_the_new_name() {
        let mut g = gate(Mode::FullAccess, &[("bash(rm *)", Decision::Deny)]);
        let v = decide_tool(&mut g, "shell", "rm -rf ./build");
        assert_eq!(v.decision, Decision::Deny, "{}", v.reason);
        assert_eq!(v.layer, Layer::Rule);
        assert!(v.reason.contains("bash(rm *)"), "{}", v.reason);
        // The same rule, called by its old spelling.
        assert_eq!(
            decide_tool(&mut g, "bash", "rm -rf ./build").decision,
            Decision::Deny
        );
        // And a command the rule does not name is still allowed.
        assert_eq!(
            decide_tool(&mut g, "shell", "git status").decision,
            Decision::Allow
        );
    }

    /// A rule written under the new spelling still denies a stored session's
    /// old call.
    #[test]
    fn a_new_rule_governs_the_old_name() {
        let mut g = gate(Mode::FullAccess, &[("shell(rm *)", Decision::Deny)]);
        assert_eq!(
            decide_tool(&mut g, "bash", "rm -rf ./build").decision,
            Decision::Deny
        );
        assert_eq!(
            decide_tool(&mut g, "shell", "rm -rf ./build").decision,
            Decision::Deny
        );
        assert_eq!(
            decide_tool(&mut g, "bash", "git status").decision,
            Decision::Allow
        );
    }

    /// A plain rule does the same for every renamed pair, ask included.
    #[test]
    fn a_plain_rule_matches_its_alias_in_both_directions() {
        let mut g = gate(Mode::FullAccess, &[("write", Decision::Deny)]);
        for tool in ["write", "write_file"] {
            let v = decide_tool(&mut g, tool, "src/main.rs");
            assert_eq!(v.decision, Decision::Deny, "{tool}");
            assert_eq!(v.layer, Layer::Rule, "{tool}");
        }
        let mut g = gate(Mode::FullAccess, &[("list_dir", Decision::Ask)]);
        for tool in ["ls", "list_dir"] {
            assert_eq!(
                decide_tool(&mut g, tool, "src").decision,
                Decision::Ask,
                "{tool}"
            );
        }
    }

    /// Every renamed pair gets the same decision and the same layer, whatever
    /// the mode and whether a rule decides or the mode does.
    #[test]
    fn an_alias_and_its_name_agree_in_every_mode() {
        let pairs = [
            ("read", "read_file"),
            ("write", "write_file"),
            ("edit", "edit_file"),
            ("bash", "shell"),
            ("grep", "search_text"),
            ("glob", "find_files"),
            ("ls", "list_dir"),
            ("todo", "update_todos"),
        ];
        let rule_sets: [&[(&str, Decision)]; 3] = [
            &[],
            &[
                ("bash(git *)", Decision::Allow),
                ("write", Decision::Deny),
                ("grep(*secret*)", Decision::Ask),
            ],
            &[
                ("shell(git *)", Decision::Allow),
                ("write_file", Decision::Deny),
                ("search_text(*secret*)", Decision::Ask),
            ],
        ];
        for mode in [
            Mode::ReadOnly,
            Mode::Ask,
            Mode::AcceptEdits,
            Mode::FullAccess,
            Mode::Plan,
        ] {
            for set in rule_sets {
                let mut g = gate(mode, set);
                for (old, new) in pairs {
                    let subject = "git status";
                    let a = decide_tool(&mut g, old, subject);
                    let b = decide_tool(&mut g, new, subject);
                    assert_eq!(a.decision, b.decision, "{mode:?}/{old}/{new}");
                    assert_eq!(a.layer, b.layer, "{mode:?}/{old}/{new}");
                }
            }
        }
    }

    /// The record and its reason name the tool as called, so the audit trail
    /// still shows what was asked even though the rule was matched by alias.
    #[test]
    fn a_record_names_the_tool_as_called() {
        let mut g = gate(Mode::FullAccess, &[("bash(rm *)", Decision::Deny)]);
        let v = decide_tool(&mut g, "shell", "rm -rf ./build");
        assert_eq!(v.decision, Decision::Deny);
        let record = g.log().last().expect("the decision was logged");
        assert_eq!(record.tool, "shell", "record keeps the spelling sent");
        assert_eq!(record.decision, Decision::Deny);
        assert_eq!(record.layer, Layer::Rule);
        assert_eq!(record.rule_key.as_deref(), Some("bash(rm *)"));
        // The old spelling is recorded as itself too.
        let _ = decide_tool(&mut g, "bash", "rm -rf ./build");
        assert_eq!(g.log().last().unwrap().tool, "bash");
    }

    /// A rule key is a glob over spellings, so a glob written over the retired
    /// name keeps governing the tool it was written for. `full-access` decides
    /// nothing but the blocklist and the rules, so a Deny here is the rule.
    #[test]
    fn a_glob_over_an_old_name_still_denies_both_spellings() {
        // (rule key, tool, its other spelling, subject the key names)
        let cases = [
            ("ba*(rm *)", "shell", "bash", "rm -rf ./build"),
            ("gr*(*secret*)", "search_text", "grep", "TOKEN=secret"),
            ("gl*(*.rs)", "find_files", "glob", "main.rs"),
            ("l*(*)", "list_dir", "ls", "src"),
            ("to*(*)", "update_todos", "todo", "plan"),
            ("re*(*)", "read_file", "read", "src/main.rs"),
            ("wr*(*)", "write_file", "write", "src/main.rs"),
            ("ed*(*)", "edit_file", "edit", "src/main.rs"),
        ];
        for (key, new, old, subject) in cases {
            let mut g = gate(Mode::FullAccess, &[(key, Decision::Deny)]);
            for tool in [new, old] {
                let v = decide_tool(&mut g, tool, subject);
                assert_eq!(v.decision, Decision::Deny, "{key} / {tool}: {}", v.reason);
                assert_eq!(v.layer, Layer::Rule, "{key} / {tool}");
            }
        }
    }

    /// And a glob written over the new name governs the old call just as well.
    #[test]
    fn a_glob_over_a_new_name_denies_both_spellings() {
        let cases = [
            ("sh*(rm *)", "shell", "bash", "rm -rf ./build"),
            ("se*(*secret*)", "search_text", "grep", "TOKEN=secret"),
            ("fi*(*.rs)", "find_files", "glob", "main.rs"),
            ("li*(*)", "list_dir", "ls", "src"),
            ("up*(*)", "update_todos", "todo", "plan"),
            ("read_f*(*)", "read_file", "read", "src/main.rs"),
            ("write_f*(*)", "write_file", "write", "src/main.rs"),
            ("edit_f*(*)", "edit_file", "edit", "src/main.rs"),
        ];
        for (key, new, old, subject) in cases {
            let mut g = gate(Mode::FullAccess, &[(key, Decision::Deny)]);
            for tool in [new, old] {
                let v = decide_tool(&mut g, tool, subject);
                assert_eq!(v.decision, Decision::Deny, "{key} / {tool}: {}", v.reason);
                assert_eq!(v.layer, Layer::Rule, "{key} / {tool}");
            }
        }
    }

    /// The wildcards keep meaning what they meant: everything, or every call
    /// with a matching subject, under either spelling.
    #[test]
    fn the_wildcards_still_govern_everything() {
        let mut g = gate(Mode::FullAccess, &[("*", Decision::Deny)]);
        for tool in [
            "read_file",
            "write_file",
            "edit_file",
            "shell",
            "search_text",
            "find_files",
            "list_dir",
            "update_todos",
            "read_lines",
            "read_start",
            "read_end",
            "read_numbered",
            "count_file",
            "list_symbols",
            "read",
            "write",
            "edit",
            "bash",
            "grep",
            "glob",
            "ls",
            "todo",
        ] {
            assert_eq!(
                decide_tool(&mut g, tool, "x").decision,
                Decision::Deny,
                "{tool}"
            );
        }
        let mut g = gate(Mode::Ask, &[("*", Decision::Allow)]);
        assert_eq!(
            decide_tool(&mut g, "shell", "rm -rf x").decision,
            Decision::Allow
        );
        let mut g = gate(Mode::FullAccess, &[("*(rm *)", Decision::Deny)]);
        for tool in ["shell", "bash"] {
            assert_eq!(
                decide_tool(&mut g, tool, "rm -rf ./build").decision,
                Decision::Deny,
                "{tool}"
            );
            assert_eq!(
                decide_tool(&mut g, tool, "git status").decision,
                Decision::Allow,
                "{tool}"
            );
        }
    }

    /// The six readers were never released under another name, so a glob over a
    /// retired reader spelling must not start governing them.
    #[test]
    fn retired_reader_spellings_do_not_govern_the_readers() {
        let readers = [
            ("read_lines", "sl"),
            ("read_start", "he"),
            ("read_end", "ta"),
            ("read_numbered", "nl"),
            ("count_file", "wc"),
            ("list_symbols", "ou"),
        ];
        for (reader, retired) in readers {
            assert_eq!(legacy_tool(reader), None, "{reader} has no old spelling");
            let key = format!("{retired}*(*)");
            let mut g = gate(Mode::FullAccess, &[(key.as_str(), Decision::Deny)]);
            let v = decide_tool(&mut g, reader, "src/main.rs");
            assert_eq!(v.decision, Decision::Allow, "{key} must not reach {reader}");
        }
    }

    /// A glob key is reported as written, next to the spelling the model sent.
    #[test]
    fn a_glob_rule_keeps_the_spelling_sent_in_the_record() {
        let mut g = gate(Mode::FullAccess, &[("ba*(rm *)", Decision::Deny)]);
        let v = decide_tool(&mut g, "shell", "rm -rf ./build");
        assert_eq!(v.decision, Decision::Deny);
        let record = g.log().last().expect("logged");
        assert_eq!(record.tool, "shell");
        assert_eq!(record.rule_key.as_deref(), Some("ba*(rm *)"));
        assert_eq!(record.layer, Layer::Rule);
    }

    /// The plain-rule path, not just pattern rules: a subject-less glob over a
    /// retired name denies both spellings of its tool. Without this, reverting
    /// `plain_rule_decision` to canonicalise the key would leave the suite
    /// green while every plain glob rule denied nothing.
    #[test]
    fn a_subjectless_glob_also_denies_both_spellings() {
        let cases = [
            ("ba*", "shell", "bash"),
            ("gr*", "search_text", "grep"),
            ("gl*", "find_files", "glob"),
            ("to*", "update_todos", "todo"),
            ("re*", "read_file", "read"),
            ("wr*", "write_file", "write"),
            ("ed*", "edit_file", "edit"),
            ("l*", "list_dir", "ls"),
        ];
        for (key, new, old) in cases {
            let mut g = gate(Mode::FullAccess, &[(key, Decision::Deny)]);
            for tool in [new, old] {
                let v = decide_tool(&mut g, tool, "x");
                assert_eq!(v.decision, Decision::Deny, "{key} / {tool}: {}", v.reason);
                assert_eq!(v.layer, Layer::Rule, "{key} / {tool}");
            }
        }
    }

    /// Naming one tool twice under both spellings is deterministic: the
    /// advertised (longer) name is the more specific rule, in either config
    /// order. A deny on the advertised name therefore always wins.
    #[test]
    fn a_config_that_names_one_tool_twice_resolves_toward_the_advertised_name() {
        // `shell = allow` (advertised, longer) beats `bash = deny`.
        for rules in [
            vec![("bash", Decision::Deny), ("shell", Decision::Allow)],
            vec![("shell", Decision::Allow), ("bash", Decision::Deny)],
        ] {
            let mut g = gate(Mode::FullAccess, &rules);
            for tool in ["shell", "bash"] {
                let v = decide_tool(&mut g, tool, "rm -rf x");
                assert_eq!(v.decision, Decision::Allow, "{tool}: {}", v.reason);
            }
        }
        // The reverse pair puts the deny on the advertised name: it wins in
        // either order, so a config cannot widen its own deny by adding one.
        for rules in [
            vec![("shell", Decision::Deny), ("bash", Decision::Allow)],
            vec![("bash", Decision::Allow), ("shell", Decision::Deny)],
        ] {
            let mut g = gate(Mode::FullAccess, &rules);
            for tool in ["shell", "bash"] {
                let v = decide_tool(&mut g, tool, "rm -rf x");
                assert_eq!(v.decision, Decision::Deny, "{tool}: {}", v.reason);
            }
        }
    }

    /// The table is a mirror of `aivora_tools::canonical`; a drift between the
    /// two would silently split rule matching from validation again.
    #[test]
    fn the_alias_table_covers_every_renamed_tool() {
        for (old, new) in [
            ("read", "read_file"),
            ("write", "write_file"),
            ("edit", "edit_file"),
            ("bash", "shell"),
            ("grep", "search_text"),
            ("glob", "find_files"),
            ("ls", "list_dir"),
            ("todo", "update_todos"),
        ] {
            assert_eq!(canonical_tool(old), new);
            assert_eq!(canonical_tool(new), new, "a new name maps to itself");
        }
        // Not a tool, and not aliased: left alone for the caller to refuse.
        assert_eq!(canonical_tool("mystery_tool"), "mystery_tool");
        assert_eq!(canonical_tool("slice"), "slice");
    }
}
