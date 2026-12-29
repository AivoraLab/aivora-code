//! Shell-command inspection for the gate: segment splitting, word
//! tokenising, and the read-only command allowlist.
//!
//! The tool runner executes through `cmd /C` on Windows and `sh -c`
//! elsewhere, and the two dialects disagree about quoting in ways
//! that matter for safety:
//! - `sh`: single quotes quote, `\` escapes the next character
//!   outside quotes.
//! - `cmd`: single quotes are literal text, `\` is a path
//!   separator (never an escape), `^` escapes the next character
//!   outside double quotes, and only double quotes group.
//!
//! So `echo a \& del file.txt` is one harmless `echo` to `sh` but
//! two commands to `cmd`, and `echo ' & del file.txt` likewise.
//!
//! A Windows `shell` call is run by PowerShell, which brings a third
//! set of rules: single quotes are literal text, double quotes are a
//! value except that `$(...)`, `${...}` and a backtick escape still
//! run or re-parse, and `$var = value` assigns a variable instead of
//! running a program. So `$root='D:\My Folder\app'` is one assignment
//! that runs nothing, whichever of the three shells reads it, and its
//! quoted value must not be mistaken for a command word.
//!
//! Every function here therefore takes an explicit [`ShellKind`]
//! (the `*_for` forms), and the plain forms are conservative:
//! [`check_read_only_bash`] and [`has_substitution`] only pass
//! when the command is safe under *both* dialects, whichever OS
//! the gate itself runs on. [`split_segments`] keeps the `sh`
//! reading for compatibility; callers matching allow patterns or
//! the blocklist must consult both splittings (the gate does).
//!
//! Residual risk, documented rather than solved: a bare allowlisted
//! name (`ls`, `cat`, `grep`, `git`, ...) is resolved by the shell
//! through `PATH` (and, for `cmd`, the current directory first).
//! The read-only check refuses program paths that resolve relative
//! to the cwd, absolute program paths outside the usual system
//! locations, and — for the `cmd` dialect — a bare name shadowed
//! by an executable shim sitting in the cwd. It cannot verify that
//! every directory on `PATH` is trustworthy; a writable `PATH`
//! entry ahead of the system one can still shim an allowlisted
//! name. Treat read-only bash as a guardrail, not a sandbox.

use std::path::Path;

/// Which shell dialect a command line will be parsed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    /// POSIX `sh -c`: single quotes quote, `\` escapes.
    Sh,
    /// Windows `cmd /C`: only double quotes group, `^` escapes,
    /// `\` and `'` are literal.
    Cmd,
}

impl ShellKind {
    /// The dialect the tool runner uses on this OS.
    pub fn host() -> Self {
        if cfg!(windows) {
            ShellKind::Cmd
        } else {
            ShellKind::Sh
        }
    }
}

/// Split a command line into segments on unquoted `;`, `&&`, `||`,
/// `|`, `&` and newlines, using the `sh` quoting rules. Empty
/// segments are dropped; quote characters are kept in the segment
/// text so pattern rules see the command as written.
///
/// This is the `sh` reading only: under `cmd`, `\&` and `'...'`
/// do not hide a separator. Safety checks must use
/// [`split_segments_for`] with both kinds (or
/// [`check_read_only_bash`], which does).
pub fn split_segments(command: &str) -> Vec<String> {
    split_segments_for(command, ShellKind::Sh)
}

/// [`split_segments`] for an explicit dialect. `;` splits in both
/// dialects even though `cmd` treats it as argument text: splitting
/// more than the shell does only ever makes inspection stricter.
pub fn split_segments_for(command: &str, kind: ShellKind) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = command.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(c) = chars.next() {
        if in_single {
            current.push(c);
            if c == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            current.push(c);
            if c == '"' {
                in_double = false;
            }
            continue;
        }
        match c {
            '\'' if kind == ShellKind::Sh => {
                in_single = true;
                current.push(c);
            }
            '"' => {
                in_double = true;
                current.push(c);
            }
            '\\' if kind == ShellKind::Sh => {
                // sh-style escape outside quotes: keep both
                // characters, the escaped one cannot act as a
                // separator. In cmd a backslash is a path
                // separator and escapes nothing, so `\&` still
                // splits there.
                current.push(c);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            '^' if kind == ShellKind::Cmd => {
                // cmd escape outside double quotes: `^&` is literal
                // text, and `^"` does not open a quoted region.
                current.push(c);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            ';' | '\n' | '\r' => {
                push_segment(&mut segments, &mut current);
            }
            '&' | '|' => {
                // `&&`/`||` are one separator; a lone `&`/`|` is too.
                if chars.peek() == Some(&c) {
                    chars.next();
                }
                push_segment(&mut segments, &mut current);
            }
            _ => current.push(c),
        }
    }
    push_segment(&mut segments, &mut current);
    segments
}

fn push_segment(segments: &mut Vec<String>, current: &mut String) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        segments.push(trimmed.to_string());
    }
    current.clear();
}

/// Split one segment into words, removing quote characters and
/// resolving escapes, for an explicit dialect. Good enough for
/// identifying the program and its plain arguments; it is not a
/// full shell parser and the gate never executes what it parses.
///
/// Under `cmd`, single quotes stay in the word (so `'ls'` is not
/// the program `ls`), backslashes stay (path separators), and
/// `^x` becomes the literal `x` cmd would pass along.
pub fn tokenize_words_for(segment: &str, kind: ShellKind) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut has_current = false;
    let mut chars = segment.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                current.push(c);
            }
            continue;
        }
        if in_double {
            if c == '"' {
                in_double = false;
            } else {
                current.push(c);
            }
            continue;
        }
        match c {
            '\'' if kind == ShellKind::Sh => {
                in_single = true;
                has_current = true;
            }
            '"' => {
                in_double = true;
                has_current = true;
            }
            '\\' if kind == ShellKind::Sh => {
                has_current = true;
                match chars.peek() {
                    // Escape only where sh would; a backslash before
                    // an ordinary character is a Windows path
                    // separator.
                    Some(&next) if matches!(next, ' ' | '\t' | '\'' | '"' | '\\' | '$' | '`') => {
                        current.push(next);
                        chars.next();
                    }
                    _ => current.push('\\'),
                }
            }
            '^' if kind == ShellKind::Cmd => {
                has_current = true;
                match chars.next() {
                    Some(next) => current.push(next),
                    None => current.push('^'),
                }
            }
            ' ' | '\t' => {
                if has_current {
                    words.push(std::mem::take(&mut current));
                    has_current = false;
                }
            }
            _ => {
                has_current = true;
                current.push(c);
            }
        }
    }
    if has_current {
        words.push(current);
    }
    words
}

/// True if the command contains command/parameter substitution
/// that could execute something the gate has not inspected, under
/// either dialect. See [`has_substitution_for`].
pub fn has_substitution(command: &str) -> bool {
    has_substitution_for(command, ShellKind::Sh) || has_substitution_for(command, ShellKind::Cmd)
}

/// Substitution check for one dialect: `$(...)`, backticks and
/// `${...}` for `sh`; `%VAR%` / `!VAR!` expansion for `cmd`
/// (`cmd` expands before it parses separators, so an expanded
/// value could smuggle in a second command — and single quotes do
/// not stop it, because `cmd` does not treat them as quotes).
/// A plain `$VAR` is fine: the shell does not re-parse its value.
/// The `sh` form also refuses `%VAR%`/`!VAR!` conservatively.
pub fn has_substitution_for(command: &str, kind: ShellKind) -> bool {
    let bytes: Vec<char> = command.chars().collect();
    let mut in_single = false;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' if kind == ShellKind::Sh => in_single = true,
            '`' if kind == ShellKind::Sh => return true,
            '$' if kind == ShellKind::Sh => {
                if matches!(bytes.get(i + 1), Some('(') | Some('{')) {
                    return true;
                }
            }
            '%' | '!' => {
                // %NAME% / !NAME! with a plausible variable name inside.
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == '_') {
                    j += 1;
                }
                if j > i + 1 && j < bytes.len() && bytes[j] == c {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// Redirection check for one dialect (`>`, `>>`, `<`, `2>`,
/// `>&`, ...). Quoted `>` is literal text — but under `cmd` only
/// double quotes quote, so `echo '>' out.txt` still redirects,
/// while `^>` is an escaped, literal `>`.
pub fn has_redirect_for(command: &str, kind: ShellKind) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            if c == '"' {
                in_double = false;
            }
            continue;
        }
        match c {
            '\'' if kind == ShellKind::Sh => in_single = true,
            '"' => in_double = true,
            '\\' if kind == ShellKind::Sh => {
                let _ = chars.next();
            }
            '^' if kind == ShellKind::Cmd => {
                let _ = chars.next();
            }
            '>' | '<' => return true,
            _ => {}
        }
    }
    false
}

/// Normalised program name from a command word: directory stripped,
/// lower-cased, `.exe`/`.com` suffix stripped. Returns `None` for
/// script shims (`.bat`, `.cmd`, `.ps1`, `.sh`) whose contents the
/// gate cannot see, and for empty words.
pub fn program_name(word: &str) -> Option<String> {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let lower = base.to_lowercase();
    for script in [".bat", ".cmd", ".ps1", ".sh", ".vbs", ".js"] {
        if lower.ends_with(script) {
            return None;
        }
    }
    let name = lower
        .strip_suffix(".exe")
        .or_else(|| lower.strip_suffix(".com"))
        .unwrap_or(&lower);
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Programs that only inspect: they read files/directories or print
/// text and have no flag that writes (redirection is refused
/// separately, before this list is consulted).
const READ_ONLY_PROGRAMS: &[&str] = &["dir", "type", "cat", "ls", "pwd", "echo", "findstr", "grep"];

/// Of the allowlisted programs, the ones `cmd` implements as
/// builtins. Builtins win over a same-named file in the cwd, so
/// they cannot be shimmed that way; the rest are external programs
/// `cmd` looks up in the cwd before `PATH`.
const CMD_BUILTINS: &[&str] = &["dir", "type", "echo"];

/// Git subcommands that only inspect. `branch` is further
/// restricted to listing forms in [`check_git`].
const READ_ONLY_GIT: &[&str] = &["status", "log", "diff", "show", "branch"];

/// Decide whether a whole command line is read-only under *both*
/// dialects: every segment must be an allowlisted inspector (or
/// read-only git), with no redirection, no environment assignment,
/// no substitution, and no unknown program. Returns the refusal
/// reason on `Err`. This is the check the gate uses, so a command
/// cannot hide a second command behind the other shell's quoting
/// (`echo a \& del file.txt`, `echo ' & del file.txt`).
pub fn check_read_only_bash(command: &str) -> Result<(), String> {
    check_read_only_bash_in(command, None)
}

/// [`check_read_only_bash`] with the directory the command will run in.
/// The gate passes the session's cwd so the check never has to read the
/// process cwd; `None` skips the directory-shadowing check.
pub fn check_read_only_bash_in(command: &str, cwd: Option<&Path>) -> Result<(), String> {
    check_read_only_bash_for_in(command, ShellKind::Sh, cwd)?;
    check_read_only_bash_for_in(command, ShellKind::Cmd, cwd)
}

/// [`check_read_only_bash`] for one explicit dialect, so tests (and
/// a future runner with a known shell) can exercise each reading.
pub fn check_read_only_bash_for(command: &str, kind: ShellKind) -> Result<(), String> {
    check_read_only_bash_for_in(command, kind, None)
}

fn check_read_only_bash_for_in(
    command: &str,
    kind: ShellKind,
    cwd: Option<&Path>,
) -> Result<(), String> {
    if command.trim().is_empty() {
        return Err("empty command".to_string());
    }
    if has_substitution_for(command, kind) {
        return Err("command substitution / variable expansion is not read-only".to_string());
    }
    if has_redirect_for(command, kind) {
        return Err("redirection is not read-only".to_string());
    }
    let segments = split_segments_for(command, kind);
    if segments.is_empty() {
        return Err("empty command".to_string());
    }
    for segment in &segments {
        check_read_only_segment(segment, kind, cwd)?;
    }
    Ok(())
}

fn check_read_only_segment(
    segment: &str,
    kind: ShellKind,
    cwd: Option<&Path>,
) -> Result<(), String> {
    let words = tokenize_words_for(segment, kind);
    let first = match words.first() {
        Some(w) => w,
        None => return Err("empty command segment".to_string()),
    };
    // A PowerShell assignment is not a command: `$root = 'D:\x'` sets
    // a variable and runs nothing, while `$x = Get-ChildItem ...` runs
    // its right side and is checked as the command that is. Read
    // before the program check, which would otherwise take the last
    // path component of the value for a program name.
    if let Some(decision) = check_ps_assignment(segment, kind, cwd) {
        return decision;
    }
    // `NAME=value cmd ...` and a bare `NAME=value`: assignments can
    // arm later commands (e.g. a pager/editor variable), refuse.
    if is_assignment(first) {
        return Err(format!(
            "environment assignment `{}` is not read-only",
            first.split('=').next().unwrap_or(first)
        ));
    }
    // Subshells and grouping hide commands from segment splitting.
    if first.starts_with('(') || first.starts_with('{') {
        return Err("subshell/grouping is not read-only".to_string());
    }
    let program = match program_name(first) {
        Some(p) => p,
        None => return Err(format!("`{first}` is not an inspectable program")),
    };
    if !READ_ONLY_PROGRAMS.contains(&program.as_str()) && program != "git" {
        return Err(format!("`{program}` is not a read-only command"));
    }
    check_program_path(first, &program, kind, cwd)?;
    if program == "git" {
        return check_git(&words[1..]);
    }
    // None of the allowlisted inspectors take a flag that writes
    // once redirection is refused.
    Ok(())
}

/// Refuse allowlisted names that would not resolve to the system
/// program the allowlist means:
/// - a relative program path (`./ls`, `sub\git`, `..\bin\cat`)
///   resolves against the cwd, where a planted shim could sit;
/// - an absolute program path outside the usual system locations
///   (`C:\evil\ls.exe`, `/tmp/ls`) is some other binary entirely;
/// - under `cmd`, a bare external name shadowed by an executable
///   shim in the cwd (cmd searches the cwd before `PATH`).
///
/// Bare names still resolve through `PATH`; see the module docs
/// for that residual risk.
fn check_program_path(
    word: &str,
    program: &str,
    kind: ShellKind,
    cwd: Option<&Path>,
) -> Result<(), String> {
    if word.contains('/') || word.contains('\\') {
        if is_trusted_absolute_program_path(word) {
            return Ok(());
        }
        return Err(format!(
            "`{word}` is not a read-only command: program paths must be a bare \
             name or an absolute path in a system location, not a path that \
             resolves relative to the working directory"
        ));
    }
    if kind == ShellKind::Cmd && !CMD_BUILTINS.contains(&program) {
        if let Some(cwd) = cwd {
            for ext in ["com", "exe", "bat", "cmd"] {
                if cwd.join(format!("{program}.{ext}")).exists() {
                    return Err(format!(
                        "`{program}` is not read-only here: a `{program}.{ext}` \
                         in the working directory would run instead of the \
                         system program"
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Absolute paths in locations an OS/vendor installer owns:
/// `/bin`, `/usr/bin`, `/usr/local/bin`, `<drive>:\Windows\...`,
/// `<drive>:\Program Files\...` (and the `(x86)` variant).
/// A rooted path without a drive (`\Windows\...`) counts as the
/// Windows form. Everything else with a separator is refused by
/// the caller.
fn is_trusted_absolute_program_path(word: &str) -> bool {
    let normalized = word.replace('\\', "/").to_lowercase();
    for prefix in ["/bin/", "/usr/bin/", "/usr/local/bin/", "/windows/"] {
        if normalized.starts_with(prefix) {
            return true;
        }
    }
    let bytes = normalized.as_bytes();
    if bytes.len() > 3 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let rest = &normalized[2..];
        return rest.starts_with("/windows/")
            || rest.starts_with("/program files/")
            || rest.starts_with("/program files (x86)/");
    }
    false
}

fn is_assignment(word: &str) -> bool {
    let mut chars = word.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    for c in chars {
        if c == '=' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || c == '_') {
            return false;
        }
    }
    false
}

/// Decide a segment that is a PowerShell variable assignment:
/// `$var = value`, `$env:NAME = value` or `${name} = value`.
/// Returns `None` when the segment is not one, so the caller keeps
/// its ordinary program check.
///
/// A value runs nothing, so an assignment of a literal value is
/// read-only — which is what makes `$root='D:\x\my-app'` a line the
/// gate can allow instead of reading `my-app` as a program name.
/// A command call on the right is a command: it is checked as one,
/// and so refused unless it is an allowlisted inspector.
///
/// The braced spelling reaches here as a target but never passes from
/// a whole line: `${...}` is variable expansion under the `sh`
/// reading, which [`has_substitution_for`] refuses first, because
/// there the expansion in command position is what runs.
fn check_ps_assignment(
    segment: &str,
    kind: ShellKind,
    cwd: Option<&Path>,
) -> Option<Result<(), String>> {
    let (name, rest) = ps_assignment(segment)?;
    let value = rest.trim();
    if value.is_empty() {
        return Some(Err(format!("assignment to `{name}` has no value to check")));
    }
    if is_ps_literal_value(value) {
        // Only quoted text on the right: nothing runs to produce it.
        return Some(Ok(()));
    }
    // Anything else — a cmdlet, a bare word, an expression — is
    // checked by the same rules a segment of its own would meet.
    Some(check_read_only_segment(rest, kind, cwd))
}

/// The two halves of a PowerShell variable assignment, if the
/// segment is one: the target as written (`$root`, `$env:NAME`,
/// `${name}`) and the text to the right of the `=`.
///
/// All three spellings assign a variable; `${name}` is also how a
/// name with a `.` or a space in it is written, so the braces are
/// read to their closing brace. The `=` must follow the target,
/// because `-eq`/`-ne` are comparisons and a segment holding one is
/// left to the ordinary program check. A bare `$` is not a variable
/// name, so `$(...)` and `${...}` are not assignments either —
/// substitution, refused before this is reached.
fn ps_assignment(segment: &str) -> Option<(&str, &str)> {
    let mut chars = segment.char_indices();
    match chars.next() {
        Some((_, '$')) => {}
        _ => return None,
    }
    let mut target_end = 1;
    match chars.clone().next() {
        Some((_, '{')) => {
            for (i, c) in chars {
                if c == '}' {
                    target_end = i + c.len_utf8();
                    break;
                }
            }
        }
        _ => {
            for (i, c) in chars {
                if !(c.is_ascii_alphanumeric() || c == '_' || c == ':') {
                    break;
                }
                target_end = i + c.len_utf8();
            }
        }
    }
    if target_end == 1 {
        return None;
    }
    let rest = segment[target_end..].trim_start();
    let rest = rest.strip_prefix('=')?;
    // `==` compares in some dialects and assigns in none.
    if rest.starts_with('=') {
        return None;
    }
    Some((&segment[..target_end], rest.trim_start()))
}

/// True when the right side of a PowerShell assignment is only a
/// literal value: quoted text, joined by `+` or by nothing at all.
/// Producing such a value runs nothing, which is what makes the
/// assignment inert.
///
/// The quoting read here is PowerShell's own, whichever dialect is
/// inspecting the line, because the meaning of the assignment does
/// not depend on the shell in front of it. `$(...)`, `${...}` and a
/// backtick escape go on to run or to re-parse inside double quotes,
/// so a value holding one is not literal; a plain `$name` there is
/// only a value read.
fn is_ps_literal_value(value: &str) -> bool {
    let mut chars = value.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '+' => {}
            '\'' => {
                quoted = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        // An unterminated string is not a value the
                        // gate can vouch for.
                        None => return false,
                        Some(_) => {}
                    }
                }
            }
            '"' => {
                quoted = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('`') => return false,
                        Some('$') => {
                            if matches!(chars.peek(), Some('(') | Some('{')) {
                                return false;
                            }
                        }
                        None => return false,
                        Some(_) => {}
                    }
                }
            }
            // Bare text outside quotes can name a command, a variable
            // or an expression, and none of those is a literal value.
            _ => return false,
        }
    }
    quoted
}

fn check_git(args: &[String]) -> Result<(), String> {
    let mut i = 0;
    // Global options: only `-C <dir>` and `--no-pager` are inert.
    // `-c name=value` can configure a pager/fsmonitor that executes,
    // `--exec-path` redirects subcommand lookup; both refused, as is
    // anything unrecognised.
    while i < args.len() {
        let arg = &args[i];
        if arg == "-C" {
            i += 2; // option + value; missing value falls through to error below
            continue;
        }
        if arg == "--no-pager" {
            i += 1;
            continue;
        }
        break;
    }
    let sub = match args.get(i) {
        Some(s) => s.as_str(),
        None => return Err("bare `git` is not a read-only command".to_string()),
    };
    if !READ_ONLY_GIT.contains(&sub) {
        return Err(format!("`git {sub}` is not a read-only command"));
    }
    let rest = &args[i + 1..];
    // Flags that write a file or run an external program.
    for arg in rest {
        let flag = arg.split('=').next().unwrap_or(arg);
        if matches!(
            flag,
            "--output" | "--ext-diff" | "--textconv" | "--open-files-in-pager" | "-O"
        ) {
            return Err(format!("`git {sub} {flag}` can write or execute"));
        }
    }
    if sub == "branch" {
        // Listing only: any positional argument creates a branch, and
        // -d/-D/-m/-c mutate refs.
        for arg in rest {
            let ok = matches!(
                arg.as_str(),
                "-a" | "-r"
                    | "-v"
                    | "-vv"
                    | "-l"
                    | "--list"
                    | "--show-current"
                    | "--all"
                    | "--remotes"
                    | "--verbose"
            ) || arg.starts_with("--format")
                || arg.starts_with("--sort")
                || arg.starts_with("--contains")
                || arg.starts_with("--merged")
                || arg.starts_with("--no-merged")
                || arg.starts_with("--points-at");
            if !ok {
                return Err("`git branch` is read-only only in listing form".to_string());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The decision has to hold under every reading, so a read-only
    /// assertion names both dialects instead of the one the gate
    /// happens to run on.
    fn read_only_in_both(cmd: &str) {
        for kind in [ShellKind::Sh, ShellKind::Cmd] {
            assert!(
                check_read_only_bash_for(cmd, kind).is_ok(),
                "{kind:?} refused {cmd:?}: {:?}",
                check_read_only_bash_for(cmd, kind)
            );
        }
    }

    fn refused_in_both(cmd: &str) {
        for kind in [ShellKind::Sh, ShellKind::Cmd] {
            assert!(
                check_read_only_bash_for(cmd, kind).is_err(),
                "{kind:?} accepted {cmd:?}"
            );
        }
    }

    /// A path in single quotes is literal text: not a separator, not a
    /// substitution, and — the bug this covers — not a program name.
    #[test]
    fn ps_assignment_with_quoted_path_is_read_only() {
        let cmd = r"$root='D:\Kaiyo\Project\aivora-code'";
        read_only_in_both(cmd);
        // The gate's own entry point still runs both readings.
        assert!(check_read_only_bash(cmd).is_ok(), "{cmd}");
    }

    #[test]
    fn ps_assignment_with_quoted_path_containing_spaces_is_read_only() {
        read_only_in_both(r"$root = 'D:\My Folder\aivora-code'");
    }

    #[test]
    fn ps_assignment_with_hyphen_in_quoted_path_is_read_only() {
        read_only_in_both(r"$root = 'D:\Kaiyo\Project\aivora-code-v2'");
    }

    /// Double quotes are a value too, as long as nothing in them runs.
    #[test]
    fn ps_assignment_with_double_quoted_path_is_read_only() {
        read_only_in_both(r#"$root = "D:\Kaiyo\Project\aivora-code""#);
    }

    /// `$env:NAME` names the same assignment as `$var`, and is learnt
    /// the same way. `${name}` is the spelling that cannot be: see
    /// [`check_ps_assignment`].
    #[test]
    fn ps_assignment_spellings_of_the_target_are_read_only() {
        read_only_in_both(r"$env:ROOT = 'D:\Kaiyo\Project\aivora-code'");
        // `${name}` is an assignment target, but a line using it is
        // refused before the segment check: under `sh` `${...}` is
        // variable expansion, and in command position it runs
        // whatever the variable holds.
        assert!(check_read_only_bash(r"${root} = 'D:\Kaiyo\Project\aivora-code'").is_err());
        refused_in_both(r"$env:ROOT = 'D:\x'; Remove-Item $env:ROOT");
    }

    #[test]
    fn ps_assignment_does_not_hide_a_following_delete() {
        // Only the assignment alone runs nothing; the delete after the
        // separator is a command of its own and is refused as one.
        read_only_in_both(r"$root='D:\x'");
        refused_in_both(r"$root='D:\x'; Remove-Item $root");
        refused_in_both(r"$root='D:\x' && Remove-Item $root");
        refused_in_both(r"$root='D:\x' || Remove-Item $root");
    }

    /// The right side of an assignment is checked as a command: an
    /// allowlisted inspector passes, a cmdlet does not.
    #[test]
    fn ps_assignment_with_command_call_on_the_right_is_refused() {
        read_only_in_both(r"$x = ls");
        refused_in_both(r"$x = Get-ChildItem 'D:\x'");
        refused_in_both(r"$x = Remove-Item $root");
    }

    #[test]
    fn ps_assignment_does_not_hide_a_pipeline_or_a_double_quoted_substitution() {
        read_only_in_both(r"$root = 'D:\x'");
        refused_in_both(r"$root = 'D:\x'; $root | Remove-Item");
        // The `sh` reading refuses the substitution inside the double
        // quotes, so the line is refused whole; that reading is the
        // decision and not the one this test picks.
        assert!(check_read_only_bash(r#"echo "$(Remove-Item x)""#).is_err());
    }
}
