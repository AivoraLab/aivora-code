use super::*;

const DEFAULT_SYSTEM_PROMPT: &str = "You are Aivora Code, a coding agent running in the \
    user's project directory. Use the tools to read and edit files instead of guessing. \
    Keep changes small and verify them. Answer in the user's language.";

/// Rules a run needs when nobody can answer back: `--print`, and a REPL reading
/// a pipe. Appended to the base prompt for those runs only, so the interactive
/// prompt is exactly what it was.
///
/// Every line exists because a headless run has no second chance: a question
/// typed to the user hangs until a timeout, `impossible` without the attempts
/// behind it is unverifiable, and "tests pass" without the command's own output
/// is a claim the reader cannot check.
pub(crate) const HEADLESS_SYSTEM_PROMPT: &str = "\
This run is headless: nobody is at the keyboard, so nothing you write is answered and \
no one is asked to choose. Work as if the answer is already decided and keep going.

- Do not ask the user anything. No questions, no offering options, no \"let me know \
which you prefer\", no waiting for confirmation: choose the reasonable reading, say in \
one line which one you took, and continue.
- Satisfy what the task states first. Constraints stated in the request — files named, \
commands named, output shape, scope — are met first; optimising or tidying comes after, \
and never at their expense.
- Report something as impossible only after every reasonable approach has been tried, \
and say what you tried and what each attempt produced. \"Cannot be done\" with no list \
of attempts is never the answer.
- Never claim a check passed unless you ran it and saw its output. Quote the command and \
the line that shows the result, or say plainly that it was not run.
- After two identical failures, change the approach instead of running the same call \
again: different arguments, a different tool, or a different plan.
- Prefer edit_file for changes to an existing file; do not write files through a shell \
heredoc.
- When the task names an output file, write a draft into it as soon as something runs, \
then improve it. Before you stop, check that every required file exists and say where \
it is; a finished answer with a missing file is a failed run.";

/// Left after a turn that stopped on the round cap. The model never got to
/// finish, so the partial answer must not read like the whole one.
pub(crate) const MAX_ROUNDS_NOTE: &str =
    "Lượt bị dừng vì chạm trần vòng tool đã đặt (max_rounds). Gửi tiếp nếu cần làm nốt.";

/// Where a plan goes: the todo list the surface draws above the composer.
///
/// One section for every run, because `update_todos` is in the reduced set as
/// much as in the full one: an instruction to keep a checklist a set never
/// advertised would be a rule the model cannot follow. The rule also has to say
/// when *not* to write one — a one-answer question that opens a list spends a
/// call, a row of the frame and the reader's attention on nothing.
pub(crate) const PLAN_SYSTEM_PROMPT: &str = "\
For a task of several steps, keep the steps in update_todos instead of holding them in your head: \
send the whole list each time, mark exactly one step in_progress, and mark a step completed only \
after you have seen it work. The list is the plan the user reads beside your answer, so it must \
say where the run really is. A question one answer settles, a single read, a single edit: answer \
it without a list.";

/// Replace channel first (`--system-prompt` > SYSTEM.md > built-in),
/// then the headless rules (batch and piped runs only), where the session
/// stands, context files (unless `-c`), the skill index, APPEND_SYSTEM.md
/// files, `--append-system-prompt`, and last the plan rule with the plan-mode
/// note under it.
/// Returns the prompt plus the context paths used (for `--debug`).
pub(crate) fn build_system_prompt(
    args: &Args,
    cwd: &Path,
    skills: &[Skill],
    disabled: &[String],
    mode: PermissionMode,
    headless: bool,
) -> (String, Vec<PathBuf>) {
    let prompt_files = load_prompt_files(cwd);
    let mut parts: Vec<String> = Vec::new();

    let base = args
        .system_prompt
        .clone()
        .or_else(|| prompt_files.replace.as_ref().map(|f| f.content.clone()))
        .unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_string());
    parts.push(base.trim().to_string());
    // Right after the base prompt: the platform is a fact about the session, not
    // a project instruction, and it has to be said before anything that tells the
    // model how to look at the project.
    parts.push(environment_section());
    // Right after the base prompt: it is part of the rules, not something
    // appended to the project's own instructions.
    if headless {
        parts.push(HEADLESS_SYSTEM_PROMPT.to_string());
    }
    parts.push(working_directory_section(cwd));

    let mut context_paths = Vec::new();
    if !args.no_context_files {
        for file in load_context_files(cwd) {
            context_paths.push(file.path.clone());
            parts.push(format!(
                "Instructions from {}:\n{}",
                file.path.display(),
                file.content.trim()
            ));
        }
    }

    let skill_index = format_skills_for_prompt_for(skills, disabled);
    if !skill_index.is_empty() {
        parts.push(skill_index);
    }

    for file in &prompt_files.append {
        parts.push(file.content.trim().to_string());
    }
    if let Some(extra) = args
        .append_system_prompt
        .as_deref()
        .filter(|extra| !extra.trim().is_empty())
    {
        parts.push(extra.trim().to_string());
    }
    // Where a plan goes, before the posture's own note: the two are one
    // instruction at two strengths — a plan the reader can watch, and a posture
    // that ends in one — and the note reads as the stronger case of the section
    // above it rather than as a separate rule.
    parts.push(PLAN_SYSTEM_PROMPT.to_string());
    if mode == PermissionMode::Plan {
        parts.push(
            "Plan mode is on: investigate with read-only tools only, do not modify \
             anything, and finish with a concrete step-by-step plan for the user \
             to approve. Record those steps in update_todos as you go, so the plan \
             you end with is one the user watched being built."
                .to_string(),
        );
    }

    (parts.join("\n\n"), context_paths)
}

/// The platform this run is on, the shell `shell` starts there, and what to use
/// instead of a shell command when the job is looking at the project.
///
/// A model that assumes the other platform writes `cmd` syntax on a Unix machine
/// or `sh` syntax on Windows, and a command in the wrong language is a call that
/// fails for a reason it has to discover by making it. The two halves are chosen
/// from the build, so each session is told the truth about itself rather than
/// warned about both.
///
/// The shell half goes further than the platform, because Windows has two
/// PowerShelves and they do not read the same command line: `&&` chains two
/// commands in the 7 and is a parse error in the 5.1. Which one this machine
/// runs is the tool crate's decision, read here — a prompt that guessed would
/// eventually tell one of the two machines about the other's shell.
///
/// The tool advice belongs here for the same reason: scanning, counting and
/// reading are what the dedicated tools do, and a shell one-liner that does them
/// anyway is cut at the output budget, cannot say which files it skipped, and
/// usually leaves a file behind.
fn environment_section() -> String {
    let platform = format!(
        "Platform: {} ({}).",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let shell = shell_section();
    format!(
        "{platform} {shell}\n\n\
         To look at a project, use the file tools before a shell command: find_files lists the \
         paths matching a glob, list_dir shows one directory, search_text finds text and says how \
         many matches each file holds, and read_lines reads exactly the range you want. A shell \
         line that scans, counts or reads files is slower, is cut at the output budget without \
         telling you what it cut, and cannot say which files it skipped or why; the tools can do \
         all three.\n\
         Do not leave a script in the project to scan or count files — a `_scan.ps1`, a `tmp.sh`, \
         a `_stats.*` of any kind. It lands in the user's working tree, it outlives the turn, and \
         whatever it computes is an answer the tools above already give. If a loop genuinely needs \
         a script, write it under the system TEMP directory and delete it before you finish, so \
         nothing of yours is left in the project."
    )
}

/// The shell this run's `shell` tool starts, and how to write for it.
///
/// The chaining rule is the one thing that differs between the shells and the one
/// thing a model gets wrong: `&&` is an operator of its own in `sh` and in
/// PowerShell 7, and a parse error in PowerShell 5.1, where `;` or a second call
/// is the way to run two statements. So it is stated for the shell that was
/// chosen, from [`aivora_tools::ShellKind`] — the decision the spawn makes, not a
/// second guess here.
fn shell_section() -> String {
    let kind = aivora_tools::shell_kind();
    if kind == aivora_tools::ShellKind::PosixSh {
        return "The shell tool runs `sh -c`, so write POSIX shell: `$NAME` is a variable, \
                `$(command)` substitutes its output, and `;` or `&&` separates two statements."
            .to_string();
    }
    let chaining = if kind.chains_with_and_or() {
        "and `&&` and `||` chain two commands, as `;` does"
    } else {
        "and this PowerShell has no `&&`, so two statements are separated with `;` or run as two \
         calls"
    };
    format!(
        "The shell tool runs {} — started with -NoProfile -NonInteractive and UTF-8 console \
         output — so write PowerShell, not cmd.exe: `$env:NAME` is a variable and `%NAME%` is not, \
         `Get-ChildItem` lists a directory where `dir /b` does not, `Select-String` is the search, \
         {chaining}.",
        kind.name()
    )
}

/// Where the session stands: the directory it was started in, and the
/// git root above it. Without this a model reads its own build output
/// as the project and answers "I am in target/debug" instead of
/// looking at the source tree.
fn working_directory_section(cwd: &Path) -> String {
    let mut lines = vec![format!("Current working directory: {}", cwd.display())];
    let root = git_out(cwd, &["rev-parse", "--show-toplevel"]);
    if root.is_empty() {
        return lines.join("\n");
    }
    lines.push(format!("Git root: {root}"));
    if is_build_dir(cwd) {
        lines.push(
            "This directory is build output, not the project: the project root is the git \
             root above, so list that directory instead of treating this one as the \
             source tree."
                .to_string(),
        );
    }
    lines.join("\n")
}

/// Whether `cwd` is a `target/debug` or `target/release` directory, or
/// sits below one.
fn is_build_dir(cwd: &Path) -> bool {
    let parts: Vec<String> = cwd
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .map(str::to_ascii_lowercase)
        .collect();
    parts
        .windows(2)
        .any(|pair| pair[0] == "target" && (pair[1] == "debug" || pair[1] == "release"))
}

// ---------------------------------------------------------------------
// Permission modes and the approval callback
// ---------------------------------------------------------------------

/// Workspace root for accept-edits: the git root containing `cwd`,
/// else `cwd` itself.
pub(crate) fn workspace_root(cwd: &Path) -> PathBuf {
    let mut dir = cwd;
    loop {
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        match dir.parent() {
            Some(parent) => dir = parent,
            None => return cwd.to_path_buf(),
        }
    }
}
