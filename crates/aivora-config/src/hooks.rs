//! Hooks: user-defined checks around tool calls, loaded from JSON
//! files in `<agent dir>/hooks/` and `<cwd>/.aivora/hooks/`
//! (global first, project last; one object per file, or an array).
//!
//! ```json
//! {
//!   "name": "no-prod-writes",
//!   "on": "tool_call",
//!   "match": { "tool": "write*" },
//!   "action": { "command": ["python", "check.py"], "timeoutMs": 5000 }
//! }
//! ```
//!
//! An action is either a command or a fixed decision:
//! `{ "decision": "allow" | "block", "reason": "..." }`.
//!
//! Command hooks receive the event as JSON on stdin and
//! `AIVORA_HOOK_EVENT` / `AIVORA_SESSION_ID` / `AIVORA_PROJECT_DIR`
//! in the environment. Exit 0 may print a JSON verdict on stdout
//! (`{"decision": "allow"|"block", "reason": "...",
//! "appendContext": "..."}`); exit 2 blocks with the stderr text as
//! the reason. Any other failure (spawn error, timeout, bad JSON,
//! unexpected exit code) blocks a `tool_call` hook and is ignored
//! for `tool_result` — a broken guard must not wave a call through,
//! but it also must not break reporting after the fact.

use crate::hook_dirs;
use serde::Deserialize;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const DEFAULT_HOOK_TIMEOUT_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEventKind {
    ToolCall,
    ToolResult,
}

impl HookEventKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            HookEventKind::ToolCall => "tool_call",
            HookEventKind::ToolResult => "tool_result",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookDecision {
    Allow,
    #[serde(alias = "deny")]
    Block,
}

#[derive(Debug, Clone)]
pub enum HookAction {
    Command {
        argv: Vec<String>,
        timeout_ms: u64,
    },
    Decision {
        decision: HookDecision,
        reason: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct Hook {
    pub name: String,
    pub on: HookEventKind,
    /// Glob matched against the tool name; `None` matches every tool.
    pub tool_glob: Option<String>,
    pub action: HookAction,
    pub source: PathBuf,
}

impl Hook {
    fn matches(&self, kind: HookEventKind, tool: &str) -> bool {
        if self.on != kind {
            return false;
        }
        match &self.tool_glob {
            None => true,
            Some(pattern) => glob_match(pattern, tool),
        }
    }
}

#[derive(Debug, Default)]
pub struct HookLoad {
    pub hooks: Vec<Hook>,
    /// Files that failed to parse; surfaced to the user, never fatal.
    pub warnings: Vec<String>,
}

#[derive(Deserialize)]
struct RawHook {
    #[serde(default)]
    name: Option<String>,
    on: HookEventKind,
    #[serde(default, rename = "match")]
    match_: Option<RawMatch>,
    action: RawAction,
}

#[derive(Deserialize)]
struct RawMatch {
    #[serde(default)]
    tool: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawAction {
    Command {
        command: Vec<String>,
        #[serde(default, rename = "timeoutMs")]
        timeout_ms: Option<u64>,
    },
    Decision {
        decision: HookDecision,
        #[serde(default)]
        reason: Option<String>,
    },
}

/// Load every `*.json` hook file for project dir `cwd`.
pub fn load_hooks(cwd: &Path) -> HookLoad {
    let mut load = HookLoad::default();
    for dir in hook_dirs(cwd) {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
            .collect();
        files.sort();
        for file in files {
            match load_hook_file(&file) {
                Ok(hooks) => load.hooks.extend(hooks),
                Err(e) => {
                    load.warnings
                        .push(format!("hook file {} ignored: {}", file.display(), e))
                }
            }
        }
    }
    load
}

fn load_hook_file(path: &Path) -> Result<Vec<Hook>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    // One object, or an array of them.
    let raw: Vec<RawHook> = match serde_json::from_str::<Vec<RawHook>>(&text) {
        Ok(list) => list,
        Err(_) => vec![serde_json::from_str::<RawHook>(&text).map_err(|e| e.to_string())?],
    };
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "hook".to_string());
    let mut hooks = Vec::new();
    for (i, raw) in raw.into_iter().enumerate() {
        let action = match raw.action {
            RawAction::Command {
                command,
                timeout_ms,
            } => {
                if command.is_empty() {
                    return Err(format!("hook {i} has an empty command"));
                }
                HookAction::Command {
                    argv: command,
                    timeout_ms: timeout_ms
                        .filter(|t| *t > 0)
                        .unwrap_or(DEFAULT_HOOK_TIMEOUT_MS),
                }
            }
            RawAction::Decision { decision, reason } => HookAction::Decision { decision, reason },
        };
        hooks.push(Hook {
            name: raw.name.unwrap_or_else(|| {
                if i == 0 {
                    stem.clone()
                } else {
                    format!("{stem}#{i}")
                }
            }),
            on: raw.on,
            tool_glob: raw.match_.and_then(|m| m.tool),
            action,
            source: path.to_path_buf(),
        });
    }
    Ok(hooks)
}

/// Combined verdict of every matching hook. `blocked` carries the
/// first blocking reason; later hooks still run only until a block.
#[derive(Debug, Default)]
pub struct HookOutcome {
    pub blocked: Option<String>,
    pub append_context: Vec<String>,
    pub warnings: Vec<String>,
}

impl HookOutcome {
    pub fn is_blocked(&self) -> bool {
        self.blocked.is_some()
    }
}

/// Run all hooks matching `kind` for the tool named in `event`
/// (`event["tool"]`, falling back to `event["name"]`). The event JSON
/// is handed to command hooks on stdin unchanged.
pub fn run_hooks(
    hooks: &[Hook],
    kind: HookEventKind,
    event: &serde_json::Value,
    session_id: &str,
    project_dir: &Path,
) -> HookOutcome {
    run_hooks_cancellable(hooks, kind, event, session_id, project_dir, None)
}

/// [`run_hooks`] that also stops when `cancel` is set. A command hook
/// spawns a process, so a cancelled turn must not sit out its timeout.
pub fn run_hooks_cancellable(
    hooks: &[Hook],
    kind: HookEventKind,
    event: &serde_json::Value,
    session_id: &str,
    project_dir: &Path,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> HookOutcome {
    let tool = event
        .get("tool")
        .or_else(|| event.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let mut outcome = HookOutcome::default();
    for hook in hooks.iter().filter(|h| h.matches(kind, tool)) {
        match run_one(hook, kind, event, session_id, project_dir, cancel) {
            Verdict::Pass { append } => outcome.append_context.extend(append),
            Verdict::Block { reason, append } => {
                outcome.append_context.extend(append);
                outcome.blocked = Some(reason);
                break;
            }
            Verdict::Error { message } => {
                if kind == HookEventKind::ToolCall {
                    outcome.blocked = Some(format!(
                        "hook {:?} failed ({}); blocking the call",
                        hook.name, message
                    ));
                    break;
                }
                outcome
                    .warnings
                    .push(format!("hook {:?} failed: {}", hook.name, message));
            }
        }
    }
    outcome
}

enum Verdict {
    Pass { append: Vec<String> },
    Block { reason: String, append: Vec<String> },
    Error { message: String },
}

fn run_one(
    hook: &Hook,
    kind: HookEventKind,
    event: &serde_json::Value,
    session_id: &str,
    project_dir: &Path,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Verdict {
    match &hook.action {
        HookAction::Decision { decision, reason } => match decision {
            HookDecision::Allow => Verdict::Pass { append: Vec::new() },
            HookDecision::Block => Verdict::Block {
                reason: reason
                    .clone()
                    .unwrap_or_else(|| format!("blocked by hook {:?}", hook.name)),
                append: Vec::new(),
            },
        },
        HookAction::Command { argv, timeout_ms } => run_command(
            hook,
            argv,
            *timeout_ms,
            kind,
            event,
            session_id,
            project_dir,
            cancel,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_command(
    hook: &Hook,
    argv: &[String],
    timeout_ms: u64,
    kind: HookEventKind,
    event: &serde_json::Value,
    session_id: &str,
    project_dir: &Path,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Verdict {
    // Hooks built programmatically (not via load_hooks, which
    // rejects this) can carry an empty argv; fail as a hook error
    // instead of panicking on argv[0].
    let Some(program) = argv.first().filter(|a| !a.is_empty()) else {
        return Verdict::Error {
            message: "hook command is empty".to_string(),
        };
    };
    let mut command = Command::new(program);
    command
        .args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("AIVORA_HOOK_EVENT", kind.as_str())
        .env("AIVORA_SESSION_ID", session_id)
        .env("AIVORA_PROJECT_DIR", project_dir);
    // Its own process group / job object: a hook that starts helpers has
    // to be cleaned up as a tree, not by killing one pid.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Verdict::Error {
                message: format!("could not start {program:?}: {e}"),
            }
        }
    };
    #[cfg(windows)]
    let _job = assign_job(&child);

    if let Some(mut stdin) = child.stdin.take() {
        // The event is small; a hook that exits without reading just
        // gives us a broken pipe, which is not an error by itself.
        let _ = stdin.write_all(event.to_string().as_bytes());
        let _ = stdin.write_all(b"\n");
    }
    // Drain both pipes on threads so a chatty hook cannot deadlock us,
    // keeping only a bounded prefix of each.
    let stdout_thread = child
        .stdout
        .take()
        .map(|pipe| std::thread::spawn(move || read_capped(pipe)));
    let stderr_thread = child
        .stderr
        .take()
        .map(|pipe| std::thread::spawn(move || read_capped(pipe)));

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
                    kill_tree(&mut child);
                    let _ = child.wait();
                    return Verdict::Error {
                        message: "cancelled".to_string(),
                    };
                }
                if Instant::now() >= deadline {
                    kill_tree(&mut child);
                    let _ = child.wait();
                    return Verdict::Error {
                        message: format!("timed out after {timeout_ms} ms"),
                    };
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                return Verdict::Error {
                    message: format!("waiting on hook failed: {e}"),
                }
            }
        }
    };
    let stdout = stdout_thread
        .and_then(|t| t.join().ok())
        .unwrap_or_default();
    let stderr = stderr_thread
        .and_then(|t| t.join().ok())
        .unwrap_or_default();

    match status.code() {
        Some(0) => parse_verdict(hook, &stdout),
        Some(2) => {
            let reason = stderr.trim();
            Verdict::Block {
                reason: if reason.is_empty() {
                    format!("blocked by hook {:?}", hook.name)
                } else {
                    reason.to_string()
                },
                append: Vec::new(),
            }
        }
        other => Verdict::Error {
            message: match other {
                Some(code) => format!("exited with code {code}"),
                None => "killed by a signal".to_string(),
            },
        },
    }
}

/// Most a command hook may print per stream before we stop keeping it.
/// The rest is drained and dropped, so a hook that never stops printing
/// cannot grow this process until the CLI dies.
const MAX_HOOK_BYTES: usize = 64 * 1024;

fn read_capped(mut pipe: impl std::io::Read) -> String {
    let mut kept: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = MAX_HOOK_BYTES.saturating_sub(kept.len());
                if room > 0 {
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        }
    }
    String::from_utf8_lossy(&kept).to_string()
}

/// Kill the hook shell and anything it started. `aivora-tools` keeps the
/// same guard for sandboxed bash; both crates are leaves, so the platform
/// glue is duplicated rather than dragging one into the other.
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    unsafe {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        kill(-(child.id() as i32), 9);
    }
    let _ = child.kill();
}

/// A kill-on-close job object reaps the hook's descendants when the handle
/// drops. A failure here is reported rather than swallowed: the hook still
/// runs, but its children may outlive a timeout.
#[cfg(windows)]
fn assign_job(child: &std::process::Child) -> Option<JobHandle> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            eprintln!("warning: hook: could not create a job object; children may outlive it");
            return None;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) == 0
        {
            eprintln!("warning: hook: could not set kill-on-close on the job object");
        }
        if AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 {
            eprintln!(
                "warning: hook: could not put the hook in a job object; children may outlive it"
            );
            windows_sys::Win32::Foundation::CloseHandle(job);
            return None;
        }
        Some(JobHandle(job))
    }
}

#[cfg(windows)]
struct JobHandle(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Exit-0 stdout: empty means pass; otherwise a JSON verdict object.
fn parse_verdict(hook: &Hook, stdout: &str) -> Verdict {
    let text = stdout.trim();
    if text.is_empty() {
        return Verdict::Pass { append: Vec::new() };
    }
    let value: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            return Verdict::Error {
                message: format!("stdout is not a JSON verdict: {e}"),
            }
        }
    };
    let mut append = Vec::new();
    for key in ["appendContext", "append_context"] {
        match value.get(key) {
            Some(serde_json::Value::String(s)) if !s.is_empty() => append.push(s.clone()),
            Some(serde_json::Value::Array(items)) => {
                for item in items {
                    if let Some(s) = item.as_str().filter(|s| !s.is_empty()) {
                        append.push(s.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    match value.get("decision").and_then(|d| d.as_str()) {
        None | Some("allow") => Verdict::Pass { append },
        Some("block") | Some("deny") => Verdict::Block {
            reason: value
                .get("reason")
                .and_then(|r| r.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("blocked by hook {:?}", hook.name)),
            append,
        },
        Some(other) => Verdict::Error {
            message: format!("unknown hook decision {:?}", other),
        },
    }
}

/// Tiny glob: `*` matches any run, `?` matches one character.
/// Everything else is literal. Case-sensitive, like tool names.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    // Classic two-pointer wildcard match with star backtracking.
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut star_text) = (usize::MAX, 0usize);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = p;
            star_text = t;
            p += 1;
        } else if star != usize::MAX {
            p = star + 1;
            star_text += 1;
            t = star_text;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}
