//! The direct path: a Windows `shell` line that names one real `.exe`, started
//! without a shell in front of it.
//!
//! Every Windows `shell` call used to cost a PowerShell process: the line was
//! appended to a short setup script, the script base64-encoded as UTF-16LE, and
//! a shell started to decode and run it. For `cargo build`, `git status` or
//! `node --version` — a plain program and its arguments — that process is pure
//! overhead: it adds a few hundred milliseconds to every call, and a turn that
//! runs five commands pays it five times.
//!
//! The saving is only worth having if a line can never *change meaning* by
//! taking this path. So the filter is deliberately pessimistic: anything this
//! module is not sure about is a [`DirectPlan::Fallback`], and the shell runs the
//! line exactly as before. Concretely it refuses
//!
//! * any line holding a character a shell would read rather than pass on —
//!   `|`, redirection, `&`, `;`, a newline, a backtick, `$`, quotes of the
//!   script kind, braces, wildcards, `%` and `@`. An argument such as
//!   `--pretty=%H` therefore keeps the shell, which is correct and merely as
//!   slow as it was;
//! * any first word that is a shell builtin or an alias — `cd`, `dir`, `echo`,
//!   `type`, `set`, `curl`, `where` — because those do not exist as programs and
//!   only a shell can run them. Writing the extension says what is meant:
//!   `curl.exe` is a program and takes this path, `curl` alone is PowerShell's
//!   alias for it and does not;
//! * any word shaped like a PowerShell cmdlet (`Verb-Noun` with no extension),
//!   which is a command for a shell and never a file on disk;
//! * anything that does not resolve to an existing, absolutely addressed `.exe`.
//!   A `.cmd` or `.bat` — which is what `npm`, `pnpm` and `npx` are — is never
//!   started here: those are batch scripts, and running one without a shell
//!   would either fail or skip the parsing its author wrote it for.
//!
//! Arguments are split with the platform's own quoting rules
//! (`CommandLineToArgvW`), not the POSIX ones, and the split is the exact
//! inverse of the quoting the standard library applies when it hands the
//! arguments to `CreateProcess`: what the model wrote is what the program reads.

use std::path::{Path, PathBuf};

/// What one Windows `shell` line needs in order to run.
pub(crate) enum DirectPlan {
    /// Start this program with these arguments; no shell is involved.
    Exe { program: PathBuf, args: Vec<String> },
    /// Hand the line to the shell, which is the path every line took before
    /// this one existed.
    Fallback,
}

/// Characters a shell would read instead of passing on.
///
/// The list is the whole reason this module is safe to run in front of a shell:
/// each of them means something to PowerShell, to `cmd`, or to both, so a line
/// holding one is a line whose meaning is the shell's to decide. It is checked
/// over the entire line, arguments included — an argument is not exempt because
/// it is quoted, since quoting is itself one of the things being avoided.
const SHELL_READS: [char; 18] = [
    '|', '>', '<', '&', ';', '\r', '\n', '`', '$', '(', ')', '{', '}', '*', '?', '%', '@', '\'',
];

/// Words a shell owns: builtins with no program behind them, and the aliases
/// that stand in for one.
///
/// `curl`, `wget` and `where` do exist as `.exe` files, and they are still on
/// this list: a bare `curl` is PowerShell's alias for `curl.exe`, and what a
/// reader means by it is the alias — one whose own switches differ. The way to
/// ask for the program is to name the program, so `curl.exe` is accepted and
/// `curl` falls back to the shell that knows the difference.
const SHELL_WORDS: [&str; 57] = [
    "call", "cat", "cd", "chdir", "chcp", "cls", "cmd", "color", "compare", "copy", "curl", "date",
    "del", "diff", "dir", "echo", "env", "erase", "exit", "export", "find", "findstr", "for",
    "foreach", "group", "if", "ls", "md", "measure", "mkdir", "mklink", "more", "move", "path",
    "pause", "popd", "pwd", "pushd", "rd", "ren", "rename", "rmdir", "select", "set", "setx",
    "sleep", "sort", "start", "tee", "time", "title", "type", "verify", "vol", "wget", "where",
    "which",
];

/// Whether `word` is a shell builtin, an alias, or shaped like a cmdlet.
fn shell_owns_word(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    // An extension is a claim that this is a program. It is checked by
    // resolution like any other claim; here it only keeps `curl.exe` out of the
    // alias rule that refuses `curl`.
    if lower.ends_with(".exe") {
        return false;
    }
    if SHELL_WORDS.contains(&lower.as_str()) {
        return true;
    }
    // `Verb-Noun`, no dot: a cmdlet is a command for a shell, not a file. A real
    // program with a dash in its name (`git-lfs`, `pwsh-preview`) is refused
    // here and falls back to the shell, which runs it; naming it with `.exe`
    // takes the direct path.
    match lower.split_once('-') {
        Some((verb, noun)) => {
            !verb.is_empty()
                && !noun.is_empty()
                && verb.chars().all(|c| c.is_ascii_alphabetic())
                && noun.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && noun.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    }
}

/// The plan for `command`, run from `cwd`.
pub(crate) fn plan_direct(command: &str, cwd: &Path) -> DirectPlan {
    if command.chars().any(|c| SHELL_READS.contains(&c)) {
        return DirectPlan::Fallback;
    }
    let Some(tokens) = split_win32(command) else {
        return DirectPlan::Fallback;
    };
    let Some((program, args)) = tokens.split_first() else {
        return DirectPlan::Fallback;
    };
    if program.is_empty() || shell_owns_word(program) {
        return DirectPlan::Fallback;
    }
    match resolve(program, cwd) {
        Some(program) => DirectPlan::Exe {
            program,
            args: args.to_vec(),
        },
        None => DirectPlan::Fallback,
    }
}

/// The absolute `.exe` `program` names, if there is one.
///
/// A name with a separator is a path and is taken as one, relative to the
/// working directory when it is not already absolute. A bare name is searched
/// for the way the platform's own loader starts: the working directory first,
/// then each directory on `PATH`.
fn resolve(program: &str, cwd: &Path) -> Option<PathBuf> {
    if program.contains('\\') || program.contains('/') {
        let path = Path::new(program);
        let full = if path.is_absolute() {
            path.to_path_buf()
        } else {
            absolute(cwd).join(path)
        };
        return exe_file(full);
    }
    let file = if program.to_ascii_lowercase().ends_with(".exe") {
        program.to_string()
    } else {
        // Only `.exe`, never `.cmd` or `.bat`: a batch script run without a
        // shell is not the line the model asked for, and the shell is one step
        // away.
        format!("{program}.exe")
    };
    let mut dirs = vec![absolute(cwd)];
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter().find_map(|dir| exe_file(dir.join(&file)))
}

/// `dir` as an absolute path, without asking the filesystem.
fn absolute(dir: &Path) -> PathBuf {
    if dir.is_absolute() {
        return dir.to_path_buf();
    }
    std::env::current_dir()
        .map(|here| here.join(dir))
        .unwrap_or_else(|_| dir.to_path_buf())
}

/// `path` when it is a file that ends in `.exe`.
fn exe_file(path: PathBuf) -> Option<PathBuf> {
    let exe = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
    (exe && path.is_file()).then_some(path)
}

/// Split a command line the way the platform's own runtime does.
///
/// The rules are the documented ones, and they are not the POSIX ones: a
/// backslash is an ordinary character unless it stands in front of a quote,
/// where `2n` of them become `n` and `2n+1` become `n` and a literal quote;
/// whitespace inside quotes belongs to the argument; `""` inside a quoted
/// argument that continues is one literal quote. `None` when a quote is left
/// open, because a line this module cannot read is not a line it should run.
pub(crate) fn split_win32(command: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = command.chars().collect();
    let mut args: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let mut arg = String::new();
        let mut quoted = false;
        // Whether this argument has begun at all: `""` is an empty argument, and
        // so is a pair of quotes in the middle of nothing.
        let mut started = false;
        while i < chars.len() {
            match chars[i] {
                '\\' => {
                    let mut count = 0;
                    while i < chars.len() && chars[i] == '\\' {
                        count += 1;
                        i += 1;
                    }
                    let before_quote = i < chars.len() && chars[i] == '"';
                    if before_quote {
                        for _ in 0..count / 2 {
                            arg.push('\\');
                        }
                        // An odd count escapes the quote, which then belongs to
                        // the text rather than to the quoting.
                        if count % 2 == 1 {
                            arg.push('"');
                            i += 1;
                        }
                    } else {
                        for _ in 0..count {
                            arg.push('\\');
                        }
                    }
                    started = true;
                }
                '"' => {
                    // `""` inside a quoted argument that goes on is one literal
                    // quote; at the end of an argument it closes and reopens
                    // nothing, which is how an empty argument stays empty.
                    let pairs = quoted && chars.get(i + 1) == Some(&'"');
                    let continues = chars.get(i + 2).is_some_and(|c| *c != ' ' && *c != '\t');
                    if pairs && continues {
                        arg.push('"');
                        i += 2;
                    } else {
                        quoted = !quoted;
                        i += 1;
                    }
                    started = true;
                }
                c if !quoted && (c == ' ' || c == '\t') => break,
                c => {
                    arg.push(c);
                    i += 1;
                    started = true;
                }
            }
        }
        if quoted {
            return None;
        }
        if started {
            args.push(arg);
        }
    }
    Some(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of the test's own.
    fn dir(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("aivora-direct-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// The same directory as the file system spells it, for comparing against the
    /// path a child prints.
    ///
    /// A temp directory can be named two ways at once: the short 8.3 form a runner
    /// hands out (`RUNNER~1`) and the full form a shell prints are one place, and
    /// only the file system knows the second spelling. `canonicalize` answers with
    /// it, carrying the `\\?\` prefix a canonical Windows path has and no shell
    /// prints, so that comes off. A path that cannot be canonicalised — one already
    /// removed, say — is its own answer rather than an error, because the point
    /// here is to compare a working directory, not to depend on one existing.
    fn spelled(path: &Path) -> String {
        let Ok(full) = std::fs::canonicalize(path) else {
            return path.to_string_lossy().into_owned();
        };
        let text = full.to_string_lossy().into_owned();
        match text.strip_prefix(r"\\?\") {
            Some(rest) => rest.to_string(),
            None => text,
        }
    }

    /// The platform's quoting rules, not the POSIX ones: backslashes are
    /// ordinary, a quoted run keeps its spaces, and a backslash before a quote
    /// escapes that quote instead of the pair becoming a separator.
    #[test]
    fn arguments_split_the_way_the_platform_does() {
        assert_eq!(
            split_win32("git.exe status --short").unwrap(),
            ["git.exe", "status", "--short"]
        );
        // Spaces inside quotes belong to the argument, and the quotes go.
        assert_eq!(
            split_win32("git.exe \"a b\" c").unwrap(),
            ["git.exe", "a b", "c"]
        );
        // A path is not an escape sequence: `\t` and `\n` stay two characters.
        assert_eq!(
            split_win32(r"notepad.exe C:\notes\thing.txt").unwrap(),
            ["notepad.exe", r"C:\notes\thing.txt"]
        );
        // Two backslashes before a quote are one, and the quote begins quoting.
        assert_eq!(
            split_win32(r#"prog.exe "a\\" b"#).unwrap(),
            ["prog.exe", r"a\", "b"]
        );
        // Three backslashes before a quote are one, and the quote is text.
        assert_eq!(
            split_win32(r#"prog.exe "a\\\"b""#).unwrap(),
            ["prog.exe", "a\\\"b"]
        );
        // An empty argument is an argument.
        assert_eq!(
            split_win32(r#"prog.exe "" end"#).unwrap(),
            ["prog.exe", "", "end"]
        );
        // A quote left open is a line this module declines to read.
        assert_eq!(split_win32("prog.exe \"unfinished"), None);
        // Nothing at all is no arguments, not one empty one.
        assert_eq!(split_win32("   ").unwrap(), Vec::<String>::new());
    }

    /// The filter refuses every character a shell would act on. Each case is one
    /// character in a line that would otherwise be a plain program call, so a
    /// failure here means exactly that character got through.
    #[test]
    fn a_line_holding_anything_a_shell_reads_is_the_shells() {
        let cwd = dir("meta");
        for meta in [
            "|", ">", "<", "&", ";", "\r", "\n", "`", "$", "(", ")", "{", "}", "*", "?", "%", "@",
            "'",
        ] {
            let line = format!("git.exe log{meta}x");
            assert!(
                matches!(plan_direct(&line, &cwd), DirectPlan::Fallback),
                "{meta:?} must not reach a program"
            );
        }
        // And the shape that made this rule necessary: a pipe to a filter would
        // otherwise be one argument to the first program.
        assert!(matches!(
            plan_direct("git.exe log | findstr hi", &cwd),
            DirectPlan::Fallback
        ));
    }

    /// The words a shell owns are the shell's, including the ones that exist as
    /// programs: a bare alias is not what the reader asked for, and the
    /// extension is how they say it is.
    #[test]
    fn a_builtin_or_an_alias_keeps_the_shell() {
        let cwd = dir("words");
        for word in [
            "cd", "chdir", "dir", "echo", "type", "copy", "del", "erase", "move", "ren", "rename",
            "md", "mkdir", "rd", "rmdir", "set", "setx", "cls", "cmd", "pwd", "ls", "cat", "curl",
            "wget", "where", "which", "find", "findstr", "env", "export", "exit", "sleep", "start",
        ] {
            let line = format!("{word} something");
            assert!(
                matches!(plan_direct(&line, &cwd), DirectPlan::Fallback),
                "{word} belongs to the shell"
            );
        }
        // A cmdlet is a command for a shell, never a file.
        for line in [
            "Get-ChildItem .",
            "Write-Output hi",
            "get-childitem .",
            "Select-String hi",
        ] {
            assert!(
                matches!(plan_direct(line, &cwd), DirectPlan::Fallback),
                "{line} is a cmdlet"
            );
        }
        // And a name with a dash that is a real program still falls back here,
        // because the filter cannot tell the two apart without asking the disk.
        assert!(matches!(
            plan_direct("git-lfs version", &cwd),
            DirectPlan::Fallback
        ));
    }

    /// A word resolves to an absolute `.exe` that exists, from the working
    /// directory or from `PATH`, and to nothing else.
    #[test]
    fn only_an_existing_absolute_exe_is_a_plan() {
        let cwd = dir("resolve");
        // A file named like a program, in the working directory.
        std::fs::write(cwd.join("tool.exe"), b"not really").unwrap();
        match plan_direct("tool.exe", &cwd) {
            DirectPlan::Exe { program, args } => {
                assert!(program.is_absolute(), "{}", program.display());
                assert_eq!(program.file_name().unwrap(), "tool.exe");
                assert!(args.is_empty());
            }
            DirectPlan::Fallback => panic!("a real .exe in the working directory resolves"),
        }
        // The extension may be left off the way the platform allows.
        match plan_direct("tool --version", &cwd) {
            DirectPlan::Exe { program, args } => {
                assert_eq!(program.file_name().unwrap(), "tool.exe");
                assert_eq!(args, ["--version"]);
            }
            DirectPlan::Fallback => panic!("the extension is implied"),
        }
        // A path relative to the working directory is a path.
        std::fs::create_dir_all(cwd.join("sub")).unwrap();
        std::fs::write(cwd.join("sub/tool.exe"), b"not really").unwrap();
        assert!(matches!(
            plan_direct(r"sub\tool.exe run", &cwd),
            DirectPlan::Exe { .. }
        ));
        // A batch script is never started here, named either way: it is a script
        // whose author wrote it for a shell to read.
        std::fs::write(cwd.join("runner.cmd"), b"@echo off").unwrap();
        std::fs::write(cwd.join("runner.bat"), b"@echo off").unwrap();
        for line in ["runner", "runner.cmd", "runner.bat", r"runner.cmd run"] {
            assert!(
                matches!(plan_direct(line, &cwd), DirectPlan::Fallback),
                "{line} is a batch script"
            );
        }
        // A name that is nothing at all resolves to nothing.
        assert!(matches!(
            plan_direct("aivora-nothing-here --version", &cwd),
            DirectPlan::Fallback
        ));
        // A directory called `tool.exe` is not a program.
        std::fs::create_dir_all(cwd.join("folder.exe")).unwrap();
        assert!(matches!(
            plan_direct("folder.exe", &cwd),
            DirectPlan::Fallback
        ));
        // `PATH` is searched too, and what comes back is absolute.
        match plan_direct("where.exe anything", &cwd) {
            // `where.exe` is on the platform, with the extension that says it is
            // the program and not the shell's own word for it.
            DirectPlan::Exe { program, .. } => {
                assert!(program.is_absolute(), "{}", program.display());
                assert!(program.is_file(), "{}", program.display());
            }
            DirectPlan::Fallback => {
                // A machine without it on `PATH` would still be right to fall
                // back; say so rather than failing on an unusual install.
                eprintln!("note: where.exe is not on PATH here; the PATH search is not covered");
            }
        }

        let _ = std::fs::remove_dir_all(&cwd);
    }

    /// A real program runs through the plan: stdout, the exit status, the
    /// working directory it was given, and the environment it was not.
    ///
    /// The program is the platform's own shell host, started as a plain `.exe`
    /// with a single argument — the same shape as `cargo build` or `git status`
    /// and the reason this path exists. What it prints is the one part of the
    /// answer only the child knows.
    #[test]
    fn a_real_exe_runs_with_the_working_directory_and_without_the_secrets() {
        let cwd = dir("run");
        let shell = match super::resolve("powershell.exe", &cwd) {
            Some(program) => program,
            None => {
                eprintln!("note: no shell host on PATH here; the real run is not covered");
                let _ = std::fs::remove_dir_all(&cwd);
                return;
            }
        };
        // Two variables, one of each kind: the filter removes by name shape, so a
        // run that lost both would look the same as one that lost neither.
        std::env::set_var("AIVORA_PROBE_TOKEN", "a-secret-value");
        std::env::set_var("AIVORA_PROBE_PLAIN", "an-ordinary-value");

        let line = format!("{} -NoProfile -Command \"Get-Location\"", quote(&shell));
        match plan_direct(&line, &cwd) {
            DirectPlan::Exe { .. } => {}
            DirectPlan::Fallback => panic!("a plain program call is a plan: {line}"),
        }
        let out = crate::execute_in(
            "shell",
            &serde_json::json!({"command": line, "cwd": cwd.to_string_lossy()}),
            &cwd,
        )
        .expect("the command runs");
        // It ran, it exited, and it ran where it was told: the path it printed is
        // the working directory this call was given, not the one the process
        // happens to be in. The two are the same directory written by two hands —
        // the temp directory a runner hands out can be a short 8.3 name while the
        // shell prints the full one — so the directory is asked how the file system
        // spells it before the two are held against each other.
        assert!(out.contains("[exit 0]"), "{out}");
        let printed = out.to_ascii_lowercase();
        let wanted = spelled(&cwd).to_ascii_lowercase();
        assert!(
            printed.contains(wanted.trim_end_matches('\\')),
            "the child's working directory is the one it was given: wanted {wanted:?}, printed {out}"
        );

        // The environment it saw: the ordinary name is there, the secret one is
        // not, and neither is its value.
        let envline = format!(
            "{} -NoProfile -Command \"Get-ChildItem env:\"",
            quote(&shell)
        );
        let env = crate::execute_in(
            "shell",
            &serde_json::json!({"command": envline, "cwd": cwd.to_string_lossy()}),
            &cwd,
        )
        .expect("the command runs");
        assert!(
            env.contains("AIVORA_PROBE_PLAIN"),
            "an ordinary variable reaches the child: {env}"
        );
        assert!(
            !env.contains("AIVORA_PROBE_TOKEN") && !env.contains("a-secret-value"),
            "the credential-shaped name does not: {env}"
        );

        std::env::remove_var("AIVORA_PROBE_TOKEN");
        std::env::remove_var("AIVORA_PROBE_PLAIN");
        let _ = std::fs::remove_dir_all(&cwd);
    }

    /// A program that sits beside the working directory and is named without a
    /// path runs, which is the proof that the fast path is the one that ran.
    ///
    /// A shell started to run the same line would not find it: both of the
    /// platform's shells refuse to run a program from the current directory by
    /// bare name, and answer "not recognized" instead. So a program copied next
    /// to the working directory and started by its own name can only have been
    /// started by the plan, and its output can only be its own.
    #[test]
    fn a_program_beside_the_working_directory_runs_by_its_name() {
        let cwd = dir("beside");
        let host = match super::resolve("where.exe", &cwd) {
            Some(program) => program,
            None => {
                eprintln!("note: no copyable system program on PATH here; not covered");
                let _ = std::fs::remove_dir_all(&cwd);
                return;
            }
        };
        // Copied rather than written: the file has to be a program the host can
        // load, and one that answers with a path it looked up.
        std::fs::copy(&host, cwd.join("probe.exe")).unwrap();

        match plan_direct("probe.exe cmd.exe", &cwd) {
            DirectPlan::Exe { program, .. } => assert_eq!(
                program,
                cwd.join("probe.exe"),
                "the working directory is searched first"
            ),
            DirectPlan::Fallback => panic!("a program beside the working directory is a plan"),
        }
        let out = crate::execute_in(
            "shell",
            &serde_json::json!({"command": "probe.exe cmd.exe", "cwd": cwd.to_string_lossy()}),
            &cwd,
        )
        .expect("the command runs");
        // It printed what it looked up, and it said it succeeded.
        assert!(out.contains("[exit 0]"), "{out}");
        let printed = out.to_ascii_lowercase();
        assert!(
            printed.contains("cmd.exe"),
            "the program's own output: {out}"
        );
        assert!(
            printed.contains("system32"),
            "the path it printed is the one it looked up: {out}"
        );

        let _ = std::fs::remove_dir_all(&cwd);
    }

    /// A path with a space in it, quoted the way the platform quotes it.
    fn quote(path: &Path) -> String {
        let text = path.to_string_lossy().to_string();
        if text.contains(' ') {
            format!("\"{text}\"")
        } else {
            text
        }
    }
}
