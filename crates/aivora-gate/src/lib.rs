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
//!    (groups: file edits, bash, web). A grant satisfies the ask that
//!    the mode would otherwise raise; it does not override an
//!    explicit rule, the blocklist, or a read-only/plan mode.
//! 5. **Mode** — the session posture: `read-only`, `ask` (default),
//!    `accept-edits`, `full-access`, `plan` (read-only behaviour;
//!    plan approval itself lives outside the gate). See [`Mode`].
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

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
/// ("accept all file edits / bash / web for this session").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GrantGroup {
    FileEdits,
    Bash,
    Web,
}

impl GrantGroup {
    pub fn as_str(&self) -> &'static str {
        match self {
            GrantGroup::FileEdits => "file-edits",
            GrantGroup::Bash => "bash",
            GrantGroup::Web => "web",
        }
    }

    /// The grant group a tool belongs to, if any.
    pub fn for_tool(tool: &str) -> Option<GrantGroup> {
        match classify_tool(tool) {
            ToolKind::Write => Some(GrantGroup::FileEdits),
            ToolKind::Bash => Some(GrantGroup::Bash),
            ToolKind::Web => Some(GrantGroup::Web),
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
            other => Err(RuleError(format!(
                "unknown grant group `{other}` (expected file-edits|bash|web)"
            ))),
        }
    }
}

/// Serializable session-grant state. The gate holds one of these;
/// persisting/restoring it across processes is the runtime's concern
/// (serialize with serde, restore via [`Gate::set_grants`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantSet {
    #[serde(default)]
    pub file_edits: bool,
    #[serde(default)]
    pub bash: bool,
    #[serde(default)]
    pub web: bool,
}

impl GrantSet {
    pub fn grant(&mut self, group: GrantGroup) {
        match group {
            GrantGroup::FileEdits => self.file_edits = true,
            GrantGroup::Bash => self.bash = true,
            GrantGroup::Web => self.web = true,
        }
    }

    pub fn revoke(&mut self, group: GrantGroup) {
        match group {
            GrantGroup::FileEdits => self.file_edits = false,
            GrantGroup::Bash => self.bash = false,
            GrantGroup::Web => self.web = false,
        }
    }

    pub fn contains(&self, group: GrantGroup) -> bool {
        match group {
            GrantGroup::FileEdits => self.file_edits,
            GrantGroup::Bash => self.bash,
            GrantGroup::Web => self.web,
        }
    }

    pub fn granted_groups(&self) -> Vec<GrantGroup> {
        [GrantGroup::FileEdits, GrantGroup::Bash, GrantGroup::Web]
            .into_iter()
            .filter(|g| self.contains(*g))
            .collect()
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
    Bash,
    Web,
    Unknown,
}

pub fn classify_tool(tool: &str) -> ToolKind {
    match tool.to_lowercase().as_str() {
        "read" | "read_file" | "view" | "view_file" | "cat" => ToolKind::Read,
        "slice" | "head" | "tail" | "nl" | "wc" | "sed" | "outline" => ToolKind::Read,
        "grep" | "glob" | "search" | "find" | "find_files" | "ripgrep" => ToolKind::Search,
        "ls" | "list" | "list_files" | "list_dir" | "dir" => ToolKind::List,
        "todo" | "todos" | "todo_write" => ToolKind::Todo,
        "write" | "write_file" | "edit" | "edit_file" | "create" | "create_file" | "delete"
        | "delete_file" | "remove" | "move" | "rename" | "mkdir" | "patch" | "apply_patch" => {
            ToolKind::Write
        }
        "bash" | "shell" | "exec" | "run" | "run_command" | "terminal" => ToolKind::Bash,
        "web" | "web_fetch" | "web_search" | "fetch" | "fetch_url" | "http" | "http_get"
        | "browse" => ToolKind::Web,
        _ => ToolKind::Unknown,
    }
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

/// Specificity of a plain tool rule for ordering matches: an exact
/// name beats a glob, a longer glob beats a shorter one, `*` is last.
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
/// rules, mode checks and the blocklist; `args` is the full argument
/// object, used only for its SHA-256 fingerprint in the record —
/// argument values are never written to the log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallRequest {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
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
            args: None,
            context: CallContext::default(),
        }
    }

    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    /// Attach the full arguments; the subject is extracted from them
    /// (command/path/pattern/url, by tool kind) if not already set.
    pub fn with_args(mut self, args: serde_json::Value) -> Self {
        if self.subject.is_none() {
            self.subject = extract_subject(&self.tool, &args);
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

fn extract_subject(tool: &str, args: &serde_json::Value) -> Option<String> {
    let keys: &[&str] = match classify_tool(tool) {
        ToolKind::Bash => &["command", "cmd", "script"],
        ToolKind::Read | ToolKind::Write | ToolKind::List => &["path", "file_path", "file", "dir"],
        ToolKind::Search => &["pattern", "query", "path"],
        ToolKind::Todo => &[],
        ToolKind::Web => &["url", "query"],
        ToolKind::Unknown => &["command", "path", "pattern", "url", "query"],
    };
    keys.iter()
        .find_map(|k| args.get(*k).and_then(|v| v.as_str()))
        .map(|s| s.to_string())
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

    pub fn has_grant(&self, group: GrantGroup) -> bool {
        self.grants.contains(group)
    }

    pub fn grants(&self) -> GrantSet {
        self.grants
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
            if let Err(error) = append_record_jsonl(path, &record) {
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
            if let Err(error) = append_record_jsonl(path, &record) {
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
        append_records_jsonl(path, &self.log)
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
            matches!(self.mode, Mode::Ask | Mode::AcceptEdits) && self.grants.contains(*group)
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
            if rule.is_pattern() || !glob_match(rule.tool_name(), &req.tool) {
                continue;
            }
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
            if !glob_match(rule.tool_name(), &req.tool) {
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

    fn pattern_matches(
        &self,
        req: &CallRequest,
        kind: ToolKind,
        pattern: &str,
        decision: Decision,
    ) -> bool {
        let subject = req.subject.as_deref().unwrap_or("");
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
            ToolKind::Read | ToolKind::Write | ToolKind::List => {
                // Match against the path as written, expanded,
                // resolved, and relative to the workspace root / cwd,
                // so `write(src/*)`, `write(~/secrets/*)` and
                // `write(/abs/path/*)` all behave as authors expect.
                let pat = normalize_path_for_match(&expand_home_str(pattern));
                self.path_candidates(subject)
                    .iter()
                    .any(|candidate| glob_match(&pat, candidate))
            }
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
                match kind {
                    ToolKind::Read | ToolKind::Search | ToolKind::List | ToolKind::Todo => (
                        Decision::Allow,
                        format!("{mode} mode allows read/search/list/todo tools"),
                    ),
                    ToolKind::Write => (
                        Decision::Deny,
                        format!(
                            "{mode} mode denies file edits; switch to ask or \
                             accept-edits mode to edit"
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
                    ToolKind::Write => {
                        (Decision::Ask, "ask mode asks before file edits".to_string())
                    }
                    ToolKind::Bash => (
                        Decision::Ask,
                        "ask mode asks before running commands".to_string(),
                    ),
                    ToolKind::Web => (Decision::Ask, "ask mode asks before web access".to_string()),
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
                ToolKind::Write => self.accept_edits_decision(req),
                ToolKind::Bash => (
                    Decision::Ask,
                    "accept-edits mode still asks before running commands".to_string(),
                ),
                ToolKind::Web => (
                    Decision::Ask,
                    "accept-edits mode still asks before web access".to_string(),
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
        ToolKind::Read | ToolKind::Write | ToolKind::List => subject.to_string(),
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
pub fn append_record_jsonl(path: &Path, record: &DecisionRecord) -> std::io::Result<()> {
    append_records_jsonl(path, std::slice::from_ref(record))
}

pub fn append_records_jsonl(path: &Path, records: &[DecisionRecord]) -> std::io::Result<()> {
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
    file.sync_data()
}
