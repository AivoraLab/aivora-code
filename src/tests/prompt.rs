use super::*;

fn prompt_at(cwd: &Path) -> String {
    let args = Args::parse_from(["aivora", "--no-context-files"]);
    build_system_prompt(&args, cwd, &[], &[], PermissionMode::Ask, false).0
}

/// The same prompt for a run nobody can answer, and for a batch run's own
/// arguments: the rules only appear when the caller asks for them.
fn headless_prompt_at(cwd: &Path, args: &Args) -> String {
    build_system_prompt(args, cwd, &[], &[], PermissionMode::Ask, true).0
}

/// The model is told the directory it stands in, and the git root
/// `git` itself reports above it.
#[test]
fn the_prompt_names_the_directory_it_stands_in() {
    let dir = TempDir::new("cwd");
    let in_git = dir.git_init();

    let prompt = prompt_at(&dir.0);
    assert!(
        prompt.contains(&format!("Current working directory: {}", dir.0.display())),
        "the prompt must name the cwd: {prompt}"
    );
    if in_git {
        let root = git_out(&dir.0, &["rev-parse", "--show-toplevel"]);
        assert!(!root.is_empty(), "git init but no root reported");
        assert!(
            prompt.contains(&format!("Git root: {root}")),
            "the prompt must name the root git reports: {prompt}"
        );
        // A source checkout is not build output: no nudge to look elsewhere.
        assert!(!prompt.contains("build output"), "{prompt}");
    }
}

/// Started from `target/debug`, the model is told that is build output
/// and that the project root is up at the git root.
#[test]
fn a_build_directory_is_pointed_at_the_git_root() {
    let dir = TempDir::new("build");
    let build = dir.0.join("target").join("debug");
    std::fs::create_dir_all(&build).expect("build dir");
    let in_git = dir.git_init();

    let prompt = prompt_at(&build);
    assert!(prompt.contains("Current working directory:"), "{prompt}");
    if in_git {
        let root = git_out(&build, &["rev-parse", "--show-toplevel"]);
        assert!(!root.is_empty());
        assert!(
            prompt.contains(&format!("Git root: {root}")),
            "the build dir still reports the project root: {prompt}"
        );
        assert!(
            prompt.contains("build output"),
            "a build dir must say so: {prompt}"
        );
    }
}

/// Outside a repository there is no root to name, so none is invented.
#[test]
fn a_directory_outside_git_gets_no_invented_root() {
    let dir = TempDir::new("nogit");
    if !git_out(&dir.0, &["rev-parse", "--show-toplevel"]).is_empty() {
        // The system temp dir sits inside a repo here; nothing to assert.
        return;
    }

    let prompt = prompt_at(&dir.0);
    assert!(prompt.contains("Current working directory:"), "{prompt}");
    assert!(
        !prompt.contains("Git root:"),
        "no git root may be made up: {prompt}"
    );
    assert!(!prompt.contains("build output"), "{prompt}");
}

// -----------------------------------------------------------------
// Headless prompt (issue #15, item 1)
// -----------------------------------------------------------------

/// `--print` gets the headless rules, whatever the terminal says; a REPL on
/// a terminal does not; a REPL reading a pipe does.
#[test]
fn only_a_deaf_run_is_headless() {
    let print = Args::parse_from(["aivora", "--print", "go"]);
    assert!(
        is_headless(print.print.as_deref(), true),
        "--print has nobody to answer it, terminal or not"
    );
    let repl = Args::parse_from(["aivora"]);
    assert!(
        !is_headless(repl.print.as_deref(), true),
        "a REPL on a terminal is interactive"
    );
    assert!(
        is_headless(repl.print.as_deref(), false),
        "a REPL reading a pipe is as deaf as --print"
    );
}

/// The run's own flag says what the prompt's rules say: a REPL reading a pipe is
/// not interactive, `--print` never is, and a REPL on a terminal is.
///
/// One function answers both, which is the point of the test: the prompt used to be
/// told a piped REPL was deaf while the flag told the gate and the agent it was
/// interactive, so the model was told not to ask a question that the surface would
/// then put to nobody.
#[test]
fn the_interactive_flag_says_what_the_headless_rules_say() {
    let print = Args::parse_from(["aivora", "--print", "go"]);
    let repl = Args::parse_from(["aivora"]);
    let cases = [
        (print.print.clone(), true),
        (print.print.clone(), false),
        (repl.print.clone(), true),
        (repl.print.clone(), false),
    ];
    for (print, stdin_is_terminal) in cases {
        let headless = is_headless(print.as_deref(), stdin_is_terminal);
        assert_eq!(
            interactive_run(print.as_deref(), stdin_is_terminal),
            !headless,
            "print {print:?}, terminal {stdin_is_terminal}: the two answers are one answer"
        );
    }

    assert!(
        !interactive_run(print.print.as_deref(), true),
        "--print has nobody to answer it, terminal or not"
    );
    assert!(
        !interactive_run(repl.print.as_deref(), false),
        "a REPL reading a pipe is as deaf as --print"
    );
    assert!(
        interactive_run(repl.print.as_deref(), true),
        "a REPL on a terminal is interactive"
    );
}

/// The rules reach a `--print` run's system prompt and leave the interactive
/// prompt exactly as it was — byte for byte, not just in spirit.
#[test]
fn a_print_run_gets_the_headless_rules_and_the_repl_does_not() {
    // The tag must not spell the marker: the prompt names its directory.
    let dir = TempDir::new("batch");
    let print = Args::parse_from(["aivora", "--no-context-files", "--print", "go"]);
    let repl = Args::parse_from(["aivora", "--no-context-files"]);

    let interactive = prompt_at(&dir.0);
    let headless = headless_prompt_at(&dir.0, &print);

    assert!(
        !interactive.contains("Do not ask the user"),
        "the interactive prompt says nothing it did not before: {interactive}"
    );
    assert!(
        !interactive.contains(HEADLESS_SYSTEM_PROMPT),
        "not one line of the rules reaches a REPL: {interactive}"
    );
    assert!(
        headless.contains(HEADLESS_SYSTEM_PROMPT),
        "the rules are in the prompt: {headless}"
    );
    // The rules are the only difference: drop them and the two prompts are
    // the same string, so nothing else shifted around them.
    let stripped = headless.replace(&format!("\n\n{HEADLESS_SYSTEM_PROMPT}"), "");
    assert_eq!(
        stripped, interactive,
        "the headless prompt is the interactive one plus the rules"
    );
    // The REPL's own arguments get no rules even when the helper is told
    // this is a headless run: the decision is the caller's, and the REPL
    // asks for `false`.
    assert!(
        !build_system_prompt(&repl, &dir.0, &[], &[], PermissionMode::Ask, false)
            .0
            .contains(HEADLESS_SYSTEM_PROMPT)
    );
}

/// Every rule a headless run needs is in there, including the early draft
/// and the final file check (issue #15, item 3).
#[test]
fn the_headless_rules_say_what_a_deaf_run_needs() {
    let required = [
        // Nobody answers.
        "Do not ask the user anything",
        // Constraints before polish.
        "Satisfy what the task states first",
        // Impossible is a last resort, with the attempts named.
        "Report something as impossible only after",
        // A check is only a check when it ran.
        "Never claim a check passed unless you ran it",
        // Two identical failures means change approach.
        "After two identical failures",
        // No heredocs.
        "Prefer edit_file",
        // A draft as soon as something runs.
        "write a draft into it as soon as something runs",
        // Every required file exists before stopping.
        "check that every required file exists",
    ];
    for phrase in required {
        assert!(
            HEADLESS_SYSTEM_PROMPT.contains(phrase),
            "the headless rules must say {phrase:?}"
        );
    }
}

/// The wording is only useful if the prompt it lands in keeps the model from
/// stopping to ask, so the block says how a finished run reports a check it
/// did not run.
#[test]
fn the_headless_rules_say_how_to_report_a_skipped_check() {
    assert!(HEADLESS_SYSTEM_PROMPT.contains("not run"));
    assert!(HEADLESS_SYSTEM_PROMPT.contains("heredoc"));
}

// -----------------------------------------------------------------
// The platform, the shell, and what to scan with
// -----------------------------------------------------------------

/// The prompt says which platform this run is on and which shell `shell` will
/// start there — the build's own, not both with a warning, and not the platform's
/// guess where the platform has two.
#[test]
fn the_prompt_names_the_shell_this_build_runs() {
    let dir = TempDir::new("shell");
    let prompt = prompt_at(&dir.0);

    assert!(
        prompt.contains(&format!("Platform: {}", std::env::consts::OS)),
        "the platform is named: {prompt}"
    );
    let chosen = aivora_tools::shell_kind();
    assert!(
        prompt.contains(chosen.name()),
        "the shell the tool starts is the one named: {prompt}"
    );
    if chosen == aivora_tools::ShellKind::PosixSh {
        assert!(prompt.contains("`sh -c`"), "{prompt}");
        assert!(
            !prompt.contains("PowerShell"),
            "a Unix session must not be told to write PowerShell: {prompt}"
        );
    } else {
        assert!(
            prompt.contains("$env:"),
            "PowerShell's own variable syntax is the example: {prompt}"
        );
        assert!(
            prompt.contains("cmd.exe"),
            "and the shell it is not is named: {prompt}"
        );
    }
}

/// The `&&` rule is the chosen shell's, not the platform's: the same Windows
/// build says `&&` chains two commands where it runs PowerShell 7 and says it
/// does not where it runs the 5.1, because the answer comes from the one place
/// that decides which program is started.
#[test]
fn the_and_and_rule_is_the_one_the_chosen_shell_reads() {
    let dir = TempDir::new("chaining");
    let prompt = prompt_at(&dir.0);
    let chosen = aivora_tools::shell_kind();

    match chosen {
        aivora_tools::ShellKind::PowerShell7 => {
            assert!(
                prompt.contains("`&&` and `||` chain two commands"),
                "the 7 reads them, so the prompt allows them: {prompt}"
            );
            assert!(!prompt.contains("no `&&`"), "{prompt}");
        }
        aivora_tools::ShellKind::WindowsPowerShell51 => {
            assert!(
                prompt.contains("no `&&`"),
                "the 5.1 cannot parse them, and the prompt says so: {prompt}"
            );
            assert!(
                prompt.contains("two statements are separated with `;`"),
                "and says what to write instead: {prompt}"
            );
            assert!(
                !prompt.contains("`&&` and `||` chain two commands"),
                "a rule the shell does not read must not be there: {prompt}"
            );
        }
        aivora_tools::ShellKind::PosixSh => {
            assert!(
                prompt.contains("`;` or `&&` separates two statements"),
                "sh reads both: {prompt}"
            );
            assert!(!prompt.contains("PowerShell"), "{prompt}");
        }
    }

    // Whichever shell this is, the claim and the choice agree: the prompt
    // promises `&&` exactly where the shell it names reads it.
    assert_eq!(
        prompt.contains("`&&` and `||` chain two commands"),
        chosen.chains_with_and_or() && chosen != aivora_tools::ShellKind::PosixSh,
        "the prompt and the spawn are one decision: {prompt}"
    );
}

/// Scanning, counting and reading are the file tools' job, and a scratch script
/// left in the working tree is not how to do it. Both are stated, with the
/// system TEMP directory as the way out for the case that genuinely needs one.
#[test]
fn the_prompt_sends_scanning_to_the_tools_and_keeps_scripts_out_of_the_project() {
    let dir = TempDir::new("scanning");
    let prompt = prompt_at(&dir.0);

    for tool in ["find_files", "list_dir", "search_text", "read_lines"] {
        assert!(
            prompt.contains(tool),
            "{tool} is the tool named for scanning and reading: {prompt}"
        );
    }
    assert!(
        prompt.contains("Do not leave a script in the project"),
        "the ban is stated: {prompt}"
    );
    assert!(
        prompt.contains("TEMP") && prompt.contains("delete it"),
        "and the way out is the system temp directory, cleaned up: {prompt}"
    );
}

/// A plan goes in the todo list, and a one-answer question does not: the rule is
/// one section of every prompt, because `update_todos` is in the reduced tool set
/// as much as in the full one — a run told to keep a checklist it was never
/// offered would be obeying an instruction it cannot.
#[test]
fn the_prompt_says_where_a_plan_goes_and_when_not_to_write_one() {
    let dir = TempDir::new("plan");
    let interactive = prompt_at(&dir.0);
    assert!(
        interactive.contains(PLAN_SYSTEM_PROMPT),
        "the rule is in the prompt: {interactive}"
    );
    assert!(
        interactive.contains("update_todos"),
        "and names the tool that holds it: {interactive}"
    );
    assert!(
        interactive.contains("answer it without a list"),
        "the short question is excused in as many words: {interactive}"
    );

    // The posture that ends in a plan says how the plan is built, and it is the
    // same rule under a stronger name.
    let args = Args::parse_from(["aivora", "--no-context-files"]);
    let plan = build_system_prompt(&args, &dir.0, &[], &[], PermissionMode::Plan, false).0;
    assert!(plan.contains(PLAN_SYSTEM_PROMPT), "{plan}");
    assert!(plan.contains("Plan mode is on"), "{plan}");
    assert!(
        plan.contains("Record those steps in update_todos"),
        "{plan}"
    );

    // A headless run carries it too: a batch job of several steps has the same
    // reader waiting for the same list.
    let print = Args::parse_from(["aivora", "--no-context-files", "--print", "go"]);
    let headless = headless_prompt_at(&dir.0, &print);
    assert!(headless.contains(PLAN_SYSTEM_PROMPT), "{headless}");
}
