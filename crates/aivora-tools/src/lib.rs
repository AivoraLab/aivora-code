//! The tools the model can call. Nothing runs them directly except
//! through the gate in aivora-agent; this crate only defines,
//! validates and executes.
//!
//! Every result is bounded by the shared budget in `budget.rs` (16 KiB /
//! 2,000 lines) and truncation is announced in-band so the model knows to
//! narrow its next call instead of assuming it saw everything. What did not fit
//! is not lost: it is written to the state directory and the notice names the
//! file, which `read_lines` can read a range of.
//!
//! The names in [`TOOL_NAMES`] are the ones the model is offered. The
//! eight tools that predate this naming still answer to their old
//! spelling, for saved session history; `canonical` maps those, and it is
//! the only place in the crate that knows an alias exists.
//!
//! A command that outruns its `shell` timeout is not killed: it becomes a job
//! in `jobs.rs`, which `job_output`, `job_list` and `job_stop` read and end.
//!
//! [`ToolSet`] is how much of [`TOOL_NAMES`] one run is offered. `Full` is
//! today's surface and the default; `Core` is the reading, editing and searching
//! subset, there so the two can be compared on a real task instead of argued
//! about.
//!
//! [`ExtraTools`] is how a surface adds tools this list cannot hold: an MCP
//! server advertises its table at run time, and the table is different for every
//! server and every run. The extra surface is handed in, never registered
//! globally — two sessions in one process may have different servers, and a
//! static registry would be one answer to a question asked once per session.

mod budget;
#[cfg(windows)]
mod direct;
mod jobs;
mod lines;
mod poll;
mod search;
mod state;
mod symbols;
mod text;
mod walk;

/// Stop every background job a run left behind, and wait for them to be gone.
///
/// A command that outlived its `shell` timeout is a whole process group; the
/// session that started it is the only one who knows it exists, so it ends them
/// before it exits rather than leaving them orphaned.
pub use jobs::{running as running_jobs, stop_all_jobs};
/// The directory this user's Aivora keeps its own files in, which is where a cut
/// command output is spilled. Exported because it is the one place that spells the
/// directory out: a caller that needs to point Aivora's state somewhere else — a
/// test, a container, the state move that takes it out of the workspace — needs to
/// see it.
pub use state::state_home;

use aivora_exec::{ColumnOptions, SortOptions, TranslateOptions, UniqueOptions};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// The names the model is offered, in the order they are sent.
pub const TOOL_NAMES: [&str; 38] = [
    "read_file",
    "write_file",
    "edit_file",
    "shell",
    "job_output",
    "job_list",
    "job_stop",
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
    "file_info",
    "compare_files",
    "sort_lines",
    "unique_lines",
    "select_columns",
    "translate_chars",
    "query_json",
    "process_fields",
    "convert_encoding",
    "path_file_name",
    "path_dir_name",
    "resolve_path",
    "dir_size",
    "find_program",
    "hash_file",
    "make_dir",
    "delete_path",
    "copy_path",
    "move_path",
    "stamp_path",
    "write_many_files",
];

/// Tools that only read. They may run beside each other, because none of them
/// can see the others' effects.
const READ_ONLY_TOOLS: [&str; 27] = [
    "job_output",
    "job_list",
    "read_file",
    "search_text",
    "find_files",
    "list_dir",
    "read_lines",
    "read_start",
    "read_end",
    "read_numbered",
    "count_file",
    "list_symbols",
    "file_info",
    "compare_files",
    "sort_lines",
    "unique_lines",
    "select_columns",
    "translate_chars",
    "query_json",
    "process_fields",
    "convert_encoding",
    "path_file_name",
    "path_dir_name",
    "resolve_path",
    "dir_size",
    "find_program",
    "hash_file",
];

/// The names of the reduced set: reading, editing, searching, a shell, the
/// three job tools that follow a shell which outlived its timeout, and the todo
/// list the surface draws above the composer.
///
/// Every entry is a name [`TOOL_NAMES`] advertises, and none is an alias: the
/// reduced set is a subset of the same surface, not a different spelling of it.
/// A write that no core name covers is still a write the model can make with
/// `write_file` or `shell`, which is the point of comparing the two sets on
/// work of the same kind.
///
/// All three job tools, not two: a command that outlives its timeout hands back
/// an id and keeps running, so a run offered `job_output` and `job_list` but not
/// `job_stop` can start a long build and follow it yet has no way to end it — it
/// can watch a cost it is unable to stop paying. The entries stay in
/// [`TOOL_NAMES`] order, which is why `job_stop` follows `job_list`.
///
/// `update_todos` and not the tools it plans with: the plan is one schema that
/// changes nothing on disk, and the system prompt asks even a reduced run to keep
/// a checklist — an instruction to call a tool the set never advertised is a
/// request the model cannot obey. A run offered `update_todos` but no writing
/// tool can still say what it is about to do; the surface draws that list, which
/// is why it belongs to the smallest set rather than the largest.
const CORE_TOOL_NAMES: [&str; 12] = [
    "read_file",
    "write_file",
    "edit_file",
    "shell",
    "job_output",
    "job_list",
    "job_stop",
    "search_text",
    "find_files",
    "list_dir",
    "update_todos",
    "read_lines",
];

/// How much of the tool surface one run advertises.
///
/// Two values, because the question is empirical: does a smaller advertised
/// surface make a session better or worse on the same work? `Full` is today's
/// surface and stays the default until there are numbers from `Core` on real
/// tasks — a missing number is not evidence for a smaller set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolSet {
    /// Every tool this build has: exactly the surface a run had before the sets
    /// existed.
    #[default]
    Full,
    /// The reading, editing and searching subset named by [`CORE_TOOL_NAMES`].
    Core,
}

impl ToolSet {
    /// The name a flag or config value uses for this set.
    pub fn as_str(&self) -> &'static str {
        match self {
            ToolSet::Full => "full",
            ToolSet::Core => "core",
        }
    }

    /// The set a flag or config value names, or `None` for anything else.
    ///
    /// Case-insensitive because a config file is typed by hand, and an unknown
    /// word is `None` rather than a default: quietly advertising the full
    /// surface when the user asked for `core` would make the comparison
    /// meaningless.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "full" => Some(ToolSet::Full),
            "core" => Some(ToolSet::Core),
            _ => None,
        }
    }

    /// Every name this set advertises, in the order they are sent.
    pub fn names(&self) -> &'static [&'static str] {
        match self {
            ToolSet::Full => &TOOL_NAMES,
            ToolSet::Core => &CORE_TOOL_NAMES,
        }
    }

    /// Whether this set advertises `name`.
    ///
    /// The old spellings are advertised by neither set — the model is only ever
    /// offered the current names — but a saved history that calls `grep` still
    /// runs, so the answer is about the tool and not the string: an alias is the
    /// tool it stands for.
    pub fn contains(&self, name: &str) -> bool {
        self.names().contains(&canonical(name))
    }

    /// The definitions sent to the provider: the full surface filtered down to
    /// this set, in the same order.
    ///
    /// Filtering rather than restating the schemas keeps one copy of each
    /// description: a core run advertises the identical `read_file` a full run
    /// does, so the two differ in how many tools are offered and in nothing
    /// else — except where a description would name a tool the set does not
    /// have, which is why the wording is chosen by set (see `definitions_for`).
    pub fn definitions(&self) -> Vec<Value> {
        definitions_for(*self)
    }

    /// The refusal this set gives a name it does not advertise: the shared
    /// `unknown tool:` line, then the tools this run does have.
    ///
    /// The list is the point. A model that guessed a name has to be able to pick
    /// a real one from the same answer, or its next move is a second guess — and
    /// under `Core` the guess it would make from the full surface (a tool that
    /// exists, just not here) is exactly the one that gets refused again.
    pub fn unknown_tool_message(&self, name: &str) -> String {
        unknown_tool_message_for(*self, name)
    }
}

/// The one wording for a name that is not a tool this run has.
///
/// Shared with [`validate`] and with the agent's tool-set check, so a refusal
/// reads the same whether the name never existed or exists but is not
/// advertised here: the model's next move is the same in both cases, and a
/// second wording would only teach it to guess at the difference.
///
/// One line and nothing else, because a caller outside this crate compares the
/// refusal it gets back to this exact string.
pub fn unknown_tool_message(name: &str) -> String {
    format!("unknown tool: {name}")
}

/// The refusal a session with `set` gives `name`: the one line above, then the
/// tools that session does have.
///
/// A model that guessed a name has to be given the alternatives in the same
/// breath, or its next guess is another guess: the list is the set's own names,
/// so the answer is about this run and not about the build. The names are the
/// ones the model was offered — no aliases, because a model that never saw an
/// alias would only be learning a spelling it cannot use.
pub fn unknown_tool_message_for(set: ToolSet, name: &str) -> String {
    format!(
        "{}\nAvailable tools here ({} set): {}. Call one of those, or answer without a tool.",
        unknown_tool_message(name),
        set.as_str(),
        set.names().join(", ")
    )
}

/// Tools a session has beyond the ones this build ships.
///
/// The built-in surface is a list this crate owns; an MCP server's table is not:
/// it is what one server answered when it was asked, for one session, and the
/// next session may have a different one or none at all. So it is handed in as
/// this trait rather than registered anywhere global — two sessions in one
/// process can hold two different servers, and a static registry would answer
/// for both of them with one of them. A caller that hands in nothing gets the
/// built-in surface exactly as it was.
///
/// The three methods are read and called on the same object, so a name
/// [`ExtraTools::names`] reports is a name [`ExtraTools::call`] answers for. The
/// caller checks the name against `names` before dispatching, and the
/// permission gate still decides whether the call may run: this surface says
/// what exists, never what is allowed.
///
/// `call` returns a boxed future rather than being an `async fn` in a trait,
/// which needs a dependency this workspace does not carry. The future is `Send`
/// and borrows the surface, the name and the arguments for its own lifetime, so
/// the caller awaits it where it already is and nothing is copied or kept.
pub trait ExtraTools: Send + Sync {
    /// The definitions this surface advertises, in the shape the built-in ones
    /// use: `{"type": "function", "function": {name, description, parameters}}`.
    fn definitions(&self) -> Vec<Value>;

    /// Every name this surface answers for.
    fn names(&self) -> Vec<String>;

    /// Run one call. The name is one [`ExtraTools::names`] reported; an error is
    /// the tool's own failure, in words a model can read.
    fn call<'a>(
        &'a self,
        name: &'a str,
        args: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send + 'a>>;
}

/// The name this build answers to for `name`.
///
/// The eight tools that shipped before the rename keep answering to their
/// old spelling, because saved session history and old transcripts still
/// call them that way; the model is never offered an alias. The six readers
/// were never released, so their pre-rename spellings are deliberately not
/// here: `slice`, `head`, `tail`, `nl`, `wc` and `outline` are unknown names,
/// and so is `sed`, whose job belongs to `read_lines` and `edit_file`.
///
/// Everything that decides by name — validation, dispatch, execution mode —
/// goes through here, so no other part of this crate has to know an alias
/// exists. An unknown name comes back unchanged, for the caller to refuse.
fn canonical(name: &str) -> &str {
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

/// How a tool may run relative to the other calls of one assistant message.
///
/// A tool declares this, and the agent obeys it: one `Sequential` call
/// anywhere in a batch settles the batch, whatever the config or the batch
/// mode says. The declaration is about the tool's own effects; it never
/// widens what the permission gate allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionMode {
    /// One at a time, in call order. Anything with a side effect.
    Sequential,
    /// Safe to run beside another read-only call.
    Parallel,
}

/// What `name` declares about running beside other calls.
///
/// Fail-safe by construction: a tool this build does not know — one added
/// later, one from an extension, one a model invented — is treated as having
/// side effects and runs alone. `None` is not returned today; it exists so a
/// future tool can say "whatever the batch decides" without changing callers.
pub fn execution_mode(name: &str) -> Option<ExecutionMode> {
    let name = canonical(name);
    if !TOOL_NAMES.contains(&name) {
        return Some(ExecutionMode::Sequential);
    }
    Some(if READ_ONLY_TOOLS.contains(&name) {
        ExecutionMode::Parallel
    } else {
        ExecutionMode::Sequential
    })
}

/// Tool definitions in OpenAI function-calling shape, sent to the
/// provider on every round: the whole surface.
///
/// Kept as it was for the callers that want every tool — a build with no set in
/// mind, a saved history replayed, the tests that read the registry off this
/// function. A session asks for its own set with [`definitions_for`].
pub fn definitions() -> Vec<Value> {
    definitions_for(ToolSet::Full)
}

/// The definitions `set` advertises, in [`TOOL_NAMES`] order.
///
/// Two things differ from one set to another. Which tools appear — the set's own
/// names and no others. And the wording of the tools both sets have, for the two
/// whose description points at other tools: a description that says "use
/// `read_numbered` first" is advice a core run cannot follow, because that tool
/// was never advertised to it, so the model reads an instruction it cannot obey
/// and wastes a call finding that out. Everything else is one copy, identical in
/// both sets.
pub fn definitions_for(set: ToolSet) -> Vec<Value> {
    let all = build_definitions(set);
    match set {
        ToolSet::Full => all,
        ToolSet::Core => all
            .into_iter()
            .filter(|definition| {
                definition
                    .get("function")
                    .and_then(|function| function.get("name"))
                    .and_then(Value::as_str)
                    .is_some_and(|name| set.contains(name))
            })
            .collect(),
    }
}

/// The `read_file` description for `set`.
///
/// The tail names the tool to reach for when the file is too big to read here.
/// A core run may only be told about `read_lines` and `search_text`.
fn read_file_description(set: ToolSet) -> &'static str {
    match set {
        ToolSet::Full => {
            "Read a whole text file. Output is capped at 16384 bytes / 2000 lines (head kept, \
             truncation announced), and the whole file is saved beside the answer so read_lines \
             can read a range of it. A file of 256 KiB or more is not shown at all: the answer is \
             a preview under 4 KiB with the path, the size, the line count, the first 40 and last \
             18 lines and how to read the rest, so no copy is made of a file that is already on \
             disk. For a specific line range of a large file use read_lines, with read_numbered or \
             search_text first if you do not know the line number."
        }
        ToolSet::Core => {
            "Read a whole text file. Output is capped at 16384 bytes / 2000 lines (head kept, \
             truncation announced), and the whole file is saved beside the answer so read_lines \
             can read a range of it. A file of 256 KiB or more is not shown at all: the answer is \
             a preview under 4 KiB with the path, the size, the line count, the first 40 and last \
             18 lines and how to read the rest, so no copy is made of a file that is already on \
             disk. For a specific line range of a large file use read_lines, with search_text \
             first if you do not know which lines hold what you want."
        }
    }
}

/// The `shell` description for `set`: the head names the shell and, for a full
/// set, the reading tools that make a shell command unnecessary; the rest —
/// budget, encoding, timeout, job, credentials — is the same in both.
fn shell_description(set: ToolSet) -> String {
    let head = match set {
        ToolSet::Full => {
            "Run a shell command (PowerShell on Windows, sh elsewhere) and return merged \
             stdout+stderr plus the exit code. Use it only for what no dedicated tool does: \
             reading a file, a line range, a file's start or end, its numbered lines, its size, a \
             regex search or a directory listing all have their own tools."
        }
        ToolSet::Core => {
            "Run a shell command (PowerShell on Windows, sh elsewhere) and return merged \
             stdout+stderr plus the exit code. Use it only for what no dedicated tool does: \
             reading a file, a line range, a regex search and a directory listing all have their \
             own tools (read_file, read_lines, search_text, list_dir), and search_text is what \
             answers a question about where a name appears."
        }
    };
    // Which PowerShell the Windows half describes is the same decision the
    // spawn makes: the 7 where it is installed, the 5.1 elsewhere, and a build
    // that is not Windows never starts either. That last case is told the rule
    // that holds for both — `;` separates statements in each of them — because a
    // cross-platform description has no machine to ask.
    let chaining = match shell_kind() {
        ShellKind::PowerShell7 => "`&&` and `||` chain two commands",
        ShellKind::WindowsPowerShell51 | ShellKind::PosixSh => {
            "two statements are joined with `;` because this PowerShell has no `&&`"
        }
    };
    format!(
        "{head} Choose the working directory with the cwd argument instead of writing \
         `cd <path>; ...` in front of the command. In the ask permission mode every shell call \
         waits for the user to approve it, while the tools above run immediately — so do not use \
         the shell to list, count or read files: Get-ChildItem, dir, ls, Get-Content, cat and \
         Select-String do what list_dir, find_files, search_text, read_file and read_lines \
         already do, with no prompt. On Windows the line is PowerShell — quoting, `$env:NAME` and \
         pipelines are PowerShell's, a cmd.exe spelling such as `%NAME%` is not, and {chaining}. \
         Output is \
         capped at about 16 KiB: the head and the tail are kept, the middle is dropped, and the \
         whole output is saved to a file under Aivora's state directory, named in the result. \
         An output that is not text is not shown at all: its size is reported and its bytes are \
         only in that file. Default timeout 120s, max 600s via timeoutMs: a command that runs \
         past it is not killed — it keeps running as a background job and the result names its \
         id for job_output, job_list and job_stop. API-key, token and secret environment \
         variables (*_API_KEY, *_TOKEN, *_SECRET) are not passed to the command."
    )
}

/// Every definition this build has, worded for `set` but not yet filtered by it.
///
/// Filtering happens in [`definitions_for`], so the two decisions — which tool a
/// set offers, and how that set is told to use it — stay separate.
fn build_definitions(set: ToolSet) -> Vec<Value> {
    vec![
        json!({"type":"function","function":{
            "name":"read_file",
            "description":read_file_description(set),
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{"path":{"type":"string","description":"File path, relative to the working directory or absolute"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"write_file",
            "description":"Write text to a file, creating parent folders. Overwrites the whole file; prefer edit_file for small changes.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string"},
                    "content":{"type":"string","description":"Full new file content"}},
                "required":["path","content"]}}}),
        json!({"type":"function","function":{
            "name":"edit_file",
            "description":"Replace oldText with newText in a file. oldText must match exactly once unless replace_all is true (include surrounding lines to disambiguate); if there is no exact match a whitespace-normalized one is tried, and when neither matches the answer names the closest text and its line. Ambiguous matches are refused. Several places in one file go in `edits`, applied atomically: every entry is matched before anything is written, so one that does not match leaves the file untouched. Use it instead of a shell one-liner or a python script that rewrites a file.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string"},
                    "oldText":{"type":"string","description":"Exact text to replace, copied from the file without any line-number prefix"},
                    "newText":{"type":"string","description":"Replacement text (may be empty to delete)"},
                    "replace_all":{"type":"boolean","description":"Replace every occurrence of oldText instead of refusing when there is more than one (default false)"},
                    "edits":{"type":"array","minItems":1,"description":"Replacements to make in this one file, all or nothing: give this instead of oldText/newText","items":{"type":"object","additionalProperties":false,"properties":{"oldText":{"type":"string"},"newText":{"type":"string"}},"required":["oldText","newText"]}}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"shell",
            "description":shell_description(set),
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "command":{"type":"string"},
                    "cwd":{"type":"string","description":"Working directory for the command (default: current directory)"},
                    "timeoutMs":{"type":"integer","minimum":1,"maximum":600000,"description":"Timeout in milliseconds (default 120000, max 600000)"}},
                "required":["command"]}}}),
        json!({"type":"function","function":{
            "name":"job_output",
            "description":"Read what a background job has written so far — a shell command that outlived its timeout — plus its status and pid. The result covers one budget-sized byte range and names the sinceByte to read on from, so a long-running command can be followed without reading the same output twice.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"Job id, as the shell timeout reported it"},
                    "sinceByte":{"type":"integer","minimum":0,"description":"Byte offset to read from (default 0); the previous result names the next one"}},
                "required":["id"]}}}),
        json!({"type":"function","function":{
            "name":"job_list",
            "description":"List the background jobs of this run, newest first: id, status, how long it has run, its pid and the command it runs. Use it to see what is still running after a shell timeout, and which id to read or stop.",
            "parameters":{"type":"object","additionalProperties":false,"properties":{}}}}),
        json!({"type":"function","function":{
            "name":"job_stop",
            "description":"Stop a background job — its whole process group, so its children go too — and wait until it is gone. Stopping a job that already finished is reported, not an error.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"Job id, from a shell timeout or job_list"}},
                "required":["id"]}}}),
        json!({"type":"function","function":{
            "name":"search_text",
            "description":"Search file contents with a regular expression, one line at a time. Use it instead of a shell grep or a python regex script. The path may be relative to the working directory or absolute (a file or a directory), and the call needs no approval in the ask permission mode. Skips binary files, hidden files, gitignored files and the dependency and build directories (target, node_modules, dist, vendor, ...) unless hidden=true. Caps: 500 results, 2000 chars per line, 16 KiB of output with the rest saved to a file named in the result. Content mode prints path:line:text.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "pattern":{"type":"string","description":"Regular expression to search for"},
                    "path":{"type":"string","description":"File or directory to search, relative to the working directory or absolute (default: .)"},
                    "glob":{"type":"string","description":"Only search files matching this glob, e.g. *.rs or src/**/*.ts"},
                    "ignoreCase":{"type":"boolean","description":"Case-insensitive match (default false)"},
                    "outputMode":{"type":"string","enum":["content","files","count"],"description":"content: matching lines; files: matching file paths; count: matches per file (default content)"},
                    "hidden":{"type":"boolean","description":"Include hidden and gitignored files, never .git/ (default false)"}},
                "required":["pattern"]}}}),
        json!({"type":"function","function":{
            "name":"find_files",
            "description":"List paths matching a glob pattern, e.g. **/*.rs or src/*.ts. Use it instead of a shell find or a python walk. The path may be relative to the working directory or absolute, and the call needs no approval in the ask permission mode. A pattern without / matches the file name at any depth; otherwise it matches the path relative to path. entryType narrows the answer to file or dir (default any); maxDepth stops the walk that many levels below path, which is how you see a tree's shape without reading all of it. Skips hidden and gitignored paths, and the dependency and build directories (target, node_modules, dist, vendor, ...), unless hidden=true. Directories end with /. At most 500 paths are listed, and at most 200000 entries are walked to find them; the result says so when either ceiling stopped the search, and an answer longer than the 16 KiB output budget is cut with the whole of it saved to a file named in the result.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "pattern":{"type":"string"},
                    "path":{"type":"string","description":"Directory to search under, relative to the working directory or absolute (default: .)"},
                    "entryType":{"type":"string","enum":["any","file","dir"],"description":"any: files and directories; file: files only; dir: directories only (default any)"},
                    "maxDepth":{"type":"integer","minimum":1,"description":"Stop the walk this many levels below path (default: the whole tree)"},
                    "hidden":{"type":"boolean","description":"Include hidden and gitignored paths, never .git/ (default false)"}},
                "required":["pattern"]}}}),
        json!({"type":"function","function":{
            "name":"list_dir",
            "description":"List a directory: subdirectories first with a trailing /, then files with sizes. Use it instead of a shell dir or ls. The path may be relative to the working directory or absolute, and the call needs no approval in the ask permission mode. dirsOnly lists subdirectories only; depth (1-5, default 1) lists that many levels below path, indented; summary appends each directory's own file and directory counts, so one call describes a project's shape instead of a loop of calls.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"Directory to list, relative to the working directory or absolute (default: .)"},
                    "dirsOnly":{"type":"boolean","description":"List subdirectories only, no files (default false)"},
                    "depth":{"type":"integer","minimum":1,"maximum":5,"description":"Levels to list below path (default 1)"},
                    "summary":{"type":"boolean","description":"Append each directory's file and subdirectory counts (default false)"}},
                "required":[]}}}),
        json!({"type":"function","function":{
            "name":"update_todos",
            "description":"Replace the whole task plan with the given list and echo it back. Send the full list every time, marking exactly the item you are working on as in_progress.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{"todos":{"type":"array","items":{"type":"object","additionalProperties":false,
                    "properties":{
                        "content":{"type":"string"},
                        "status":{"type":"string","enum":["pending","in_progress","completed"]}},
                    "required":["content","status"]}}},
                "required":["todos"]}}}),
        json!({"type":"function","function":{
            "name":"read_lines",
            "description":"Read chosen line ranges of a text file, 1-based and inclusive, several ranges in one call. This is the way to read a middle section of a large file, and it replaces a shell `sed -n \"a,bp\"` or a python one-liner that prints a range; output is capped at 16384 bytes / 2000 lines.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "ranges":{"type":"array","minItems":1,"description":"Line ranges to print, in the order given","items":{"type":"object","additionalProperties":false,
                        "properties":{
                            "start":{"type":"integer","minimum":1,"description":"First line to print (1-based)"},
                            "end":{"type":"integer","minimum":1,"description":"Last line to print, at or after start (default: to the end of the file)"}},
                        "required":["start"]}}},
                "required":["path","ranges"]}}}),
        json!({"type":"function","function":{
            "name":"read_start",
            "description":"Read the first lines of a text file (default 10). Use it instead of a shell `head -n` or a python one-liner when you only need the top of a file; for a range further in, use read_lines. Output is capped at 16384 bytes / 2000 lines.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "lines":{"type":"integer","minimum":0,"description":"How many lines to keep (default 10)"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"read_end",
            "description":"Read the last lines of a text file (default 10). Use it instead of a shell `tail -n` or a python one-liner when the end of a file is what you need, e.g. the newest lines of a log; output is capped at 16384 bytes / 2000 lines.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "lines":{"type":"integer","minimum":0,"description":"How many lines to keep (default 10)"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"read_numbered",
            "description":"Print every line of a text file with its line number, so you can name exact lines in a follow-up read_lines. Use it instead of a shell `cat -n` or a python one-liner; output is capped at 16384 bytes / 2000 lines.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{"path":{"type":"string","description":"File path, relative to the working directory or absolute"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"count_file",
            "description":"Count a text file's lines, words, bytes and characters without returning its content; an empty file is all zeroes. Use it instead of a shell `wc -l` to decide whether a file needs read_lines or read_file, or to report its size.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{"path":{"type":"string","description":"File path, relative to the working directory or absolute"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"list_symbols",
            "description":"List a source file's definitions (functions, types, impls, methods) with the line number of each, so you can read just that range with read_lines instead of reading the file whole. Use it instead of a shell grep for `fn ` or a python AST one-liner; at most maxLines entries are listed (default 200, 0 means every one).",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "maxLines":{"type":"integer","minimum":0,"description":"Maximum entries to list (default 200, 0 = all)"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"file_info",
            "description":"Show one file's facts: whether it is a file or a directory, its size and its timestamps. It only reads: nothing about the path is changed.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"compare_files",
            "description":"Compare two text files and print the lines that differ, keeping a few unchanged lines around each difference so the change has context. It only reads: neither file is written.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "left":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "right":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "context":{"type":"integer","minimum":0,"description":"Lines of unchanged text to keep around each difference (default 3)"}},
                "required":["left","right"]}}}),
        json!({"type":"function","function":{
            "name":"sort_lines",
            "description":"Sort a text file's lines, optionally reversed, de-duplicated, numeric or case-insensitive, or with `check` only say whether the file is already in order. It only reads: the sorted text is printed, never written back.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "reverse":{"type":"boolean","description":"Descending instead of ascending (default false)"},
                    "unique":{"type":"boolean","description":"Drop duplicate lines, keeping one of each (default false)"},
                    "numeric":{"type":"boolean","description":"Compare by numeric value (default false)"},
                    "ignoreCase":{"type":"boolean","description":"Compare case-insensitively (default false)"},
                    "check":{"type":"boolean","description":"Only report whether the file is already sorted (default false)"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"unique_lines",
            "description":"Collapse a text file's repeated lines, optionally counting them, ignoring case, or keeping only the repeated ones. It only reads: nothing is written back.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "count":{"type":"boolean","description":"Prefix each line with its number of occurrences (default false)"},
                    "ignoreCase":{"type":"boolean","description":"Lines differing only in case count as one (default false)"},
                    "onlyRepeated":{"type":"boolean","description":"Print only the lines that occur more than once (default false)"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"select_columns",
            "description":"Print only the chosen fields of every line of a text file, split on a delimiter or on whitespace runs. It only reads: nothing is written back.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "fields":{"type":"string","description":"Field numbers or ranges to print, e.g. 1,3-5"},
                    "delimiter":{"type":"string","minLength":1,"maxLength":1,"description":"Input field separator, one character (default: whitespace runs)"},
                    "outputDelimiter":{"type":"string","minLength":1,"maxLength":1,"description":"Output field separator, one character (default: the input separator)"},
                    "onlyDelimited":{"type":"boolean","description":"Keep only the lines that contain a separator (default false)"},
                    "complement":{"type":"boolean","description":"Print the fields that were not selected (default false)"}},
                "required":["path","fields"]}}}),
        json!({"type":"function","function":{
            "name":"translate_chars",
            "description":"Translate the characters in `from` into the characters in `to` on every line of a text file, or delete them. It only reads: the file itself keeps its own characters.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "from":{"type":"string","description":"Characters to translate from"},
                    "to":{"type":"string","description":"Characters to translate to (empty when deleting)"},
                    "delete":{"type":"boolean","description":"Delete the characters in from instead of translating them (default false)"},
                    "squeeze":{"type":"boolean","description":"Collapse runs of a translated character into one (default false)"}},
                "required":["path","from","to"]}}}),
        json!({"type":"function","function":{
            "name":"query_json",
            "description":"Run one filter expression over a JSON file and print what it selects. It only reads: the document is never rewritten.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "filter":{"type":"string","description":"Filter expression to apply to the document"}},
                "required":["path","filter"]}}}),
        json!({"type":"function","function":{
            "name":"process_fields",
            "description":"Run a small field program over the fields of every line of a text file, split on a separator or on whitespace runs. It only reads: nothing is written back.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "program":{"type":"string","description":"Field program to run over every line"},
                    "fieldSeparator":{"type":"string","minLength":1,"maxLength":1,"description":"Field separator, one character (default: whitespace runs)"}},
                "required":["path","program"]}}}),
        json!({"type":"function","function":{
            "name":"convert_encoding",
            "description":"Read a file in one encoding and print its text in another, so a Latin-1 or UTF-16 file can be read as UTF-8. It only reads: the file keeps its own encoding.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "from":{"type":"string","description":"The file's current encoding (default: detect it); one of utf-8, utf-16le, utf-16be, latin1"},
                    "to":{"type":"string","description":"The encoding to print in; one of utf-8, utf-16le, utf-16be, latin1"}},
                "required":["path","to"]}}}),
        json!({"type":"function","function":{
            "name":"path_file_name",
            "description":"Print the last part of a path, the way a shell's basename does. It only reads: nothing on disk is touched.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"path_dir_name",
            "description":"Print the directory a path sits in, the way a shell's dirname does. It only reads: nothing on disk is touched.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"resolve_path",
            "description":"Print the absolute, normalised form of a path, the way a shell's realpath does. It only reads: nothing on disk is touched.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"dir_size",
            "description":"Add up the bytes a directory tree holds, optionally including hidden entries. It only reads: nothing on disk is touched.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "all":{"type":"boolean","description":"Include hidden entries in the total (default false)"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"find_program",
            "description":"Print the path of the program a command name would run. It only reads: nothing is executed.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "name":{"type":"string","description":"Command name to look up, e.g. cargo"}},
                "required":["name"]}}}),
        json!({"type":"function","function":{
            "name":"hash_file",
            "description":"Print a file's digest in the chosen algorithm (md5, sha1, sha256, sha384, sha512). It only reads: the file is never modified.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File path, relative to the working directory or absolute"},
                    "algorithm":{"type":"string","enum":["md5","sha1","sha256","sha384","sha512"],"description":"Digest algorithm to use"}},
                "required":["path","algorithm"]}}}),
        json!({"type":"function","function":{
            "name":"make_dir",
            "description":"Create a directory, with its parents when `parents` is true. It changes the file system and is not read-only: the new directory is there afterwards.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"Directory to create, relative to the working directory or absolute"},
                    "parents":{"type":"boolean","description":"Create missing parent directories too (default false)"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"delete_path",
            "description":"Delete a file or a directory, the latter only with `recursive`. It changes the file system and is not read-only: what it removes is gone.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File or directory to delete"},
                    "recursive":{"type":"boolean","description":"Delete a directory and everything in it (default false)"},
                    "force":{"type":"boolean","description":"Ignore a path that is not there (default false)"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"copy_path",
            "description":"Copy a file or, with `recursive`, a directory tree, replacing an existing destination only with `overwrite`. It changes the file system and is not read-only.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "from":{"type":"string","description":"Source path"},
                    "to":{"type":"string","description":"Destination path"},
                    "recursive":{"type":"boolean","description":"Copy a directory and everything in it (default false)"},
                    "overwrite":{"type":"boolean","description":"Replace an existing destination (default false)"}},
                "required":["from","to"]}}}),
        json!({"type":"function","function":{
            "name":"move_path",
            "description":"Move or rename a file or directory, replacing an existing destination only with `overwrite`. It changes the file system and is not read-only: the source is gone afterwards.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "from":{"type":"string","description":"Source path"},
                    "to":{"type":"string","description":"Destination path"},
                    "overwrite":{"type":"boolean","description":"Replace an existing destination (default false)"}},
                "required":["from","to"]}}}),
        json!({"type":"function","function":{
            "name":"stamp_path",
            "description":"Set a file's modification time to now, creating it first when `create` is true. It changes the file system and is not read-only.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "path":{"type":"string","description":"File to stamp"},
                    "create":{"type":"boolean","description":"Create the file when it does not exist (default false)"}},
                "required":["path"]}}}),
        json!({"type":"function","function":{
            "name":"write_many_files",
            "description":"Write the same content to several files at once, appending instead of replacing with `append`. It changes the file system and is not read-only.",
            "parameters":{"type":"object","additionalProperties":false,
                "properties":{
                    "paths":{"type":"array","minItems":1,"items":{"type":"string"},"description":"Files to write, each a path relative to the working directory or absolute"},
                    "content":{"type":"string","description":"Text to write into every file"},
                    "append":{"type":"boolean","description":"Append to each file instead of replacing it (default false)"}},
                "required":["paths","content"]}}}),
    ]
}

// ---------------------------------------------------------------------
// Argument validation. The agent runs this before the permission
// gate so the user is never asked to approve a malformed call, and
// `execute` runs it again so no caller can skip it. Failures are
// plain error strings meant to be handed back to the model.

pub fn validate(name: &str, args: &Value) -> std::result::Result<(), String> {
    // Every check below is keyed on the advertised name, so an old spelling
    // and the new one get the same verdict and the same error text.
    let name = canonical(name);
    let obj = args
        .as_object()
        .ok_or_else(|| format!("invalid arguments for {name}: expected a JSON object"))?;
    let known: &[&str] = match name {
        "read_file" => &["path"],
        "write_file" => &["path", "content"],
        // old_text/new_text accepted as aliases for older histories. `edits` is
        // the all-or-nothing form and replaces them, so a call carries one or
        // the other and never both.
        "edit_file" => &[
            "path",
            "oldText",
            "newText",
            "old_text",
            "new_text",
            "replace_all",
            "edits",
        ],
        "shell" => &["command", "cwd", "timeoutMs"],
        "job_output" => &["id", "sinceByte"],
        "job_list" => &[],
        "job_stop" => &["id"],
        "search_text" => &[
            "pattern",
            "path",
            "glob",
            "ignoreCase",
            "outputMode",
            "hidden",
        ],
        "find_files" => &["pattern", "path", "hidden", "entryType", "maxDepth"],
        "list_dir" => &["path", "dirsOnly", "depth", "summary"],
        "update_todos" => &["todos"],
        "read_lines" => &["path", "ranges"],
        "read_start" => &["path", "lines"],
        "read_end" => &["path", "lines"],
        "read_numbered" => &["path"],
        "count_file" => &["path"],
        "list_symbols" => &["path", "maxLines"],
        "file_info" => &["path"],
        "compare_files" => &["left", "right", "context"],
        "sort_lines" => &[
            "path",
            "reverse",
            "unique",
            "numeric",
            "ignoreCase",
            "check",
        ],
        "unique_lines" => &["path", "count", "ignoreCase", "onlyRepeated"],
        "select_columns" => &[
            "path",
            "fields",
            "delimiter",
            "outputDelimiter",
            "onlyDelimited",
            "complement",
        ],
        "translate_chars" => &["path", "from", "to", "delete", "squeeze"],
        "query_json" => &["path", "filter"],
        "process_fields" => &["path", "program", "fieldSeparator"],
        "convert_encoding" => &["path", "from", "to"],
        "path_file_name" => &["path"],
        "path_dir_name" => &["path"],
        "resolve_path" => &["path"],
        "dir_size" => &["path", "all"],
        "find_program" => &["name"],
        "hash_file" => &["path", "algorithm"],
        "make_dir" => &["path", "parents"],
        "delete_path" => &["path", "recursive", "force"],
        "copy_path" => &["from", "to", "recursive", "overwrite"],
        "move_path" => &["from", "to", "overwrite"],
        "stamp_path" => &["path", "create"],
        "write_many_files" => &["paths", "content", "append"],
        _ => return Err(unknown_tool_message(name)),
    };
    for key in obj.keys() {
        if !known.contains(&key.as_str()) {
            return Err(format!(
                "invalid arguments for {}: unknown argument {:?} (allowed: {})",
                name,
                key,
                known.join(", ")
            ));
        }
    }
    let check = |r: std::result::Result<(), String>| {
        r.map_err(|e| format!("invalid arguments for {name}: {e}"))
    };
    match name {
        "read_file" => check(req_str(args, "path", true)),
        "write_file" => {
            check(req_str(args, "path", true).and_then(|_| req_str(args, "content", false)))
        }
        "edit_file" => check((|| {
            req_str(args, "path", true)?;
            opt_bool(args, "replace_all")?;
            // One of the two forms, never both: a call carrying oldText and an
            // edits list would leave the order of the whole edit undecided.
            if let Some(edits) = given(args, "edits") {
                let items = edits
                    .as_array()
                    .ok_or("\"edits\" must be an array of {oldText, newText} objects")?;
                if items.is_empty() {
                    return Err("\"edits\" must not be empty".to_string());
                }
                if given(args, "oldText").is_some()
                    || given(args, "old_text").is_some()
                    || given(args, "newText").is_some()
                    || given(args, "new_text").is_some()
                {
                    return Err(
                        "give either oldText/newText or edits, not both: edits carries every \
                         replacement of this call"
                            .to_string(),
                    );
                }
                for (index, item) in items.iter().enumerate() {
                    let at = format!("edits[{index}]");
                    if !item.is_object() {
                        return Err(format!("{at} must be an object with oldText and newText"));
                    }
                    aliased_str(item, "oldText", "old_text", true)
                        .map_err(|e| format!("{at}: {e}"))?;
                    aliased_str(item, "newText", "new_text", false)
                        .map_err(|e| format!("{at}: {e}"))?;
                    // A key an edit does not take is refused here rather than
                    // ignored, so a typo cannot silently become a deletion.
                    if let Some(obj) = item.as_object() {
                        for key in obj.keys() {
                            if !["oldText", "newText", "old_text", "new_text"]
                                .contains(&key.as_str())
                            {
                                return Err(format!(
                                    "{at}: unknown argument {key:?} (allowed: oldText, newText)"
                                ));
                            }
                        }
                    }
                }
                return Ok(());
            }
            aliased_str(args, "oldText", "old_text", true)?;
            aliased_str(args, "newText", "new_text", false)
        })()),
        "shell" => check((|| {
            req_str(args, "command", true)?;
            opt_str(args, "cwd")?;
            if let Some(v) = given(args, "timeoutMs") {
                let ms = v
                    .as_u64()
                    .or_else(|| {
                        v.as_f64()
                            .filter(|f| f.fract() == 0.0 && *f >= 0.0)
                            .map(|f| f as u64)
                    })
                    .ok_or("timeoutMs must be a positive integer (milliseconds)")?;
                if ms == 0 {
                    return Err("timeoutMs must be at least 1".to_string());
                }
            }
            Ok(())
        })()),
        // A job id names one record and is never zero: ids start at 1, so a 0
        // is a model guessing rather than a job that ended.
        "job_output" => check((|| {
            req_id(args)?;
            opt_uint(args, "sinceByte")
        })()),
        "job_list" => Ok(()),
        "job_stop" => check(req_id(args)),
        "search_text" => check((|| {
            req_str(args, "pattern", true)?;
            opt_str(args, "path")?;
            opt_str(args, "glob")?;
            opt_bool(args, "ignoreCase")?;
            opt_bool(args, "hidden")?;
            if let Some(v) = given(args, "outputMode") {
                match v.as_str() {
                    Some("content") | Some("files") | Some("count") => {}
                    _ => return Err("outputMode must be one of: content, files, count".to_string()),
                }
            }
            Ok(())
        })()),
        "find_files" => check((|| {
            req_str(args, "pattern", true)?;
            opt_str(args, "path")?;
            opt_bool(args, "hidden")?;
            opt_uint(args, "maxDepth")?;
            if let Some(v) = given(args, "entryType") {
                match v.as_str() {
                    Some("any") | Some("file") | Some("dir") => {}
                    _ => return Err("entryType must be one of: any, file, dir".to_string()),
                }
            }
            Ok(())
        })()),
        "list_dir" => check((|| {
            opt_str(args, "path")?;
            opt_bool(args, "dirsOnly")?;
            opt_bool(args, "summary")?;
            opt_uint(args, "depth")?;
            // A depth of zero asks for no level at all, and a depth past the
            // crate's ceiling is work, not output: the caller is told the range
            // rather than quietly given a shorter walk than it asked for.
            if let Some(depth) = uint_arg(args, "depth") {
                if depth == 0 || depth > search::MAX_LS_DEPTH {
                    return Err(format!(
                        "depth must be between 1 and {}",
                        search::MAX_LS_DEPTH
                    ));
                }
            }
            Ok(())
        })()),
        "update_todos" => check(validate_todos(args)),
        "read_lines" => check((|| {
            req_str(args, "path", true)?;
            validate_ranges(args)
        })()),
        "read_start" | "read_end" => check((|| {
            req_str(args, "path", true)?;
            opt_uint(args, "lines")
        })()),
        "read_numbered" | "count_file" => check(req_str(args, "path", true)),
        "list_symbols" => check((|| {
            req_str(args, "path", true)?;
            opt_uint(args, "maxLines")
        })()),
        "file_info" | "path_file_name" | "path_dir_name" | "resolve_path" => {
            check(req_str(args, "path", true))
        }
        "compare_files" => check((|| {
            req_str(args, "left", true)?;
            req_str(args, "right", true)?;
            opt_uint(args, "context")
        })()),
        "sort_lines" => check((|| {
            req_str(args, "path", true)?;
            opt_bool(args, "reverse")?;
            opt_bool(args, "unique")?;
            opt_bool(args, "numeric")?;
            opt_bool(args, "ignoreCase")?;
            opt_bool(args, "check")
        })()),
        "unique_lines" => check((|| {
            req_str(args, "path", true)?;
            opt_bool(args, "count")?;
            opt_bool(args, "ignoreCase")?;
            opt_bool(args, "onlyRepeated")
        })()),
        "select_columns" => check((|| {
            req_str(args, "path", true)?;
            req_str(args, "fields", true)?;
            opt_char(args, "delimiter")?;
            opt_char(args, "outputDelimiter")?;
            opt_bool(args, "onlyDelimited")?;
            opt_bool(args, "complement")
        })()),
        "translate_chars" => check((|| {
            req_str(args, "path", true)?;
            req_str(args, "from", true)?;
            req_str(args, "to", false)?;
            opt_bool(args, "delete")?;
            opt_bool(args, "squeeze")
        })()),
        "query_json" => check((|| {
            req_str(args, "path", true)?;
            req_str(args, "filter", true)
        })()),
        "process_fields" => check((|| {
            req_str(args, "path", true)?;
            req_str(args, "program", true)?;
            opt_char(args, "fieldSeparator")
        })()),
        "convert_encoding" => check((|| {
            req_str(args, "path", true)?;
            opt_encoding(args, "from")?;
            req_str(args, "to", true)
        })()),
        "dir_size" => check((|| {
            req_str(args, "path", true)?;
            opt_bool(args, "all")
        })()),
        "find_program" => check(req_str(args, "name", true)),
        "hash_file" => check((|| {
            req_str(args, "path", true)?;
            required_algorithm(args)
        })()),
        "make_dir" => check((|| {
            req_str(args, "path", true)?;
            opt_bool(args, "parents")
        })()),
        "delete_path" => check((|| {
            req_str(args, "path", true)?;
            opt_bool(args, "recursive")?;
            opt_bool(args, "force")
        })()),
        "copy_path" => check((|| {
            req_str(args, "from", true)?;
            req_str(args, "to", true)?;
            opt_bool(args, "recursive")?;
            opt_bool(args, "overwrite")
        })()),
        "move_path" => check((|| {
            req_str(args, "from", true)?;
            req_str(args, "to", true)?;
            opt_bool(args, "overwrite")
        })()),
        "stamp_path" => check((|| {
            req_str(args, "path", true)?;
            opt_bool(args, "create")
        })()),
        "write_many_files" => check((|| {
            required_paths(args)?;
            req_str(args, "content", false)?;
            opt_bool(args, "append")
        })()),
        // A name this build does not have is the caller's mistake, not an
        // impossibility to assert away. A surface that offers tools of its own —
        // a server's, say — can hand one here by accident, and a library that
        // panics on a bad argument takes the whole process down with it. Saying
        // so is the answer both callers can act on.
        _ => Err(unknown_tool_message(name)),
    }
}

fn req_str(args: &Value, key: &str, non_empty: bool) -> std::result::Result<(), String> {
    match args.get(key) {
        None => Err(format!("missing required argument {:?}", key)),
        Some(v) => match v.as_str() {
            None => Err(format!("{:?} must be a string", key)),
            Some(s) if non_empty && s.trim().is_empty() => {
                Err(format!("{:?} must not be empty", key))
            }
            Some(_) => Ok(()),
        },
    }
}

/// The argument's value unless it is absent or `null`: a model that
/// sends `null` for an optional field means "not given", which is how
/// the tool bodies read it (`lines_arg`, `ranges_arg`, `maxLines`).
/// Only optional arguments go through here; a required one is checked
/// by `req_str`, which refuses `null` like any other non-string.
fn given<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get(key).filter(|v| !v.is_null())
}

fn opt_str(args: &Value, key: &str) -> std::result::Result<(), String> {
    match given(args, key) {
        None => Ok(()),
        Some(v) => match v.as_str() {
            Some(s) if !s.trim().is_empty() => Ok(()),
            _ => Err(format!("{:?} must be a non-empty string when given", key)),
        },
    }
}

fn opt_bool(args: &Value, key: &str) -> std::result::Result<(), String> {
    match given(args, key) {
        None => Ok(()),
        Some(v) if v.is_boolean() => Ok(()),
        Some(_) => Err(format!("{:?} must be a boolean", key)),
    }
}

/// Exactly one of `key` / `alias` must be present as a string.
fn aliased_str(
    args: &Value,
    key: &str,
    alias: &str,
    non_empty: bool,
) -> std::result::Result<(), String> {
    match (args.get(key), args.get(alias)) {
        (Some(_), Some(_)) => Err(format!("give only one of {:?} / {:?}", key, alias)),
        (Some(_), None) => req_str(args, key, non_empty),
        (None, Some(_)) => req_str(args, alias, non_empty),
        (None, None) => Err(format!("missing required argument {:?}", key)),
    }
}

fn validate_todos(args: &Value) -> std::result::Result<(), String> {
    let todos = args
        .get("todos")
        .and_then(|v| v.as_array())
        .ok_or("\"todos\" must be an array of {content, status}")?;
    if todos.len() > 200 {
        return Err("\"todos\" is capped at 200 items".to_string());
    }
    for (i, item) in todos.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("todos[{}] must be an object {{content, status}}", i))?;
        for key in obj.keys() {
            if key != "content" && key != "status" {
                return Err(format!("todos[{}]: unknown field {:?}", i, key));
            }
        }
        match obj.get("content").and_then(|v| v.as_str()) {
            Some(s) if !s.trim().is_empty() => {}
            _ => return Err(format!("todos[{i}].content must be a non-empty string")),
        }
        match obj.get("status").and_then(|v| v.as_str()) {
            Some("pending") | Some("in_progress") | Some("completed") => {}
            _ => {
                return Err(format!(
                    "todos[{i}].status must be one of: pending, in_progress, completed"
                ))
            }
        }
    }
    Ok(())
}

/// An optional count (`lines`, `maxLines`): a non-negative integer,
/// never a string of digits and never a fraction.
fn opt_uint(args: &Value, key: &str) -> std::result::Result<(), String> {
    match given(args, key) {
        None => Ok(()),
        Some(v) if v.as_u64().is_some() => Ok(()),
        Some(_) => Err(format!("{:?} must be a non-negative integer", key)),
    }
}

/// The `id` a job tool is called with: present, and at least 1, because job ids
/// start there and a 0 can only be a guess.
fn req_id(args: &Value) -> std::result::Result<(), String> {
    match args.get("id") {
        None => Err("missing required argument \"id\"".to_string()),
        Some(v) => match v.as_u64() {
            Some(0) => Err("\"id\" must be at least 1".to_string()),
            Some(_) => Ok(()),
            None => Err("\"id\" must be a positive integer".to_string()),
        },
    }
}

/// `ranges` is a non-empty array of `{start, end}`: 1-based, `end`
/// optional and never before `start`. Out-of-order or overlapping
/// ranges are the caller's business; nonsense is not.
fn validate_ranges(args: &Value) -> std::result::Result<(), String> {
    let ranges = args
        .get("ranges")
        .and_then(|v| v.as_array())
        .ok_or("\"ranges\" must be an array of {start, end}")?;
    if ranges.is_empty() {
        return Err("\"ranges\" must not be empty".to_string());
    }
    for (i, item) in ranges.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("ranges[{}] must be an object {{start, end}}", i))?;
        for key in obj.keys() {
            if key != "start" && key != "end" {
                return Err(format!("ranges[{}]: unknown field {:?}", i, key));
            }
        }
        let start = match obj.get("start").and_then(|v| v.as_u64()) {
            Some(n) if n >= 1 => n,
            _ => {
                return Err(format!(
                    "ranges[{i}].start must be an integer of at least 1"
                ))
            }
        };
        if let Some(end) = obj.get("end").filter(|v| !v.is_null()) {
            match end.as_u64() {
                Some(n) if n >= start => {}
                Some(_) => return Err(format!("ranges[{i}].end must be at or after start")),
                None => return Err(format!("ranges[{i}].end must be an integer of at least 1")),
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Execution. Assumes nothing: validates first, never panics on bad
// input, returns model-readable errors.

pub fn execute(name: &str, args: &Value) -> Result<String> {
    execute_in(name, args, &std::env::current_dir().unwrap_or_default())
}

/// Execute with an explicit working directory. Relative `path`
/// arguments resolve against `cwd`; nothing reads the process-wide
/// current directory, so sessions in different folders can coexist.
pub fn execute_in(name: &str, args: &Value, cwd: &std::path::Path) -> Result<String> {
    execute_in_cancel(name, args, cwd, None)
}

pub fn execute_in_cancel(
    name: &str,
    args: &Value,
    cwd: &std::path::Path,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<String> {
    validate(name, args).map_err(|e| anyhow::anyhow!(e))?;
    // From here on the advertised name is what matters: an old spelling has
    // already been validated, and it dispatches and defaults exactly like the
    // name it stands for.
    let name = canonical(name);
    // A `null` for an optional argument means "not given" (see `given`), so
    // drop those keys before anything asks whether a key is present. The cwd
    // and default-path injection below tests presence, and a `"path": null`
    // left in place would skip the injection and leave the tool reading the
    // process-wide current directory — the one thing a session must not do.
    let mut cleaned = args.clone();
    if let Some(obj) = cleaned.as_object_mut() {
        obj.retain(|_, value| !value.is_null());
    }
    let args = if cwd.as_os_str().is_empty() {
        &cleaned
    } else {
        if let Some(obj) = cleaned.as_object_mut() {
            // `left` and `right` are paths like `path` is: a comparison given as
            // bare names must resolve in the session's folder, not in whatever
            // directory the process happens to run in. `from`/`to` are paths only
            // for the two tools that move bytes between them — `convert_encoding`
            // names encodings with those keys — and `paths` is a whole array.
            let mut keys: Vec<&str> = vec!["path", "cwd", "left", "right"];
            if matches!(name, "copy_path" | "move_path") {
                keys.extend(["from", "to"]);
            }
            for key in keys {
                if let Some(p) = obj.get(key).and_then(|x| x.as_str()) {
                    let path = std::path::Path::new(p);
                    if path.is_relative() {
                        obj.insert(
                            key.to_string(),
                            Value::String(cwd.join(path).to_string_lossy().into_owned()),
                        );
                    }
                }
            }
            if name == "write_many_files" {
                if let Some(items) = obj.get_mut("paths").and_then(|v| v.as_array_mut()) {
                    for item in items.iter_mut() {
                        if let Some(p) = item.as_str() {
                            let path = std::path::Path::new(p);
                            if path.is_relative() {
                                *item =
                                    Value::String(cwd.join(path).to_string_lossy().into_owned());
                            }
                        }
                    }
                }
            }
            if name == "shell" && !obj.contains_key("cwd") {
                obj.insert(
                    "cwd".to_string(),
                    Value::String(cwd.to_string_lossy().into_owned()),
                );
            }
            if matches!(name, "search_text" | "find_files" | "list_dir")
                && !obj.contains_key("path")
            {
                obj.insert(
                    "path".to_string(),
                    Value::String(cwd.to_string_lossy().into_owned()),
                );
            }
        }
        &cleaned
    };
    match name {
        "read_file" => read_file(str_arg(args, "path")),
        "write_file" => write_file(str_arg(args, "path"), str_arg(args, "content")),
        "edit_file" => {
            // One list of replacements either way: `edits` is the form for several
            // places in one file, and oldText/newText is that list with one entry.
            // Validation has already refused a call that carries both.
            let replacements: Vec<Replacement> = match args.get("edits").and_then(Value::as_array) {
                Some(items) => items
                    .iter()
                    .map(|item| Replacement {
                        old: aliased_arg(item, "oldText", "old_text"),
                        new: aliased_arg(item, "newText", "new_text"),
                    })
                    .collect(),
                None => vec![Replacement {
                    old: aliased_arg(args, "oldText", "old_text"),
                    new: aliased_arg(args, "newText", "new_text"),
                }],
            };
            edit_file(
                str_arg(args, "path"),
                &replacements,
                bool_arg(args, "replace_all"),
            )
        }
        "shell" => bash_cancel(
            str_arg(args, "command"),
            args.get("cwd").and_then(|v| v.as_str()),
            args.get("timeoutMs")
                .and_then(|v| {
                    v.as_u64().or_else(|| {
                        v.as_f64()
                            .filter(|f| f.fract() == 0.0 && *f >= 0.0)
                            .map(|f| f as u64)
                    })
                })
                .unwrap_or(120_000),
            cancel,
        ),
        "job_output" => jobs::output(
            uint_arg(args, "id").unwrap_or(0) as u64,
            uint_arg(args, "sinceByte").map(|since| since as u64),
        ),
        "job_list" => jobs::list(),
        "job_stop" => jobs::stop(uint_arg(args, "id").unwrap_or(0) as u64),
        "search_text" => search::grep(
            str_arg(args, "pattern"),
            args.get("path").and_then(|v| v.as_str()).unwrap_or("."),
            args.get("glob").and_then(|v| v.as_str()),
            args.get("ignoreCase")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            args.get("outputMode")
                .and_then(|v| v.as_str())
                .unwrap_or("content"),
            args.get("hidden")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            cancel,
        ),
        "find_files" => search::glob_matching(
            str_arg(args, "pattern"),
            args.get("path").and_then(|v| v.as_str()).unwrap_or("."),
            bool_arg(args, "hidden"),
            search::GlobOptions {
                entry: search::EntryType::parse(args.get("entryType").and_then(|v| v.as_str())),
                max_depth: uint_arg(args, "maxDepth"),
            },
            cancel,
        ),
        "list_dir" => search::ls_with(
            args.get("path").and_then(|v| v.as_str()).unwrap_or("."),
            search::LsOptions {
                dirs_only: bool_arg(args, "dirsOnly"),
                depth: uint_arg(args, "depth").unwrap_or(1),
                summary: bool_arg(args, "summary"),
            },
        ),
        "update_todos" => todo(args),
        "read_lines" => lines::read_lines(args, cancel),
        "read_start" => lines::read_start(args),
        "read_end" => lines::read_end(args),
        "read_numbered" => lines::read_numbered(args),
        "count_file" => lines::count_file(args),
        "list_symbols" => symbols::list_symbols(args),
        "file_info" => budgeted(
            "file_info",
            aivora_exec::file_info(Path::new(str_arg(args, "path"))),
        ),
        "compare_files" => budgeted(
            "compare_files",
            aivora_exec::compare_files(
                Path::new(str_arg(args, "left")),
                Path::new(str_arg(args, "right")),
                uint_arg(args, "context").unwrap_or(DEFAULT_DIFF_CONTEXT),
                cancel,
            ),
        ),
        "sort_lines" => budgeted(
            "sort_lines",
            aivora_exec::sort_lines(
                Path::new(str_arg(args, "path")),
                &SortOptions {
                    reverse: bool_arg(args, "reverse"),
                    unique: bool_arg(args, "unique"),
                    numeric: bool_arg(args, "numeric"),
                    ignore_case: bool_arg(args, "ignoreCase"),
                    check: bool_arg(args, "check"),
                },
                cancel,
            ),
        ),
        "unique_lines" => budgeted(
            "unique_lines",
            aivora_exec::unique_lines(
                Path::new(str_arg(args, "path")),
                &UniqueOptions {
                    count: bool_arg(args, "count"),
                    ignore_case: bool_arg(args, "ignoreCase"),
                    only_repeated: bool_arg(args, "onlyRepeated"),
                },
            ),
        ),
        "select_columns" => budgeted(
            "select_columns",
            aivora_exec::select_columns(
                Path::new(str_arg(args, "path")),
                &ColumnOptions {
                    fields: str_arg(args, "fields").to_string(),
                    delimiter: char_arg(args, "delimiter"),
                    output_delimiter: char_arg(args, "outputDelimiter"),
                    only_delimited: bool_arg(args, "onlyDelimited"),
                    complement: bool_arg(args, "complement"),
                },
            ),
        ),
        "translate_chars" => budgeted(
            "translate_chars",
            aivora_exec::translate_chars(
                Path::new(str_arg(args, "path")),
                &TranslateOptions {
                    from: str_arg(args, "from").to_string(),
                    to: str_arg(args, "to").to_string(),
                    delete: bool_arg(args, "delete"),
                    squeeze: bool_arg(args, "squeeze"),
                },
            ),
        ),
        "query_json" => budgeted(
            "query_json",
            aivora_exec::query_json(
                Path::new(str_arg(args, "path")),
                str_arg(args, "filter"),
                cancel,
            ),
        ),
        "process_fields" => {
            // The crate takes the text, so the read is the tools' own; its errors
            // already name this tool, so they are not prefixed twice.
            match text::read_text(str_arg(args, "path"), "process_fields") {
                Ok(body) => budgeted(
                    "process_fields",
                    aivora_exec::process_fields(
                        &body,
                        str_arg(args, "program"),
                        char_arg(args, "fieldSeparator"),
                        cancel,
                    ),
                ),
                Err(error) => Err(error),
            }
        }
        "convert_encoding" => budgeted(
            "convert_encoding",
            aivora_exec::convert_encoding(
                Path::new(str_arg(args, "path")),
                args.get("from").and_then(|v| v.as_str()),
                str_arg(args, "to"),
                cancel,
            ),
        ),
        "path_file_name" => budgeted(
            "path_file_name",
            aivora_exec::path_file_name(str_arg(args, "path")),
        ),
        "path_dir_name" => budgeted(
            "path_dir_name",
            aivora_exec::path_dir_name(str_arg(args, "path")),
        ),
        "resolve_path" => budgeted(
            "resolve_path",
            aivora_exec::resolve_path(Path::new(str_arg(args, "path"))),
        ),
        "dir_size" => budgeted(
            "dir_size",
            aivora_exec::dir_size(
                Path::new(str_arg(args, "path")),
                bool_arg(args, "all"),
                cancel,
            ),
        ),
        "find_program" => budgeted(
            "find_program",
            // A relative name with a separator resolves against the session's
            // folder, like every other path this crate is handed.
            aivora_exec::find_program(
                str_arg(args, "name"),
                (!cwd.as_os_str().is_empty()).then_some(cwd),
            ),
        ),
        "hash_file" => budgeted(
            "hash_file",
            match aivora_exec::parse_algorithm(str_arg(args, "algorithm")) {
                Some(algorithm) => {
                    aivora_exec::hash_file(Path::new(str_arg(args, "path")), algorithm, cancel)
                }
                None => Err(anyhow::anyhow!(
                    "unknown algorithm {:?} (supported: {})",
                    str_arg(args, "algorithm"),
                    aivora_exec::algorithm_names().join(", ")
                )),
            },
        ),
        "make_dir" => budgeted_write(
            "make_dir",
            &[str_arg(args, "path")],
            aivora_exec::make_dir(
                Path::new(str_arg(args, "path")),
                bool_arg(args, "parents"),
                cancel,
            ),
        ),
        "delete_path" => budgeted_write(
            "delete_path",
            &[str_arg(args, "path")],
            aivora_exec::delete_path(
                Path::new(str_arg(args, "path")),
                bool_arg(args, "recursive"),
                bool_arg(args, "force"),
                cancel,
            ),
        ),
        "copy_path" => budgeted_write(
            "copy_path",
            &[str_arg(args, "from"), str_arg(args, "to")],
            aivora_exec::copy_path(
                Path::new(str_arg(args, "from")),
                Path::new(str_arg(args, "to")),
                bool_arg(args, "recursive"),
                bool_arg(args, "overwrite"),
                cancel,
            ),
        ),
        "move_path" => budgeted_write(
            "move_path",
            &[str_arg(args, "from"), str_arg(args, "to")],
            aivora_exec::move_path(
                Path::new(str_arg(args, "from")),
                Path::new(str_arg(args, "to")),
                bool_arg(args, "overwrite"),
                cancel,
            ),
        ),
        "stamp_path" => budgeted_write(
            "stamp_path",
            &[str_arg(args, "path")],
            aivora_exec::stamp_path(
                Path::new(str_arg(args, "path")),
                bool_arg(args, "create"),
                cancel,
            ),
        ),
        "write_many_files" => {
            let targets: Vec<&str> = args
                .get("paths")
                .and_then(|v| v.as_array())
                .map(|items| items.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            let files: Vec<std::path::PathBuf> =
                targets.iter().map(std::path::PathBuf::from).collect();
            budgeted_write(
                "write_many_files",
                &targets,
                aivora_exec::write_many_files(
                    &files,
                    str_arg(args, "content"),
                    bool_arg(args, "append"),
                    cancel,
                ),
            )
        }
        _ => anyhow::bail!("{}", unknown_tool_message(name)),
    }
}

/// Safe after `validate`: required string arguments are present.
fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

/// An optional boolean, `false` when it is not given.
fn bool_arg(args: &Value, key: &str) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// An optional non-negative integer as a `usize`.
fn uint_arg(args: &Value, key: &str) -> Option<usize> {
    args.get(key)
        .and_then(|v| v.as_u64())
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
}

/// An optional single-character string.
fn char_arg(args: &Value, key: &str) -> Option<char> {
    args.get(key)
        .and_then(|v| v.as_str())
        .and_then(|s| s.chars().next())
}

/// How many unchanged lines `compare_files` keeps around a difference when the
/// caller does not say.
const DEFAULT_DIFF_CONTEXT: usize = 3;

/// A tool's output: the crate's error with the tool's name in front, then the
/// shared budget with a hint that names the tool.
fn budgeted(tool: &str, result: Result<String>) -> Result<String> {
    let text = result.map_err(|error| anyhow::anyhow!("{tool}: {error}"))?;
    Ok(budget::truncate_head_clipped(
        &text,
        &format!(
            "Ask {tool} for less: one result is capped at {} bytes / {} lines.",
            budget::MAX_BYTES,
            budget::MAX_LINES
        ),
    ))
}

/// A tool that changes the file system: the same budget as every other result,
/// and every path it touched dropped from the crate's read cache — only once the
/// call has succeeded, because a failed write changed nothing worth forgetting.
fn budgeted_write(tool: &str, touched: &[&str], result: Result<String>) -> Result<String> {
    let text = budgeted(tool, result)?;
    for path in touched.iter().filter(|path| !path.is_empty()) {
        aivora_exec::invalidate(Path::new(path));
    }
    Ok(text)
}

/// The `paths` array of `write_many_files`: at least one path, each a non-empty
/// string.
fn required_paths(args: &Value) -> std::result::Result<(), String> {
    let items = args
        .get("paths")
        .and_then(|v| v.as_array())
        .ok_or("\"paths\" must be an array of file paths")?;
    if items.is_empty() {
        return Err("\"paths\" must not be empty".to_string());
    }
    for (i, item) in items.iter().enumerate() {
        match item.as_str() {
            Some(path) if !path.trim().is_empty() => {}
            _ => return Err(format!("paths[{i}] must be a non-empty string")),
        }
    }
    Ok(())
}

/// An optional one-character argument, for the separators.
fn opt_char(args: &Value, key: &str) -> std::result::Result<(), String> {
    match given(args, key) {
        None => Ok(()),
        Some(v) => match v.as_str() {
            Some(s) if s.chars().count() == 1 => Ok(()),
            _ => Err(format!("{key:?} must be a single character")),
        },
    }
}

/// An optional encoding name, from the crate's list of the ones it can convert.
fn opt_encoding(args: &Value, key: &str) -> std::result::Result<(), String> {
    let names = aivora_exec::encoding_names();
    match given(args, key) {
        None => Ok(()),
        Some(v) => match v.as_str() {
            Some(name) if names.iter().any(|n| n.eq_ignore_ascii_case(name)) => Ok(()),
            _ => Err(format!("{key:?} must be one of: {}", names.join(", "))),
        },
    }
}

/// The required `algorithm` of `hash_file`, named by the crate's own list, so
/// the error tells the model what it can ask for.
fn required_algorithm(args: &Value) -> std::result::Result<(), String> {
    let supported = aivora_exec::algorithm_names().join(", ");
    match args.get("algorithm").and_then(|v| v.as_str()) {
        Some(name) if aivora_exec::parse_algorithm(name).is_some() => Ok(()),
        Some(name) => Err(format!(
            "unknown algorithm {name:?} (supported: {supported})"
        )),
        None => Err("missing required argument \"algorithm\"".to_string()),
    }
}

fn aliased_arg<'a>(args: &'a Value, key: &str, alias: &str) -> &'a str {
    args.get(key)
        .or_else(|| args.get(alias))
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

fn read_file(path: &str) -> Result<String> {
    // The crate reads, decodes and refuses a binary sample, so this tool shows
    // a file the way the six readers show it: one cached read, replacement
    // characters where the bytes were not UTF-8, a UTF-16 body behind its mark
    // as its own text. What is left here is the empty-file courtesy, the preview
    // for a file too large to read here, and the budget.
    let text = text::read_text(path, "read_file")?;
    if text.is_empty() {
        return Ok(format!("{path} is empty"));
    }
    // A file this large is previewed rather than cut. The original is on disk
    // already — at the path in the preview — so copying it into the state
    // directory would spend two I/O passes to duplicate something the next call
    // can read directly, and a head of sixteen kibibytes of a megabyte file is
    // not the part anyone wanted.
    let on_disk = std::fs::metadata(path).map(|meta| meta.len()).ok();
    if on_disk.is_some_and(|bytes| bytes >= budget::PREVIEW_FROM_BYTES) {
        return Ok(budget::file_preview(
            path,
            &text,
            on_disk.unwrap_or(text.len() as u64),
        ));
    }
    Ok(budget::truncate_head_clipped(
        &text,
        "Use read_lines for the range you need, or search_text to find it; the rest was not shown.",
    ))
}

fn write_file(path: &str, content: &str) -> Result<String> {
    let target = Path::new(path);
    if target.is_dir() {
        anyhow::bail!("write_file: {path} is a directory");
    }
    let existed = target.exists();
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("write_file: cannot create parent folders for {path}"))?;
    }
    std::fs::write(target, content).with_context(|| format!("write_file: cannot write {path}"))?;
    // A same-length rewrite can keep the size and the timestamp the reader
    // cached, so the cache is told the bytes under this path changed.
    aivora_exec::invalidate(target);
    Ok(format!(
        "{} {} ({} bytes)",
        if existed { "overwrote" } else { "created" },
        path,
        content.len()
    ))
}

/// One replacement one `edit_file` call asked for.
struct Replacement<'a> {
    old: &'a str,
    new: &'a str,
}

/// What one replacement did, in the terms the report needs.
#[derive(Clone, Copy)]
struct Applied {
    /// How the text was found: `exact`, `exact (inside a line)` or
    /// `whitespace-normalized`.
    how: &'static str,
    /// The 1-based line the first replacement starts on.
    line: usize,
    /// How many places were replaced.
    count: usize,
    old_lines: usize,
    new_lines: usize,
}

/// Replace text in one file, all or nothing.
///
/// Every replacement is applied to the text the one before it produced, and the
/// file is written once, at the end — which is what makes a call with several
/// edits atomic. A later edit that does not match fails the call before any of
/// the earlier ones reaches the disk, so the file is either fully changed or
/// untouched: a half-applied edit of several is the one outcome that cannot be
/// read off the result and cannot be undone by re-reading the file.
fn edit_file(path: &str, replacements: &[Replacement], replace_all: bool) -> Result<String> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("edit_file: cannot read {path} as text"))?;
    let mut current = text;
    let mut applied: Vec<Applied> = Vec::with_capacity(replacements.len());
    for (index, replacement) in replacements.iter().enumerate() {
        match replace_in(path, &current, replacement, replace_all) {
            Ok((next, report)) => {
                current = next;
                applied.push(report);
            }
            Err(reason) if replacements.len() > 1 => {
                anyhow::bail!("edit_file: nothing was written: edits[{index}]: {reason}");
            }
            Err(reason) => anyhow::bail!("edit_file: {reason}"),
        }
    }
    std::fs::write(path, &current).with_context(|| format!("edit_file: cannot write {path}"))?;
    aivora_exec::invalidate(Path::new(path));
    Ok(edit_report(path, replacements, &applied))
}

/// One replacement, and the text it produced.
fn replace_in(
    path: &str,
    text: &str,
    replacement: &Replacement,
    replace_all: bool,
) -> std::result::Result<(String, Applied), String> {
    let (old, new) = (replacement.old, replacement.new);
    if old.is_empty() {
        return Err(format!(
            "oldText is empty; give the text to replace in {path}"
        ));
    }
    if old == new {
        return Err(format!(
            "oldText and newText are identical, nothing to change in {path}"
        ));
    }
    let shape = Applied {
        how: "exact",
        line: 0,
        count: 1,
        old_lines: old.lines().count().max(1),
        new_lines: new.lines().count(),
    };

    let exact = text.matches(old).count();
    if exact > 1 && !replace_all {
        return Err(format!(
            "oldText matches {exact} times in {path}; include more surrounding lines so it matches \
             exactly once, or pass replace_all to replace every occurrence"
        ));
    }
    // An exact match aligned to whole lines wins outright. An exact
    // match strictly inside a line (the model dropped the line's
    // indentation) must not win: replacing the substring would keep
    // the original indentation and stack newText's on top of it.
    // Those fall through to whole-line normalized matching, with
    // the substring replace kept only as a last resort below.
    let exact_pos = if exact == 1 { text.find(old) } else { None };
    let first = exact_pos.unwrap_or_else(|| text.find(old).unwrap_or(0));
    let aligned = exact_pos.is_some_and(|pos| line_aligned(text, pos, old.len()));
    if exact > 0 && (replace_all || aligned) {
        let replaced = if replace_all {
            text.replace(old, new)
        } else {
            text.replacen(old, new, 1)
        };
        return Ok((
            replaced,
            Applied {
                line: line_number(text, first),
                count: exact,
                ..shape
            },
        ));
    }

    // No exact whole-line match: try matching whole lines with whitespace
    // normalized (indentation / spacing / CRLF differences forgiven).
    let chunks = split_keeping_ends(text);
    let old_lines: Vec<String> = old.lines().map(normalize_line).collect();
    if old_lines.iter().all(|line| line.is_empty()) {
        return Err(format!(
            "oldText is only whitespace; give the actual text to replace in {path}"
        ));
    }
    let file_lines: Vec<String> = chunks
        .iter()
        .map(|chunk| normalize_line(line_body(chunk)))
        .collect();
    let mut starts: Vec<usize> = Vec::new();
    if old_lines.len() <= file_lines.len() {
        for start in 0..=(file_lines.len() - old_lines.len()) {
            if file_lines[start..start + old_lines.len()] == old_lines[..] {
                starts.push(start);
            }
        }
    }
    if starts.is_empty() {
        // Last resort: the unaligned exact substring match.
        if let Some(pos) = exact_pos {
            return Ok((
                text.replacen(old, new, 1),
                Applied {
                    line: line_number(text, pos),
                    ..shape
                },
            ));
        }
        return Err(not_found(path, text, old, &old_lines));
    }
    if starts.len() > 1 && !replace_all {
        let where_: Vec<String> = starts.iter().map(|start| (start + 1).to_string()).collect();
        return Err(format!(
            "oldText matches {} places in {} after whitespace normalization (lines {}); \
             include more surrounding lines so it matches exactly once, or pass replace_all to \
             replace every one",
            starts.len(),
            path,
            where_.join(", ")
        ));
    }
    if replace_all {
        starts = without_overlap(starts, old_lines.len());
    } else {
        starts.truncate(1);
    }
    let replaced = replace_blocks(&chunks, &starts, old_lines.len(), new);
    Ok((
        replaced,
        Applied {
            how: "whitespace-normalized",
            line: starts[0] + 1,
            count: starts.len(),
            ..shape
        },
    ))
}

/// `text` as lines that keep their own terminator: `"...\n"`, `"...\r\n"`, or
/// `"..."` for a last line the file does not end.
///
/// A file is not one thing: a repository can hold a file whose lines end three
/// ways, and a tool that rewrites it must put back what it found. Rebuilding the
/// text from `lines()` — which drops every terminator and every `\r` — turns the
/// whole file into one ending, which is a change nobody asked for and a diff
/// nobody wants.
fn split_keeping_ends(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            out.push(&text[start..=index]);
            start = index + 1;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// The line without its terminator.
fn line_body(chunk: &str) -> &str {
    let body = chunk.strip_suffix('\n').unwrap_or(chunk);
    body.strip_suffix('\r').unwrap_or(body)
}

/// The terminator a line carries: `"\r\n"`, `"\n"`, or `""` for a last line with
/// none.
fn line_end(chunk: &str) -> &'static str {
    if chunk.ends_with("\r\n") {
        "\r\n"
    } else if chunk.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

/// A line with its whitespace collapsed to single spaces.
fn normalize_line(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The 1-based number of the line `pos` falls on.
fn line_number(text: &str, pos: usize) -> usize {
    text[..pos].matches('\n').count() + 1
}

/// Whether the match at `pos` covers whole lines: nothing but a line break before
/// it, and a line break (or the end of the file) after it.
fn line_aligned(text: &str, pos: usize, len: usize) -> bool {
    let before_ok = pos == 0 || text[..pos].ends_with('\n');
    let end = pos + len;
    let after_ok =
        end == text.len() || text[end..].starts_with('\n') || text[end..].starts_with("\r\n");
    before_ok && after_ok
}

/// The `starts` of a replacement list that do not overlap `span` lines.
///
/// Whole-line matching can find a match inside the match before it (`a\na` twice
/// in `a\na\na`); replacing both would replace the middle line twice.
fn without_overlap(starts: Vec<usize>, span: usize) -> Vec<usize> {
    let mut kept: Vec<usize> = Vec::with_capacity(starts.len());
    for start in starts {
        if kept.last().is_none_or(|last| start >= last + span) {
            kept.push(start);
        }
    }
    kept
}

/// The text with every block in `starts` (each `span` lines long) replaced by
/// `new`, everything else copied byte for byte.
fn replace_blocks(chunks: &[&str], starts: &[usize], span: usize, new: &str) -> String {
    let mut out = String::new();
    let mut cursor = 0usize;
    for &start in starts {
        for chunk in &chunks[cursor..start] {
            out.push_str(chunk);
        }
        push_replacement(&mut out, chunks, start, span, new);
        cursor = start + span;
    }
    for chunk in &chunks[cursor..] {
        out.push_str(chunk);
    }
    out
}

/// Append `new` as the replacement for `chunks[start..start + span]`.
///
/// The lines that were not replaced keep the terminators they had; the ones this
/// wrote take the terminator of the block they replace, so a file whose lines end
/// `\r\n` gains `\r\n` lines and a mixed file is not converted to one ending.
fn push_replacement(out: &mut String, chunks: &[&str], start: usize, span: usize, new: &str) {
    let term = replacement_terminator(chunks, start, span);
    let block_ended = !line_end(chunks[start + span - 1]).is_empty();
    let normalized = new.replace("\r\n", "\n");
    let mut parts: Vec<&str> = if normalized.is_empty() {
        Vec::new()
    } else {
        normalized.split('\n').collect()
    };
    // A trailing newline in newText says the text ended at a line boundary; it is
    // not an empty line of its own, and the block's own terminator is what ends
    // the replacement.
    if parts.len() > 1 && parts.last().is_some_and(|part| part.is_empty()) {
        parts.pop();
    }
    for (index, part) in parts.iter().enumerate() {
        out.push_str(part);
        if index + 1 < parts.len() || block_ended {
            out.push_str(term);
        }
    }
}

/// The terminator the replacement's own lines take: the first one the block
/// replaced, else the last one before it, else `\n` for a file that has none.
fn replacement_terminator(chunks: &[&str], start: usize, span: usize) -> &'static str {
    for chunk in &chunks[start..start + span] {
        let end = line_end(chunk);
        if !end.is_empty() {
            return end;
        }
    }
    for chunk in chunks[..start].iter().rev() {
        let end = line_end(chunk);
        if !end.is_empty() {
            return end;
        }
    }
    "\n"
}

/// The refusal a replacement that matched nowhere earns: what was tried, the
/// closest text there is, and — when the text was copied out of a numbered
/// listing — why it could not match.
///
/// The suggestion is capped at a dozen lines: a model that sent the wrong text
/// needs to see the shape of the right one, not the file.
fn not_found(path: &str, text: &str, old: &str, old_lines: &[String]) -> String {
    let mut message =
        format!("oldText not found in {path} (tried exact and whitespace-normalized matching)");
    if let Some((line, shown)) = nearest_match(text, old_lines) {
        message.push_str(&format!("\nThe closest text is at line {line}:"));
        for one in shown {
            message.push_str("\n  ");
            message.push_str(&one);
        }
        message.push_str(
            "\nCompare that with the oldText you sent: indentation, quoting and the exact \
             characters have to match the file.",
        );
    }
    if numbered_prefix(old) {
        message.push_str(
            "\nThe oldText you sent begins each line with a line number (`12: text` or \
             `12\ttext`), which is how read_lines and read_numbered print a range: strip those \
             numbers and send the file's own text.",
        );
    }
    message
}

/// The place in the file most like what `oldText` asked for, with its number.
///
/// Only windows that share whole lines with `oldText` are scored, and only up to
/// the first line that does anything at all — the point is to show the model the
/// text it tried to replace, not to guess what it meant.
fn nearest_match(text: &str, old_lines: &[String]) -> Option<(usize, Vec<String>)> {
    /// Lines past this one are not scored: a file that large is not something a
    /// suggestion helps with, and the caller already refused the edit.
    const SCANNED_LINES: usize = 200_000;
    /// How much of a line has to be shared before it is worth showing: one
    /// matching character is a coincidence, six is the text the model meant.
    const SHARED: usize = 6;

    let first = old_lines.iter().find(|line| !line.is_empty())?;
    let chunks = split_keeping_ends(text);
    let bodies: Vec<String> = chunks
        .iter()
        .map(|chunk| line_body(chunk).to_string())
        .collect();
    let norm: Vec<String> = bodies.iter().map(|body| normalize_line(body)).collect();
    let span = old_lines.len();
    let mut best: Option<(usize, usize)> = None;
    for start in 0..norm.len().min(SCANNED_LINES) {
        // A window that holds a whole line of oldText is the near one; when none
        // does (the usual case: one character wrong in one line), the shared
        // beginning of the line is what is left to go on.
        let whole = old_lines
            .iter()
            .enumerate()
            .filter(|&(offset, line)| norm.get(start + offset) == Some(line))
            .count();
        let shared = common_prefix(&norm[start], first);
        if whole == 0 && shared < SHARED {
            continue;
        }
        let score = whole * 1_000 + shared;
        if best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, start));
        }
    }
    let (_, start) = best?;
    let end = (start + span.max(1)).min(bodies.len()).min(start + 12);
    let shown: Vec<String> = (start..end)
        .map(|index| {
            let line: String = bodies[index].chars().take(200).collect();
            format!("{:>5}: {line}", index + 1)
        })
        .collect();
    Some((start + 1, shown))
}

/// How many characters two lines share at their start, which is what says two
/// nearly identical lines are the same line and not two lines that both begin
/// with a word.
fn common_prefix(left: &str, right: &str) -> usize {
    left.chars()
        .zip(right.chars())
        .take_while(|(a, b)| a == b)
        .count()
}

/// Whether every non-empty line of `old` starts with a line number and a
/// separator, the way a numbered read prints one.
fn numbered_prefix(old: &str) -> bool {
    let mut saw_one = false;
    for line in old.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        saw_one = true;
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        let rest = &trimmed[digits..];
        if digits == 0 || !(rest.starts_with(": ") || rest.starts_with('\t')) {
            return false;
        }
    }
    saw_one
}

/// What one `edit_file` call did, in the shape the model already reads:
/// `(exact match at line 12)`, then the lines it wrote.
///
/// A call that replaced several places lists one summary line each instead of
/// twenty lines of text per place: what the model has to confirm is that every
/// place it named was found, and the file is one read away for the rest.
fn edit_report(path: &str, replacements: &[Replacement], applied: &[Applied]) -> String {
    let mut out = if applied.len() == 1 {
        let one = applied[0];
        let found = if one.count == 1 {
            format!("{} match at line {}", one.how, one.line)
        } else {
            format!(
                "{} matches, {} occurrences, the first at line {}",
                one.how, one.count, one.line
            )
        };
        format!(
            "edited {} ({}): replaced {} line(s) with {} line(s)",
            path, found, one.old_lines, one.new_lines
        )
    } else {
        let mut out = format!(
            "edited {}: {} replacements applied, every one of them matched",
            path,
            applied.len()
        );
        for (index, one) in applied.iter().enumerate() {
            out.push_str(&format!(
                "\n{}. {} at line {}: {} line(s) -> {} line(s)",
                index + 1,
                one.how,
                one.line,
                one.old_lines,
                one.new_lines
            ));
        }
        out
    };
    // The lines that were written, short of a file's worth of them: an answer
    // that repeated them all said nothing the model did not just send, and an
    // edit that replaced fifty lines would spend the budget on it.
    let cap = if applied.len() == 1 { 20 } else { 5 };
    for (index, replacement) in replacements.iter().enumerate() {
        let lines: Vec<&str> = replacement.new.lines().collect();
        if lines.is_empty() {
            out.push_str("\n(text removed)");
            continue;
        }
        if applied.len() > 1 {
            out.push_str(&format!("\n{}.", index + 1));
        }
        for line in lines.iter().take(cap) {
            out.push_str(&format!("\n+ {line}"));
        }
        if lines.len() > cap {
            out.push_str(&format!("\n... (+{} more lines)", lines.len() - cap));
        }
    }
    budget::truncate_head(
        &out,
        "The edit succeeded; re-read the file to see the full result.",
    )
}

fn todo(args: &Value) -> Result<String> {
    let todos = args
        .get("todos")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if todos.is_empty() {
        return Ok("plan cleared (0 items)".to_string());
    }
    let done = todos
        .iter()
        .filter(|t| t.get("status").and_then(|v| v.as_str()) == Some("completed"))
        .count();
    let mut out = format!("plan updated ({}/{} completed):", done, todos.len());
    for item in &todos {
        let mark = match item.get("status").and_then(|v| v.as_str()) {
            Some("completed") => "[x]",
            Some("in_progress") => "[~]",
            _ => "[ ]",
        };
        let content = item.get("content").and_then(|v| v.as_str()).unwrap_or("");
        out.push_str(&format!("\n{mark} {content}"));
    }
    Ok(budget::truncate_head(&out, "Keep the plan shorter."))
}

// ---------------------------------------------------------------------
// shell: the command runner, the timeout, and the spill file
// for output too long to send back whole.

const BASH_DEFAULT_TIMEOUT_MS: u64 = 120_000;
const BASH_MAX_TIMEOUT_MS: u64 = 600_000;

/// How much of one command's output the model is shown: the head and the tail of
/// it, sixteen kibibytes in all.
///
/// A build log or a listing of a whole tree is worth a few lines of the model's
/// attention, not a hundred thousand tokens of it: the same call repeated in the
/// next turn would send those tokens again. Both ends are kept because both carry
/// something — the start says what ran and what it worked on, the end says how it
/// went — and the middle, which is usually the repetitive part, is the part that
/// is spilled to a file instead.
const SHELL_OUTPUT_BUDGET: usize = 16 * 1024;

/// Room inside that budget for the line that reports the cut, so the whole result
/// stays within [`SHELL_OUTPUT_BUDGET`]. A spill path is about a hundred
/// characters and the line around it another hundred, so this is a comfortable
/// ceiling rather than a measured one; a state directory whose path is longer than
/// the reserve lets a cut result pass the budget by the difference, which is the
/// right way round — the model should learn where the rest of its output is.
const SHELL_CUT_NOTICE: usize = 400;

// ---------------------------------------------------------------------
// shell: which program runs the command line
//
// Windows has two PowerShelves and they do not read the same command line, so
// the platform alone does not say what a `shell` call can be asked to do. The
// choice is made once, from `PATH`, and everything that has to say something
// about the shell — the spawn below, the tool description, the system prompt —
// reads that one answer instead of guessing it separately.

/// The shell one `shell` call starts on this machine.
///
/// Which one there is decides what a command line may say. PowerShell 7 and
/// later, run as `pwsh`, reads `&&` and `||` as chain operators of its own; the
/// 5.1 that ships with Windows reads neither, and a line using one is a parse
/// error there. Everything that describes the shell — the description the model
/// chooses the tool by, and the system prompt's own paragraph — is built from
/// this, so nothing tells the model about a shell it will not get.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    /// PowerShell 7 or later, run as `pwsh`.
    PowerShell7,
    /// Windows PowerShell 5.1, run as `powershell.exe`.
    WindowsPowerShell51,
    /// `sh -c`, on every platform that is not Windows.
    PosixSh,
}

impl ShellKind {
    /// The shell as the model writes for it, for a sentence that has to name it
    /// rather than name the platform.
    pub fn name(self) -> &'static str {
        match self {
            ShellKind::PowerShell7 => "pwsh (PowerShell 7 or later)",
            ShellKind::WindowsPowerShell51 => "Windows PowerShell 5.1 (powershell.exe)",
            ShellKind::PosixSh => "sh",
        }
    }

    /// Whether `&&` and `||` chain two commands in this shell.
    pub fn chains_with_and_or(self) -> bool {
        !matches!(self, ShellKind::WindowsPowerShell51)
    }
}

/// The shell [`bash_cancel`] starts here.
pub fn shell_kind() -> ShellKind {
    #[cfg(windows)]
    {
        match powershell_program() {
            WindowsPowerShell::Seven => ShellKind::PowerShell7,
            WindowsPowerShell::Five => ShellKind::WindowsPowerShell51,
        }
    }
    #[cfg(not(windows))]
    {
        ShellKind::PosixSh
    }
}

/// The two PowerShelves a Windows `shell` call can start.
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowsPowerShell {
    /// `pwsh`: PowerShell 7 and later, installed on top of Windows.
    Seven,
    /// `powershell.exe`: the 5.1 that ships with Windows.
    Five,
}

#[cfg(windows)]
impl WindowsPowerShell {
    /// The program name a [`Command`] is given.
    fn program(self) -> &'static str {
        match self {
            WindowsPowerShell::Seven => "pwsh",
            WindowsPowerShell::Five => "powershell",
        }
    }
}

/// The names a Windows `PATH` is searched for, most wanted first: a machine with
/// PowerShell 7 installed has the 5.1 as well, and only the 7 reads `&&`.
#[cfg(windows)]
const POWERSHELL_PROGRAMS: [&str; 2] = ["pwsh", "powershell"];

/// Which of [`POWERSHELL_PROGRAMS`] `path` holds.
///
/// A file is the whole test: the question is whether the name resolves, since a
/// directory called `pwsh` is not a program. Both spellings are looked for
/// because a Windows search of `PATH` adds `.exe` to a name without one, so
/// `pwsh` and `pwsh.exe` are one program and a listing only ever shows one of
/// them. The `path` is a parameter rather than a read of the environment so this
/// can be tested against a directory built for the test.
#[cfg(windows)]
fn powershell_programs_on(path: Option<&std::ffi::OsStr>) -> Vec<&'static str> {
    let Some(path) = path else {
        return Vec::new();
    };
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(path).collect();
    POWERSHELL_PROGRAMS
        .into_iter()
        .filter(|program| {
            dirs.iter().any(|dir| {
                dir.join(program).is_file() || dir.join(format!("{program}.exe")).is_file()
            })
        })
        .collect()
}

/// Which PowerShell to run, out of the ones the search found.
///
/// Apart from the search so the preference can be tested by name instead of by
/// what this machine happens to have installed. The order is decided here and
/// not by the order of the directories: a machine with both runs the 7 whether
/// or not its install comes first on `PATH`. A machine with neither falls back on
/// the 5.1, which every Windows install has — a fallback that cannot be picked is
/// worse than a slower shell, and the 5.1 is the one that can be counted on.
#[cfg(windows)]
fn choose_powershell(found: &[&str]) -> WindowsPowerShell {
    if found.contains(&"pwsh") {
        WindowsPowerShell::Seven
    } else {
        WindowsPowerShell::Five
    }
}

/// The PowerShell this process runs `shell` with, decided once and remembered.
///
/// A search of `PATH` and nothing more. Starting a candidate to ask its version
/// would be a process spent on a question that is answered once for the life of
/// the process, and a `pwsh` that is on `PATH` but will not start is a broken
/// install the turn already reports, in its own words, when it tries to run one.
#[cfg(windows)]
fn powershell_program() -> WindowsPowerShell {
    static CHOSEN: std::sync::OnceLock<WindowsPowerShell> = std::sync::OnceLock::new();
    *CHOSEN.get_or_init(|| {
        choose_powershell(&powershell_programs_on(std::env::var_os("PATH").as_deref()))
    })
}

/// The switches every Windows `shell` call passes, before the encoded script.
///
/// `-NoProfile` so a profile of the reader's cannot change what a command does,
/// `-NonInteractive` so nothing waits for an answer nobody can give, and
/// `-EncodedCommand` so the script arrives as base64 UTF-16LE that the host
/// decodes itself. The same three for both PowerShelves: they are the oldest
/// argument this tool has, and the 7 accepts them as the 5.1 does.
#[cfg(windows)]
const POWERSHELL_SWITCHES: [&str; 3] = ["-NoProfile", "-NonInteractive", "-EncodedCommand"];

/// The command one Windows `shell` call runs.
///
/// The shell is passed in rather than looked up here, so the one decision in
/// [`powershell_program`] is also the one the argument list can be tested
/// against.
#[cfg(windows)]
fn windows_shell_command(shell: WindowsPowerShell, command: &str) -> Command {
    let mut c = Command::new(shell.program());
    c.args(POWERSHELL_SWITCHES);
    c.arg(encoded_command(&powershell_script(command)));
    c
}

/// The script one Windows `shell` call runs: the console settings first, then
/// the command exactly as it was written.
///
/// Both encodings are set before the command runs, because both decide whether
/// its text survives the trip: `[Console]::OutputEncoding` is what PowerShell
/// decodes a child process' bytes with and what it writes the answer as, and
/// `$OutputEncoding` is what it encodes with when it pipes text into a native
/// program. Left at the code page, a UTF-8 program's Vietnamese came out as
/// mojibake in the model's answer.
///
/// The progress stream is silenced for a duller reason: with its streams
/// redirected, PowerShell serialises progress records into stderr as XML, so a
/// clean `echo` answered with fifty lines of markup before it — text the model
/// would read as the command's own output.
///
/// The command is appended rather than quoted: it is already a script the model
/// wrote, and wrapping it would put a second parser between the model and the
/// process.
#[cfg(windows)]
fn powershell_script(command: &str) -> String {
    format!(
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
         $OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
         $ProgressPreference = 'SilentlyContinue'\n\
         {command}\n\
         if ($null -ne $LASTEXITCODE) {{ exit $LASTEXITCODE }}\n\
         if (-not $?) {{ exit 1 }}\n"
    )
}

/// The error text inside the container an encoded command's errors arrive in.
///
/// `-EncodedCommand` makes the host serialise error records as CLIXML, so a
/// command PowerShell could not find came back as an XML document with the
/// sentence buried in `<S S="Error">` elements — the model, reading the answer to
/// learn what went wrong, saw markup instead of the reason. A native program's
/// stderr is not affected: that arrives as text, and this is the PowerShell half
/// only.
///
/// Every `<S S="Error">…</S>` payload is decoded in order and the container is
/// dropped. Bytes holding no such payload come back untouched, so a plain result
/// cannot be damaged by a guess about its shape.
#[cfg(windows)]
fn strip_clixml(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    const OPEN: &str = "<S S=\"Error\">";
    let text = String::from_utf8_lossy(bytes);
    if !text.contains("#< CLIXML") {
        return bytes.into();
    }
    let mut out = String::new();
    let mut rest = text.as_ref();
    while let Some(start) = rest.find(OPEN) {
        let body = &rest[start + OPEN.len()..];
        let Some(end) = body.find("</S>") else {
            break;
        };
        // Each record usually ends in the escaped line break; one that does not
        // would otherwise be joined to the sentence before it.
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&clixml_text(&body[..end]));
        rest = &body[end..];
    }
    if out.trim().is_empty() {
        return bytes.into();
    }
    out.into_bytes().into()
}

/// `bytes` with the container a Windows shell error arrives in opened.
///
/// Both readers of shell output go through this — the command that finished and
/// the job a cut command became — so an error reads the same either way. On Unix
/// there is no container and the bytes come back untouched.
fn without_clixml(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    #[cfg(windows)]
    {
        strip_clixml(bytes)
    }
    #[cfg(not(windows))]
    {
        std::borrow::Cow::Borrowed(bytes)
    }
}

/// One CLIXML text run, with the escapes the format writes put back.
///
/// The order matters: the paired carriage-return escape is one sequence, and
/// `&amp;` is undone last so an escaped `&amp;lt;` does not become a tag.
#[cfg(windows)]
fn clixml_text(raw: &str) -> String {
    raw.replace("_x000D__x000A_", "\n")
        .replace("_x000A_", "\n")
        .replace("_x000D_", "\r")
        .replace("_x0009_", "\t")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The `-EncodedCommand` value for `script`: UTF-16LE in base64.
///
/// PowerShell decodes this argument itself, so the script never passes through a
/// command line parser or the console's code page; encoding it here, in Rust,
/// keeps the one step that has to be exactly right out of the shell.
#[cfg(windows)]
fn encoded_command(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    base64(&bytes)
}

/// Base64 with padding, the standard alphabet: what `-EncodedCommand` expects.
///
/// Twenty lines rather than a dependency: this is the only base64 this crate
/// needs, and a crate-wide dependency for it would be a bigger surface than the
/// algorithm.
#[cfg(windows)]
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let triple = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[(triple >> 18) as usize & 0x3f] as char);
        out.push(ALPHABET[(triple >> 12) as usize & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(triple >> 6) as usize & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[triple as usize & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

/// Commands whose Windows meaning is not the engine's POSIX one.
///
/// Each of these is either a cmd.exe/PowerShell builtin with no POSIX twin, or a
/// word that exists on both sides with a different job: `find` is Windows' text
/// search and the engine reads the Unix directory walker, `type` prints a file
/// where the engine has no such command, and `date` and `time` prompt for input
/// on Windows.
#[cfg(windows)]
const WINDOWS_SHELL_COMMANDS: [&str; 27] = [
    "attrib", "cd", "chdir", "chcp", "cls", "cmd", "color", "copy", "date", "del", "dir", "erase",
    "find", "findstr", "md", "mklink", "move", "path", "pause", "popd", "pushd", "rd", "ren",
    "rename", "rmdir", "set", "setx",
];

/// Whether `command` belongs to the Windows shell rather than to the in-process
/// engine.
///
/// The engine reads a POSIX command line, and on Windows most lines mean the same
/// thing: `echo hi | tr a-z A-Z`, `seq 1 200` and `sleep 1` are answered by it in
/// microseconds and answered the way the model expects. A few do not, and asking
/// the engine about them is how a session on Windows lost commands the shell runs
/// perfectly well:
///
/// * `%` is cmd's variable syntax and `$` is PowerShell's. The engine reads
///   `$NAME` the POSIX way, so it answered `echo "$env:PATH"` with an empty
///   variable and printed `:PATH` — and it read `echo %CD%` as literal text
///   rather than the directory. Both spellings are the shell's business.
/// * `cd` is a directory change the engine keeps to itself, so the answer says
///   nothing happened while the model believes the session moved.
/// * `find "text" file` is Windows' own search; the engine sees the Unix spelling
///   of the same word and looks for a path called `text`.
///
/// Those go to the shell. Everything else keeps the fast path, which is the point
/// of the engine: a line it can answer costs no process.
///
/// The name is checked in **every** segment of the line, not only the first word
/// of the whole thing. `echo hi; cd ..` starts with a word the engine answers and
/// ends with one it does not, and reading only the first was how the second half
/// reached a runner that has no directory of its own to change: the answer said
/// `hi` and the session never moved. A segment is what a shell splits a line on —
/// `;`, `&&`, `||`, `|`, and a newline.
#[cfg(windows)]
fn windows_shell_owns(command: &str) -> bool {
    if command.contains('%') || command.contains('$') {
        return true;
    }
    // Splitting on the single characters covers the doubled operators as well:
    // `&&` is two separators with an empty segment between them, and an empty
    // segment has no first word to match.
    command
        .split([';', '|', '&', '\r', '\n'])
        .filter_map(first_word)
        .any(|word| WINDOWS_SHELL_COMMANDS.contains(&word.as_str()))
}

/// The first word of one command segment, rid of quoting and lowercased, or
/// nothing when the segment holds no word.
#[cfg(windows)]
fn first_word(segment: &str) -> Option<String> {
    let word = segment.split_whitespace().next()?;
    let word = word
        .trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase();
    (!word.is_empty()).then_some(word)
}

/// Whether the in-process engine should be asked about `command` at all.
#[cfg(windows)]
fn engine_runs(command: &str) -> bool {
    !windows_shell_owns(command)
}

/// Whether the in-process engine should be asked about `command` at all.
///
/// Always, on Unix: the engine reads the same command line `sh` does, so a line
/// it declines costs one fall-through and a line it answers costs no process.
#[cfg(not(windows))]
fn engine_runs(_command: &str) -> bool {
    true
}

fn bash_cancel(
    command: &str,
    cwd: Option<&str>,
    timeout_ms: u64,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<String> {
    if let Some(dir) = cwd.filter(|dir| !Path::new(dir).is_dir()) {
        anyhow::bail!("shell: cwd is not a directory: {dir}");
    }
    let requested = if timeout_ms == 0 {
        BASH_DEFAULT_TIMEOUT_MS
    } else {
        timeout_ms
    };
    let clamped = requested > BASH_MAX_TIMEOUT_MS;
    let timeout = Duration::from_millis(requested.min(BASH_MAX_TIMEOUT_MS));

    // A line the crate can reproduce runs in process: microseconds instead of a
    // whole shell being started. The gate and the blocklist have already approved
    // it — that happens above, in the agent — so this only decides how to run it.
    //
    // On Windows only the lines the shell does not own: the engine reads a POSIX
    // command line, and for `cd`, `echo %CD%` and `find "text" file` its answer is
    // the wrong one or a refusal, so those go straight to the shell (see
    // `windows_shell_owns`). Asking anyway is what made a session on Windows lose
    // commands the shell runs.
    if engine_runs(command) {
        let environment = shell_environment();
        let workdir = cwd.map(Path::new).unwrap_or_else(|| Path::new("."));
        match aivora_exec::try_run(&aivora_exec::Request {
            command,
            cwd: workdir,
            env: &environment,
            timeout,
            cancel,
        }) {
            Some(Ok(outcome)) => {
                // The engine does not say which paths it wrote, so nothing cached
                // from before the line is trusted: one clear, and the next read costs
                // a read. Clearing is the cheapest rule that cannot miss a write, and
                // the command's own exit status has nothing to do with it — a failed
                // line may still have touched something.
                aivora_exec::clear_cache();
                let mut bytes = outcome.stdout.into_bytes();
                bytes.extend_from_slice(outcome.stderr.as_bytes());
                let body = shell_body(&bytes, clamped, requested, 0);
                return Ok(format!("{body}\n[exit {}]", outcome.code));
            }
            Some(Err(error)) => anyhow::bail!("shell: {error}"),
            None => {}
        }
    }

    // A Windows line that is one plain program is started directly: no shell
    // process, no script to encode, nothing to decode. `plan_direct` refuses
    // anything it is not certain means the same thing without a shell — a
    // metacharacter, a builtin, a batch shim — and every refusal falls through to
    // the shell below, which runs the line exactly as it always did.
    #[cfg(windows)]
    if let direct::DirectPlan::Exe { program, args } = direct::plan_direct(
        command,
        cwd.map(Path::new).unwrap_or_else(|| Path::new(".")),
    ) {
        let mut cmd = Command::new(program);
        cmd.args(args);
        prepare_child(&mut cmd, cwd);
        // A program that resolved and then would not start — a file removed
        // between the search and the spawn, a binary this host cannot load — is
        // not a refusal the model should read: the shell runs the same line, and
        // that is the path every line took before this one existed.
        if let Ok(child) = cmd.spawn() {
            return wait_child(child, command, clamped, requested, timeout, cancel);
        }
    }

    #[cfg(windows)]
    let mut cmd = {
        // PowerShell, not `cmd /C`. `cmd /C` hands the line to a parser that
        // strips the outer quotes, eats `|`, `&` and `>` inside them, and mangles
        // UTF-8 on the way out, so a command containing a quote, a pipe, a `$_`
        // or a Vietnamese character arrived as something else. The line is not
        // quoted into a larger string here either: it is appended verbatim to a
        // short setup script and the whole script travels as base64 UTF-16LE
        // (`-EncodedCommand`), which PowerShell decodes itself, so there is no
        // second round of quote processing between the model and the process.
        //
        // Which PowerShell is the machine's answer, asked once and remembered
        // (see `powershell_program`): the 7 where it is installed, because `&&`
        // is an operator there and the model writes it, and the 5.1 that ships
        // with Windows everywhere else. The script and the encoding do not
        // depend on the choice, only the program that is started.
        windows_shell_command(powershell_program(), command)
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };
    prepare_child(&mut cmd, cwd);
    let child = cmd.spawn().context("shell: failed to start shell")?;
    wait_child(child, command, clamped, requested, timeout, cancel)
}

/// Everything a spawned command is given: the working directory, the environment
/// with the credential-shaped names taken out, the pipes, and the group it is
/// killed with — a process group on Unix, a suspended start on Windows so the job
/// object can be assigned before the process runs its first instruction.
///
/// Split out of the run itself because there are two ways to start a command now
/// and exactly one way to prepare either of them: the fast path and the shell must
/// not drift apart on what a child may see.
fn prepare_child(cmd: &mut Command, cwd: Option<&str>) {
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    // The model does not need our credentials, and a command it
    // runs must not be able to print or exfiltrate them. Scrub by
    // name shape: API keys, tokens and secrets. No allowlist — a
    // command that genuinely needs e.g. a GitHub token will not
    // see one; that is the documented trade for not leaking ours.
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if name == "API_KEY"
            || name.ends_with("_API_KEY")
            || name.ends_with("_TOKEN")
            || name.ends_with("_SECRET")
        {
            cmd.env_remove(&key);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    // Windows: start suspended, put the process in a job object while it
    // has run no instruction yet, then resume it. Assigning after a plain
    // spawn leaves a window in which the shell could start a grandchild
    // that escapes the job.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        cmd.creation_flags(CREATE_SUSPENDED);
    }
}

/// Wait for a started command and answer the way `shell` answers: its output, its
/// exit status, or the job it became when it outlived its timeout.
///
/// One body for both ways of starting a command, so a line that took the fast
/// path cannot report its result differently from one that took the shell.
fn wait_child(
    mut child: std::process::Child,
    command: &str,
    clamped: bool,
    requested: u64,
    timeout: Duration,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<String> {
    // A job outlives this call, so what confines its group has to outlive it
    // too: on Windows that is the job object, handed to the job in `jobs.rs`
    // below; on Unix the group is the child's own group id and needs nothing.
    #[cfg(windows)]
    let confinement = match jobs::confine(&child) {
        Ok(confinement) => confinement,
        Err(e) => {
            let _ = child.kill();
            return Err(e);
        }
    };
    #[cfg(not(windows))]
    let confinement = jobs::Confinement;
    // Merge stdout+stderr in arrival order via reader threads.
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    if let Some(pipe) = child.stdout.take() {
        spawn_reader(pipe, tx.clone());
    }
    if let Some(pipe) = child.stderr.take() {
        spawn_reader(pipe, tx.clone());
    }
    drop(tx);

    let started = Instant::now();
    let mut output: Vec<u8> = Vec::new();
    let mut dropped_bytes = 0usize;
    let mut status = None;
    // The waits start at a millisecond and stretch towards the twenty the loop
    // used to wait always; see `poll.rs` for why the fixed wait was the larger
    // part of the time a quick external command took to answer.
    let mut poll = poll::Poll::start();
    loop {
        match rx.recv_timeout(poll.interval()) {
            Ok(chunk) => {
                output.extend_from_slice(&chunk);
                // Output means the command is alive and near its end: look again
                // in a millisecond rather than in twenty.
                poll.heard();
                // A command can spew unbounded output for the whole
                // timeout; keep only the recent tail in memory.
                const MAX_BUFFERED: usize = 16_000_000;
                if output.len() > MAX_BUFFERED {
                    let drop = output.len() - MAX_BUFFERED / 2;
                    output.drain(..drop);
                    dropped_bytes += drop;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                if status.is_some() {
                    break;
                }
                // Pipes closed but the process is still running: poll it without
                // busy-spinning, at the same stretching interval.
                std::thread::sleep(poll.interval());
                poll.quiet();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => poll.quiet(),
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(Some(s)) => status = Some(s),
                Ok(None) => {}
                Err(e) => anyhow::bail!("shell: waiting for command failed: {e}"),
            }
        }
        if status.is_some() {
            // Drain whatever is already in flight, but do not hang
            // on a grandchild process holding the pipe open.
            drain_briefly(&rx, &mut output);
            break;
        }
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            jobs::kill_tree(&mut child);
            anyhow::bail!("shell cancelled");
        }
        if started.elapsed() >= timeout {
            // Do not kill it. The command keeps running as a job, its output
            // keeps being collected, and the model is told how to read it.
            let id = jobs::adopt(command, child, confinement, rx, &output, dropped_bytes);
            let body = shell_body(&output, clamped, requested, dropped_bytes);
            return Ok(shell_timed_out(&body, id, timeout.as_millis()));
        }
    }

    let exit = status.and_then(|s| s.code()).unwrap_or(-1);
    let body = shell_body(&output, clamped, requested, dropped_bytes);
    Ok(format!("{body}\n[exit {exit}]"))
}

/// The result of a `shell` call whose timeout ran out: the notice first, because
/// it is the news, then the output the command had written by then.
fn shell_timed_out(body: &str, id: u64, after_ms: u128) -> String {
    format!(
        "[timeout after {after_ms} ms: the command is still running as job {id}; it was not \
         killed]\n\
         Read what it writes with job_output (id {id}); pass sinceByte to read on where this \
         output ends. job_list lists every job; job_stop (id {id}) ends the command and the rest \
         of its process group.\n\n{body}"
    )
}

/// The environment a command may see: everything except the names that carry a
/// credential, by name shape — API keys, tokens, secrets — so a command cannot
/// print or exfiltrate them. The in-process runner reads this one map; a spawned
/// shell gets the same result by having those names removed from the child
/// instead (see `bash_cancel`).
fn shell_environment() -> std::collections::BTreeMap<String, String> {
    std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| {
            let name = name.to_ascii_uppercase();
            !(name == "API_KEY"
                || name.ends_with("_API_KEY")
                || name.ends_with("_TOKEN")
                || name.ends_with("_SECRET"))
        })
        .collect()
}

/// One shell result as the model reads it: the tail of the output within the
/// shared budget, the notice when it was cut, the spill file that keeps the whole
/// of it, and the clamped-timeout note. The exit line is the caller's, because a
/// run that timed out reports it inside its error instead.
fn shell_body(output: &[u8], clamped: bool, requested: u64, dropped_bytes: usize) -> String {
    // The shell's own errors arrive in a container on Windows (see
    // `without_clixml`); it is unwrapped here rather than at the two call sites
    // so both of them — the command that finished and the one that became a job —
    // read the same way.
    let output: &[u8] = &without_clixml(output);
    // An output that is not text is not shown at all: its bytes would arrive as
    // replacement characters that tell the model nothing, and can be thousands of
    // them. The size and the reason are the answer, and the spill file keeps the
    // bytes for whoever wants them.
    let mut body = if text::looks_binary(output) {
        binary_body(output, dropped_bytes)
    } else {
        text_body(&String::from_utf8_lossy(output), output, dropped_bytes)
    };
    if clamped {
        body.push_str(&format!(
            "\n[timeoutMs {} exceeds the {} ms cap and was clamped]",
            requested, BASH_MAX_TIMEOUT_MS
        ));
    }
    body
}

/// The text of a command's output, whole when it fits the shell budget and cut to
/// its head and its tail when it does not.
///
/// The whole of a cut output is written to the state directory, and the line that
/// reports the cut names that file, because a model that cannot see the middle
/// needs a way to ask for it — `read_lines` over that path is that way.
///
/// `text` is the output decoded for reading and `raw` is the same output as the
/// command wrote it. The file gets the bytes, not the decoding: an output that is
/// mostly text with a few undecodable bytes in it would otherwise be saved with
/// replacement characters where those bytes were, and the copy would no longer be
/// the command's output.
fn text_body(text: &str, raw: &[u8], dropped_bytes: usize) -> String {
    // Half of what is left after the room the cut line needs, at each end.
    let half = (SHELL_OUTPUT_BUDGET - SHELL_CUT_NOTICE) / 2;
    let Some(halves) = budget::head_and_tail(text, half, half) else {
        // It fits: the model reads exactly what the command wrote, and no file is
        // written for it.
        return if text.trim().is_empty() {
            "(no output)".to_string()
        } else {
            text.trim_end_matches('\n').to_string()
        };
    };
    let path = state::spill(raw)
        .map(|path| path.to_string_lossy().to_string())
        .unwrap_or_else(|| String::from("(the middle was not saved)"));
    let mut body = String::with_capacity(SHELL_OUTPUT_BUDGET + SHELL_CUT_NOTICE);
    body.push_str(halves.head.trim_end_matches('\n'));
    body.push('\n');
    body.push_str(&format!(
        "[output truncated: showing the first {} and the last {} bytes of {} bytes{}; \
         {} bytes in {} lines cut from the middle; the whole output is saved to {path}]",
        halves.head.len(),
        halves.tail.len(),
        text.len() + dropped_bytes,
        memory_note(dropped_bytes),
        halves.cut_bytes,
        halves.cut_lines,
    ));
    body.push('\n');
    body.push_str(&halves.tail);
    body.trim_end_matches('\n').to_string()
}

/// What the model reads instead of an output that is not text: how big it was and
/// where the bytes went, never the bytes themselves.
fn binary_body(output: &[u8], dropped_bytes: usize) -> String {
    let mut notice = format!(
        "[output is not text: {} bytes{}, and a NUL among the first {} bytes says so; \
         none of its bytes are shown",
        output.len() + dropped_bytes,
        memory_note(dropped_bytes),
        text::BINARY_WINDOW,
    );
    if let Some(path) = state::spill(output) {
        notice.push_str(&format!(
            "; the whole output is saved to {}",
            path.display()
        ));
    }
    notice.push(']');
    notice
}

/// The parenthetical a notice carries when the earliest bytes never reached the
/// buffer. Without it the size in the notice looks like the command's whole output
/// when it is only what one process held.
fn memory_note(dropped_bytes: usize) -> String {
    if dropped_bytes == 0 {
        String::new()
    } else {
        format!(" ({dropped_bytes} earliest bytes were dropped to bound memory)")
    }
}

fn spawn_reader<R: Read + Send + 'static>(mut pipe: R, tx: std::sync::mpsc::Sender<Vec<u8>>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8_192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
}

/// Collect already-queued output for at most ~300 ms.
fn drain_briefly(rx: &std::sync::mpsc::Receiver<Vec<u8>>, output: &mut Vec<u8>) {
    let deadline = Instant::now() + Duration::from_millis(300);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(chunk) => output.extend_from_slice(&chunk),
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod cancel_gate {
    #[test]
    fn bash_stops_on_cancel_and_kills_child() {
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let args = serde_json::json!({"command": "sleep 30", "timeoutMs": 60000});
        let started = std::time::Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(200));
                cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            let result =
                super::execute_in_cancel("bash", &args, std::path::Path::new("."), Some(&cancel));
            assert!(result.is_err());
        });
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }
}

/// The naming contract: the model is offered the new names only, the eight
/// pre-rename spellings still answer to the same tool, and the names that were
/// never released are refused instead of quietly running something else.
#[cfg(test)]
mod naming {
    use super::{
        definitions, execute, execution_mode, unknown_tool_message, validate, ExecutionMode,
        TOOL_NAMES,
    };
    use serde_json::json;

    /// Exactly the fourteen new names, each once, in `TOOL_NAMES` order.
    #[test]
    fn definitions_offer_the_new_names_only() {
        let defs = definitions();
        assert_eq!(defs.len(), TOOL_NAMES.len());
        for (def, name) in defs.iter().zip(TOOL_NAMES.iter()) {
            assert_eq!(def["function"]["name"].as_str(), Some(*name), "{name}");
        }
        let advertised: Vec<&str> = defs
            .iter()
            .filter_map(|d| d["function"]["name"].as_str())
            .collect();
        // An alias is never advertised, and neither is a name this build has
        // no tool for.
        for name in [
            "read", "write", "edit", "bash", "grep", "glob", "ls", "todo", "sed", "slice", "head",
            "tail", "nl", "wc", "outline",
        ] {
            assert!(!advertised.contains(&name), "{name} must not be sent");
        }
    }

    /// An old spelling validates, runs and is batched exactly like its name.
    #[test]
    fn an_alias_behaves_like_the_name_it_stands_for() {
        let same_err = |a: (&str, serde_json::Value), b: (&str, serde_json::Value)| {
            assert_eq!(
                validate(a.0, &a.1).unwrap_err(),
                validate(b.0, &b.1).unwrap_err()
            );
        };
        same_err(
            ("read", json!({"path": 7})),
            ("read_file", json!({"path": 7})),
        );
        same_err(("grep", json!({})), ("search_text", json!({})));
        same_err(
            ("todo", json!({"todos": "later"})),
            ("update_todos", json!({"todos": "later"})),
        );
        assert_eq!(
            execution_mode("read"),
            execution_mode("read_file"),
            "read_file reads"
        );
        assert_eq!(execution_mode("read_file"), Some(ExecutionMode::Parallel));
        assert_eq!(execution_mode("bash"), execution_mode("shell"));
        assert_eq!(execution_mode("shell"), Some(ExecutionMode::Sequential));
        // Reading a job changes nothing, so two readers can run side by side;
        // stopping one ends a process and runs alone.
        assert_eq!(execution_mode("job_output"), Some(ExecutionMode::Parallel));
        assert_eq!(execution_mode("job_list"), Some(ExecutionMode::Parallel));
        assert_eq!(execution_mode("job_stop"), Some(ExecutionMode::Sequential));

        // And the old call actually runs the tool.
        let path = std::env::temp_dir().join(format!("aivora-alias-{}.txt", std::process::id()));
        std::fs::write(&path, "alias body\n").unwrap();
        let path = path.to_string_lossy().to_string();
        let by_new = execute("read_file", &json!({"path": path})).unwrap();
        let by_old = execute("read", &json!({"path": path})).unwrap();
        assert_eq!(by_old, by_new);
        assert!(by_old.contains("alias body"));
        let _ = std::fs::remove_file(&path);
    }

    /// A name this build never shipped is refused, with its own spelling in the
    /// message, and it is not given a read-only execution mode by accident.
    #[test]
    fn names_that_were_never_shipped_are_unknown() {
        for name in [
            "slice",
            "head",
            "tail",
            "nl",
            "wc",
            "outline",
            "sed",
            "mystery_tool",
        ] {
            let err = validate(name, &json!({"path": "a.txt"})).unwrap_err();
            assert_eq!(err, unknown_tool_message(name));
            assert!(execute(name, &json!({"path": "a.txt"})).is_err(), "{name}");
            assert_eq!(
                execution_mode(name),
                Some(ExecutionMode::Sequential),
                "{name} is unknown, so it runs alone"
            );
        }
    }
}

/// The two tool sets: the full surface is exactly today's, the reduced one is a
/// subset of it, and the difference between them is only how many tools are
/// offered.
#[cfg(test)]
mod sets {
    use super::{
        definitions, unknown_tool_message, validate, ToolSet, CORE_TOOL_NAMES, TOOL_NAMES,
    };

    /// The default set is the full one, and the full one is unchanged: a run
    /// that says nothing about sets advertises exactly what it always did.
    #[test]
    fn the_default_set_is_todays_whole_surface() {
        assert_eq!(ToolSet::default(), ToolSet::Full);
        assert_eq!(ToolSet::Full.as_str(), "full");
        assert_eq!(ToolSet::Full.names(), &TOOL_NAMES);
        assert_eq!(
            ToolSet::Full.definitions().len(),
            definitions().len(),
            "the full set is not a filtered surface"
        );
        for name in TOOL_NAMES {
            assert!(ToolSet::Full.contains(name), "{name}");
        }
    }

    /// The reduced set is twelve named tools, every one of them a name the full
    /// set advertises, and it advertises nothing else — the definitions sent are
    /// the same schemas, filtered.
    #[test]
    fn the_reduced_set_is_a_subset_of_the_same_surface() {
        assert_eq!(ToolSet::Core.as_str(), "core");
        assert_eq!(ToolSet::Core.names().len(), 12);
        for name in CORE_TOOL_NAMES {
            assert!(TOOL_NAMES.contains(&name), "{name} must be a real tool");
            assert!(ToolSet::Core.contains(name), "{name}");
        }
        // The reduced set is a subsequence of the full one, so a run that
        // switched sets did not reorder the tools it kept.
        let mut full_order = TOOL_NAMES.iter();
        for name in CORE_TOOL_NAMES {
            assert!(
                full_order.any(|offered| *offered == name),
                "{name} is out of the full set's order"
            );
        }
        // The twelve the reduced set is meant to hold, under the names this
        // build actually advertises: `grep_files` is `search_text` here.
        for name in [
            "read_file",
            "read_lines",
            "edit_file",
            "write_file",
            "shell",
            "search_text",
            "find_files",
            "list_dir",
            "update_todos",
            "job_output",
            "job_list",
            "job_stop",
        ] {
            assert!(ToolSet::Core.contains(name), "{name} is core");
        }
        for name in ["read_start", "hash_file", "query_json", "dir_size", "sed"] {
            assert!(!ToolSet::Core.contains(name), "{name} is not core");
        }

        let defs = ToolSet::Core.definitions();
        assert_eq!(defs.len(), CORE_TOOL_NAMES.len());
        let advertised: Vec<&str> = defs
            .iter()
            .filter_map(|definition| definition["function"]["name"].as_str())
            .collect();
        assert_eq!(advertised, CORE_TOOL_NAMES.to_vec());

        // Byte-identical schemas: a core run offers the same `read_file` a full
        // run does, so the two differ only in how many tools there are — except
        // for the two whose wording names other tools. A description that says
        // "use read_numbered first" is advice a core run cannot take, because
        // that tool was never advertised to it, so those two are worded per set
        // and their parameters are the part that stays identical.
        const WORDED_PER_SET: [&str; 2] = ["read_file", "shell"];
        let full = definitions();
        for (index, name) in CORE_TOOL_NAMES.iter().enumerate() {
            let sibling = full
                .iter()
                .find(|definition| definition["function"]["name"].as_str() == Some(name))
                .unwrap_or_else(|| panic!("{name} is in the full surface"));
            if WORDED_PER_SET.contains(name) {
                assert_eq!(
                    defs[index]["function"]["parameters"], sibling["function"]["parameters"],
                    "{name} keeps the same arguments in both sets"
                );
                continue;
            }
            assert_eq!(
                defs[index], *sibling,
                "{name}'s schema must not differ between the sets"
            );
        }
    }

    /// The plan is part of the smallest set: the system prompt asks every run to
    /// keep a checklist, so a set that never offered `update_todos` would be
    /// asking for a call the model cannot make — and the surface would have
    /// nothing to draw above the composer.
    #[test]
    fn the_plan_is_offered_by_the_reduced_set() {
        assert!(CORE_TOOL_NAMES.contains(&"update_todos"));
        assert!(ToolSet::Core.contains("update_todos"));
        // Its old spelling, because a saved history may still carry it.
        assert!(ToolSet::Core.contains("todo"));
        // And it is sent as the same schema a full run gets: the set filters the
        // list of tools, it does not reword one of them.
        let def = ToolSet::Core
            .definitions()
            .into_iter()
            .find(|definition| definition["function"]["name"] == serde_json::json!("update_todos"))
            .expect("a core run advertises the plan");
        let full = definitions()
            .into_iter()
            .find(|definition| definition["function"]["name"] == serde_json::json!("update_todos"))
            .expect("a full run advertises it too");
        assert_eq!(def, full);
        // The argument that carries the steps, because a plan with no list is a
        // plan the surface cannot draw.
        assert_eq!(
            def["function"]["parameters"]["required"],
            serde_json::json!(["todos"])
        );
    }

    /// A set is read from a flag or config value, case-insensitively, and an
    /// unknown word is refused rather than defaulted: advertising the full
    /// surface to a run that asked for `core` would make the comparison
    /// meaningless.
    #[test]
    fn a_set_is_named_by_a_word_and_nothing_else() {
        assert_eq!(ToolSet::parse("full"), Some(ToolSet::Full));
        assert_eq!(ToolSet::parse(" Core \n"), Some(ToolSet::Core));
        assert_eq!(ToolSet::parse("CORE"), Some(ToolSet::Core));
        for word in ["", "small", "minimal", "none", "core,full"] {
            assert_eq!(ToolSet::parse(word), None, "{word:?} is not a set");
        }
    }

    /// A tool outside the set is refused with the same wording an unknown name
    /// gets, because the model's next move is the same in both cases.
    #[test]
    fn a_name_outside_the_set_is_refused_as_unknown() {
        // The tool exists in this build: it validates, and the full set offers
        // it.
        let hash = serde_json::json!({"path": "a.txt", "algorithm": "sha256"});
        assert!(validate("hash_file", &hash).is_ok());
        assert!(ToolSet::Full.contains("hash_file"));
        // But it is not a tool a core run has.
        assert!(!ToolSet::Core.contains("hash_file"));
        assert_eq!(unknown_tool_message("hash_file"), "unknown tool: hash_file");
        // The same wording a name this build never had gets: one refusal, not
        // two, so the model cannot learn to guess at the difference.
        assert_eq!(
            unknown_tool_message("hash_file"),
            validate("sed", &serde_json::json!({}))
                .unwrap_err()
                .replace("sed", "hash_file")
        );
    }

    /// A saved history may call a tool by its old spelling. The set decides
    /// about the tool, so an alias of an offered tool is offered, and an alias
    /// of one that is not is not.
    #[test]
    fn an_alias_is_judged_by_the_tool_it_names() {
        for (alias, name, core) in [
            ("read", "read_file", true),
            ("grep", "search_text", true),
            ("glob", "find_files", true),
            ("ls", "list_dir", true),
            ("bash", "shell", true),
            // The plan is in the reduced set, so the spelling a saved history may
            // carry for it is offered there too.
            ("todo", "update_todos", true),
        ] {
            assert_eq!(
                ToolSet::Full.contains(alias),
                ToolSet::Full.contains(name),
                "{alias}"
            );
            assert_eq!(ToolSet::Core.contains(alias), core, "{alias}");
        }
        assert!(!ToolSet::Core.contains("mystery_tool"));
    }
}

/// The Windows shell line: the command is not quoted into a larger string, and
/// the script that carries it is base64 of UTF-16LE, so nothing between the model
/// and the process parses it a second time.
#[cfg(all(test, windows))]
mod shell_line {
    use super::{
        bash_cancel, choose_powershell, encoded_command, engine_runs, powershell_program,
        powershell_programs_on, powershell_script, strip_clixml, windows_shell_command,
        windows_shell_owns, WindowsPowerShell,
    };

    /// The line the tests carry: a space, a double quote, a pipe, `$_` and
    /// Vietnamese — every part of the old quoting that used to be lost.
    const TRICKY: &str = "dấu cách \"và\" | $_ và 100% tiếng Việt";

    /// What PowerShell decodes `value` to, so the encoding can be asserted from
    /// the other side instead of compared against a constant nobody reads.
    fn decode(value: &str) -> String {
        let symbols: Vec<u8> = value
            .bytes()
            .filter(|byte| *byte != b'=')
            .map(|byte| match byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                _ => 63,
            })
            .collect();
        let mut bytes = Vec::with_capacity(symbols.len() * 6 / 8);
        for group in symbols.chunks(4) {
            let mut triple = 0u32;
            for (index, value) in group.iter().enumerate() {
                triple |= (*value as u32) << (18 - 6 * index);
            }
            for shift in [16, 8, 0] {
                bytes.push((triple >> shift) as u8);
            }
        }
        bytes.truncate(symbols.len() * 6 / 8);
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    }

    /// The script the shell is handed holds the command as it was written,
    /// character for character, and the status lines come after it.
    #[test]
    fn the_line_is_carried_into_the_script_unchanged() {
        // Given a line full of the characters quoting used to destroy.
        // When it becomes the script for one shell call.
        let script = powershell_script(TRICKY);

        // Then the command is in it verbatim, and the encodings are set before it.
        assert!(script.contains(&format!("\n{TRICKY}\n")), "{script}");
        assert!(
            script.starts_with("[Console]::OutputEncoding = "),
            "{script}"
        );
        assert!(
            script.contains("$OutputEncoding = [System.Text.UTF8Encoding]::new($false)"),
            "{script}"
        );
        // And the base64 is that script, as UTF-16LE: what PowerShell decodes.
        assert_eq!(decode(&encoded_command(&script)), script);
    }

    /// The base64 is of UTF-16LE, two bytes a character, so a Vietnamese letter
    /// survives the trip into `-EncodedCommand`.
    #[test]
    fn the_encoding_is_utf16le_base64() {
        assert_eq!(decode(&encoded_command("a\u{1ebf}")), "a\u{1ebf}");
        assert_eq!(encoded_command("ab"), "YQBiAA==");
    }

    /// The three lines the bug was reported with belong to the shell; the ones
    /// the engine answers correctly keep the fast path.
    #[test]
    fn the_shell_owns_the_lines_that_mean_something_else() {
        for line in ["find \"needle\" note.txt", "cd ..", "echo %CD%"] {
            assert!(windows_shell_owns(line), "{line} belongs to the shell");
            assert!(!engine_runs(line), "{line} must not run in process");
        }
        for line in ["echo hi | tr a-z A-Z", "seq 1 5", "git --version"] {
            assert!(!windows_shell_owns(line), "{line} keeps the fast path");
            assert!(engine_runs(line), "{line} stays in process");
        }
    }

    /// A shell-owned word anywhere in a chained line is the shell's, not only in
    /// the first segment.
    ///
    /// `echo hi; cd ..` starts with a word the engine answers and ends with one
    /// it does not. Reading the first word alone sent the whole line to a runner
    /// that has no directory of its own: the answer was `hi`, the `cd` was
    /// silently a no-op, and the model believed the session had moved. Every
    /// separator a shell splits on is checked, so the second half is seen.
    #[test]
    fn a_chained_line_is_judged_segment_by_segment() {
        // A newline ends a segment whichever way the line was written. The two
        // characters are spelled out numerically so the carriage return and the
        // line feed cannot collapse into one case in this source file.
        let crlf = format!("echo hi{}{}cd ..", char::from(13), char::from(10));
        let lf = format!("echo hi{}cd ..", char::from(10));
        for line in [
            "echo hi; cd ..",
            "echo hi && cd ..",
            "echo hi || dir",
            "seq 1 5 | findstr 3",
            crlf.as_str(),
            lf.as_str(),
        ] {
            assert!(windows_shell_owns(line), "{line} holds a shell word");
            assert!(!engine_runs(line), "{line} must not run in process");
        }
        // A line whose every segment the engine answers keeps the fast path: the
        // check is per segment, not "any separator at all".
        for line in [
            "seq 1 5; echo done",
            "echo a && echo b",
            "seq 1 5 | tr 1-5 6-0",
        ] {
            assert!(!windows_shell_owns(line), "{line} is the engine's");
        }
    }

    /// And one of them really reaches the shell: `cd` comes back with a status
    /// rather than an engine refusal.
    #[test]
    fn a_shell_owned_line_reaches_the_shell() {
        let out = bash_cancel("cd .", None, 30_000, None).expect("cd runs");
        assert!(out.contains("[exit 0]"), "{out}");
    }

    /// The XML container a PowerShell-level error arrives in is opened, not
    /// shown: the model reads the sentence, not the format.
    #[test]
    fn the_container_around_an_error_is_opened() {
        let raw = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\" \
                   xmlns=\"http://schemas.microsoft.com/powershell/2004/04\">\
                   <S S=\"Error\">aivora-nope : The term is not recognized.\
                   _x000D__x000A_</S><S S=\"Error\">At line:1 char:1</S></Objs>\r\n";
        let text = String::from_utf8_lossy(&strip_clixml(raw.as_bytes())).to_string();
        assert!(text.contains("The term is not recognized."), "{text}");
        assert!(text.contains("At line:1 char:1"), "{text}");
        assert!(!text.contains("CLIXML"), "{text}");
        assert!(!text.contains("<S S="), "{text}");
        assert!(
            text.contains("recognized.\nAt line:1 char:1"),
            "one record per line: {text}"
        );
    }

    /// Text that carries no container is returned as it came: the unwrapper can
    /// never damage an ordinary result.
    #[test]
    fn plain_output_is_left_alone() {
        let raw = b"error: unexpected argument '--nonsense' found\n";
        assert_eq!(&*strip_clixml(raw), &raw[..]);
    }

    // -----------------------------------------------------------------
    // Which PowerShell one call starts
    // -----------------------------------------------------------------

    /// A machine with both runs the 7, in whatever order its directories are
    /// listed: `&&` is why, and only the 7 reads it.
    #[test]
    fn the_powershell_7_wins_over_the_5_1_that_ships_with_windows() {
        assert_eq!(
            choose_powershell(&["powershell", "pwsh"]),
            WindowsPowerShell::Seven
        );
        assert_eq!(
            choose_powershell(&["powershell.exe", "pwsh.exe"]),
            WindowsPowerShell::Five,
            "a name the search does not know is not pwsh"
        );
        assert_eq!(choose_powershell(&["pwsh"]), WindowsPowerShell::Seven);
    }

    /// A machine without it runs the 5.1 rather than nothing.
    #[test]
    fn without_pwsh_the_5_1_that_ships_with_windows_is_used() {
        assert_eq!(choose_powershell(&[]), WindowsPowerShell::Five);
        assert_eq!(choose_powershell(&["powershell"]), WindowsPowerShell::Five);
    }

    /// The search finds the name a listing shows with `.exe` on it, and does not
    /// mistake a directory that shares the name for the program.
    #[test]
    fn a_program_is_found_under_its_name_and_with_the_extension_a_search_adds() {
        let dir = std::env::temp_dir().join(format!("aivora-pwsh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("pwsh")).expect("a directory named like the program");
        let path = dir.clone().into_os_string();
        assert!(
            powershell_programs_on(Some(path.as_os_str())).is_empty(),
            "a directory called pwsh is not a program"
        );
        std::fs::write(dir.join("pwsh.exe"), b"").expect("write the program");
        assert_eq!(
            powershell_programs_on(Some(path.as_os_str())),
            vec!["pwsh"],
            "the extension a Windows search adds is the same program"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Both are started with the same three switches, and the script still
    /// arrives as the one encoded argument it always was: choosing the program
    /// changed the program and nothing else.
    #[test]
    fn every_powershell_call_passes_the_same_switches_and_script() {
        for (shell, program) in [
            (WindowsPowerShell::Seven, "pwsh"),
            (WindowsPowerShell::Five, "powershell"),
        ] {
            let command = windows_shell_command(shell, "echo hi");
            assert_eq!(command.get_program().to_string_lossy(), program);
            let args: Vec<String> = command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            assert_eq!(args.len(), 4, "{program}");
            assert_eq!(
                args[..3],
                ["-NoProfile", "-NonInteractive", "-EncodedCommand"],
                "{program}"
            );
            assert_eq!(
                args[3],
                encoded_command(&powershell_script("echo hi")),
                "the same script, encoded the same way: {program}"
            );
        }
    }

    /// The shell the model is told about is the shell that gets started, and the
    /// `&&` rule said about it is the one it reads: one decision, read twice.
    #[test]
    fn the_shell_named_to_the_model_is_the_one_that_is_started() {
        let chosen = powershell_program();
        let expected = match chosen {
            WindowsPowerShell::Seven => crate::ShellKind::PowerShell7,
            WindowsPowerShell::Five => crate::ShellKind::WindowsPowerShell51,
        };
        assert_eq!(crate::shell_kind(), expected);
        let program = match expected {
            crate::ShellKind::PowerShell7 => "pwsh",
            crate::ShellKind::WindowsPowerShell51 => "powershell",
            crate::ShellKind::PosixSh => unreachable!("a Windows build never starts sh"),
        };
        assert_eq!(
            windows_shell_command(chosen, "")
                .get_program()
                .to_string_lossy(),
            program
        );
        assert_eq!(
            crate::shell_kind().chains_with_and_or(),
            expected == crate::ShellKind::PowerShell7,
            "only the 7 reads &&, and that is what the prompt is told"
        );
        assert!(crate::shell_kind().name().contains("PowerShell"));
    }
}

#[cfg(test)]
mod guidance {
    use super::{definitions_for, validate, ToolSet};
    use serde_json::json;

    /// The description of `name` in `set`.
    fn description(set: ToolSet, name: &str) -> String {
        definitions_for(set)
            .into_iter()
            .find(|definition| definition["function"]["name"] == name)
            .unwrap_or_else(|| panic!("{name} is advertised"))["function"]["description"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    /// The three reading tools say the two things that decide whether a model
    /// reaches for them: the path may be written either way, and using them costs
    /// the user nothing. A tool that is only described as working is a tool a
    /// model will replace with a shell line at the first sign of a relative path.
    #[test]
    fn the_reading_tools_say_where_a_path_may_point_and_that_they_are_free() {
        for name in ["list_dir", "find_files", "search_text"] {
            let text = description(ToolSet::Core, name);
            assert!(
                text.contains("relative to the working directory or absolute"),
                "{name} says which paths it takes: {text}"
            );
            assert!(
                text.contains("no approval in the ask permission mode"),
                "{name} says it runs without a prompt: {text}"
            );
        }
    }

    /// The shell is the tool that does wait, and it says so — otherwise the one
    /// description that costs a decision looks exactly like the ones that cost
    /// nothing. It points at `cwd` instead of a `cd` and names the commands whose
    /// job the reading tools already do.
    #[test]
    fn the_shell_says_it_waits_and_names_the_work_it_should_not_do() {
        for set in [ToolSet::Core, ToolSet::Full] {
            let text = description(set, "shell");
            assert!(
                text.contains("every shell call waits for the user to approve it"),
                "the shell says it waits: {text}"
            );
            assert!(
                text.contains("cwd argument instead of writing `cd"),
                "the working directory is an argument, not a `cd` line: {text}"
            );
            for command in [
                "Get-ChildItem",
                "dir",
                "ls",
                "Get-Content",
                "cat",
                "Select-String",
            ] {
                assert!(
                    text.contains(command),
                    "the shell names {command} among the work it should not be asked for: {text}"
                );
            }
            for tool in [
                "list_dir",
                "find_files",
                "search_text",
                "read_file",
                "read_lines",
            ] {
                assert!(
                    text.contains(tool),
                    "and names {tool} as where that work belongs: {text}"
                );
            }
        }
    }

    /// The new arguments are advertised with the values they accept, because a
    /// model writes what the schema shows and nothing else.
    #[test]
    fn the_new_arguments_are_in_the_schema() {
        let dir = description(ToolSet::Core, "list_dir");
        assert!(dir.contains("dirsOnly"), "{dir}");
        assert!(dir.contains("depth"), "{dir}");
        assert!(dir.contains("summary"), "{dir}");
        let find = description(ToolSet::Core, "find_files");
        assert!(find.contains("entryType"), "{find}");
        assert!(find.contains("maxDepth"), "{find}");

        let definitions = definitions_for(ToolSet::Core);
        let list_dir = definitions
            .iter()
            .find(|definition| definition["function"]["name"] == "list_dir")
            .expect("list_dir is core");
        let properties = &list_dir["function"]["parameters"]["properties"];
        for name in ["path", "dirsOnly", "depth", "summary"] {
            assert!(properties[name].is_object(), "{name} is an argument");
        }
        // Nothing became required: an older call with a path and nothing else
        // still validates.
        assert_eq!(list_dir["function"]["parameters"]["required"], json!([]));
    }

    /// The arguments are checked before the tool runs, and refused with the range
    /// or the words they accept: a depth the crate does not walk is a number to
    /// correct, not a silently shorter answer.
    #[test]
    fn the_new_arguments_are_validated() {
        assert!(validate("list_dir", &json!({})).is_ok());
        assert!(validate(
            "list_dir",
            &json!({"path": ".", "dirsOnly": true, "depth": 3, "summary": true})
        )
        .is_ok());
        let too_deep = validate("list_dir", &json!({"depth": 6})).unwrap_err();
        assert!(too_deep.contains("between 1 and"), "{too_deep}");
        let zero = validate("list_dir", &json!({"depth": 0})).unwrap_err();
        assert!(zero.contains("between 1 and"), "{zero}");
        let not_a_bool = validate("list_dir", &json!({"dirsOnly": "yes"})).unwrap_err();
        assert!(not_a_bool.contains("boolean"), "{not_a_bool}");

        assert!(validate("find_files", &json!({"pattern": "*"})).is_ok());
        assert!(validate(
            "find_files",
            &json!({"pattern": "*", "entryType": "dir", "maxDepth": 2})
        )
        .is_ok());
        let word = validate(
            "find_files",
            &json!({"pattern": "*", "entryType": "folders"}),
        )
        .unwrap_err();
        assert!(word.contains("any, file, dir"), "{word}");
        let depth = validate("find_files", &json!({"pattern": "*", "maxDepth": -1})).unwrap_err();
        assert!(depth.contains("non-negative integer"), "{depth}");
    }

    /// The arguments reach the tool: a call that names them is a call that gets
    /// the narrower answer, which is the only proof that the schema is wired to
    /// the body.
    #[test]
    fn the_new_arguments_reach_the_tool() {
        let root = std::env::temp_dir().join(format!("aivora-guidance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/inner.txt"), "").unwrap();
        std::fs::write(root.join("top.txt"), "").unwrap();
        let path = root.to_string_lossy().to_string();

        let plain =
            super::execute_in("list_dir", &json!({"path": path}), &root).expect("the listing runs");
        assert!(plain.contains("sub/"), "{plain}");
        assert!(plain.contains("top.txt"), "{plain}");

        let dirs = super::execute_in(
            "list_dir",
            &json!({"path": path, "dirsOnly": true, "summary": true}),
            &root,
        )
        .expect("the listing runs");
        assert!(dirs.contains("sub/ [1 file, 0 directories]"), "{dirs}");
        assert!(!dirs.contains("top.txt"), "{dirs}");

        let deep = super::execute_in("list_dir", &json!({"path": path, "depth": 2}), &root)
            .expect("the listing runs");
        assert!(deep.contains("inner.txt"), "{deep}");

        let files = super::execute_in(
            "find_files",
            &json!({"pattern": "*.txt", "path": path, "entryType": "file"}),
            &root,
        )
        .expect("the search runs");
        assert!(files.contains("top.txt"), "{files}");
        assert!(files.contains("inner.txt"), "{files}");
        // A directory is the entry that ends with the slash: the parent's own
        // name appears inside every path below it, so the trailing slash is what
        // tells the two apart.
        assert!(
            !files.lines().any(|line| line.ends_with('/')),
            "a file-only answer holds no directory: {files}"
        );

        let shallow = super::execute_in(
            "find_files",
            &json!({"pattern": "*.txt", "path": path, "maxDepth": 1}),
            &root,
        )
        .expect("the search runs");
        assert!(shallow.contains("top.txt"), "{shallow}");
        assert!(!shallow.contains("inner.txt"), "{shallow}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
