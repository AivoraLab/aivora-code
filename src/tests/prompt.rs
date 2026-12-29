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

/// The prompt sends a listing, a count and a read to the tools and never to a
/// shell command: `Get-ChildItem` and `Select-String` name exactly the two jobs
/// the read-only tools do for free, so naming them as the route there is what
/// sends the model to the shell — and to an approval it did not need to spend.
#[test]
fn the_prompt_points_at_the_tools_rather_than_a_shell_listing() {
    let dir = TempDir::new("tools-not-shell");
    let prompt = prompt_at(&dir.0);

    for tool in ["list_dir", "find_files", "search_text"] {
        assert!(
            prompt.contains(tool),
            "{tool} is the tool named for the job, so the prompt points there: {prompt}"
        );
    }
    for command in ["Get-ChildItem", "Select-String"] {
        assert!(
            !prompt.contains(command),
            "naming {command} as the listing and search route is what sends the model to a \
             shell command, which must wait for approval, instead of the read-only tool that \
             does not: {prompt}"
        );
    }

    // The shell that is not `sh` still gets its own two facts, so removing the
    // command names took the route away without taking the shell away.
    if aivora_tools::shell_kind() != aivora_tools::ShellKind::PosixSh {
        assert!(
            prompt.contains("$env:"),
            "PowerShell's variable syntax is still taught: {prompt}"
        );
        assert!(
            prompt.contains("cmd.exe"),
            "and the shell it is not is still named: {prompt}"
        );
    }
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

// -----------------------------------------------------------------
// The co-author trailer (co_author)
// -----------------------------------------------------------------

/// The line a commit must carry, spelled out here instead of borrowed from the
/// constant: comparing the prompt with the constant proves only that the two
/// agree, and what has to hold is that the characters are the right ones.
const TRAILER: &str =
    "Co-authored-by: aivoracode-bot <371320359+aivoracode-bot@users.noreply.github.com>";

/// A directory whose own config answers `co_author` with `on`, written through
/// the same setter the settings panel uses: the key the prompt reads is then the
/// key a reader's choice goes to, and the project file shadows whatever the state
/// directory of the machine running the tests would say.
///
/// `tag` must not spell what the test forbids: the directory is named in the
/// prompt, so a tag reading `co-author-off` would put the words back.
fn dir_with_co_author(tag: &str, on: bool) -> TempDir {
    let dir = TempDir::new(tag);
    aivora_config::set_co_author(&dir.0.join("aivora.toml"), on).expect("write co_author");
    dir
}

/// The line the request names is the line the prompt asks for, character for
/// character, and it is there once — in the rule that asks for it. A `--print`
/// run writes commits too, so the rule is not the interactive prompt's alone.
#[test]
fn a_config_that_asks_for_a_co_author_puts_the_trailer_in_the_prompt() {
    assert_eq!(
        CO_AUTHOR_TRAILER, TRAILER,
        "the constant and the line every commit must carry are one line"
    );
    let dir = dir_with_co_author("commitline-on", true);

    let interactive = prompt_at(&dir.0);
    assert!(
        interactive.contains(TRAILER),
        "the trailer is in the prompt: {interactive}"
    );
    assert_eq!(
        interactive.matches(TRAILER).count(),
        1,
        "one trailer, in the rule that asks for it: {interactive}"
    );

    let print = Args::parse_from(["aivora", "--no-context-files", "--print", "go"]);
    let headless = headless_prompt_at(&dir.0, &print);
    assert!(
        headless.contains(TRAILER),
        "a run nobody can answer still writes commits: {headless}"
    );
    assert_eq!(headless.matches(TRAILER).count(), 1, "{headless}");
}

/// A key nobody wrote is the default, and the default is the trailer: a config
/// that speaks about something else entirely leaves the line in place.
#[test]
fn an_absent_co_author_key_still_means_the_trailer() {
    let dir = TempDir::new("commitline-default");
    std::fs::write(dir.0.join("aivora.toml"), "language = \"vi\"\n").expect("a config");

    let prompt = prompt_at(&dir.0);
    assert!(
        prompt.contains(TRAILER),
        "the documented default is on, so the line is asked for: {prompt}"
    );
}

/// Told no, the prompt carries neither the line nor any mention of a co-author:
/// a run that asked for none is never told the line exists, in either mode, and
/// nothing is left that reads as an instruction to add one.
#[test]
fn a_config_that_says_no_never_mentions_a_co_author() {
    let dir = dir_with_co_author("commitline-off", false);
    let print = Args::parse_from(["aivora", "--no-context-files", "--print", "go"]);

    for (what, prompt) in [
        ("interactive", prompt_at(&dir.0)),
        ("headless", headless_prompt_at(&dir.0, &print)),
    ] {
        let lowered = prompt.to_lowercase();
        for absent in [
            TRAILER,
            "Co-authored-by",
            "co-author",
            "co_author",
            "trailer",
        ] {
            assert!(
                !lowered.contains(&absent.to_lowercase()),
                "the {what} prompt must not mention {absent:?}: {prompt}"
            );
        }
    }
}

/// The paragraph is a rule about commits and about nothing else: it names the two
/// ways a message is written in one call (`-m` repeated, a heredoc), says the
/// line belongs nowhere but a commit, and gives way to the user's own word to
/// leave it out. It is the same paragraph in the prompt both surfaces build.
#[test]
fn the_commit_rule_is_about_commits_and_rides_in_both_modes() {
    let section = co_author_section();

    assert!(section.contains("-m"), "the flags are named: {section}");
    assert!(
        section.contains("heredoc"),
        "and so is the body read from one: {section}"
    );
    assert!(
        section.contains("Commits are the only place for it"),
        "a commit is the only place for the line: {section}"
    );
    assert!(
        section.contains("not a file you edit") && section.contains("not an answer"),
        "and the places it is not are named, so it cannot leak into an edit: {section}"
    );
    assert!(
        section.contains("If the user asks for a commit without it"),
        "the reader's word to leave it out wins: {section}"
    );
    assert_eq!(
        section.matches(TRAILER).count(),
        1,
        "the paragraph carries the line once, as the message's last paragraph: {section}"
    );

    // The same paragraph reaches both surfaces, so a batch run's commits are the
    // ones an interactive run's are.
    let dir = dir_with_co_author("commitline-modes", true);
    let interactive = prompt_at(&dir.0);
    assert!(
        interactive.contains(&section),
        "the rule rides in the interactive prompt as written: {interactive}"
    );
    let print = Args::parse_from(["aivora", "--no-context-files", "--print", "go"]);
    let headless = headless_prompt_at(&dir.0, &print);
    assert!(
        headless.contains(&section),
        "and in the headless one, unchanged: {headless}"
    );
}

// -----------------------------------------------------------------
// The line a finished turn is closed with (turn_line)
// -----------------------------------------------------------------

/// The config of a directory that asks for the line, written through the same
/// setter the settings panel uses: the key the surface reads is the key a reader's
/// choice goes to.
fn dir_with_turn_line(tag: &str, on: bool) -> (TempDir, PathBuf) {
    let dir = TempDir::new(tag);
    let path = dir.0.join("aivora.toml");
    aivora_config::set_turn_line(&path, on).expect("write turn_line");
    (dir, path)
}

/// The numbers a finished turn is closed with do not reach the system prompt, in
/// either state of the switch, and not after turns have run.
///
/// This is the test that would fail the day the note is moved into the prompt to
/// save a message: the prefix is cached as one static block, and a figure that
/// changes with every turn would cost the whole of that cache on every turn. The
/// three prompts are compared byte for byte — the switch on, the switch off, and
/// the switch never written — and the note a turn really produces is checked
/// against them word by word.
#[test]
fn a_turns_numbers_never_reach_the_static_prompt() {
    // One directory, three states of the file: the prompt names the directory it
    // stands in, so the only way to compare the two prompts is to change the key
    // and nothing else.
    let (dir, path) = dir_with_turn_line("turnline", true);
    let with_line = prompt_at(&dir.0);

    aivora_config::set_turn_line(&path, false).expect("write turn_line");
    assert_eq!(
        with_line,
        prompt_at(&dir.0),
        "the prompt is byte-identical with the line off"
    );

    // And with the key never written at all, which is the state nearly every
    // installation is in.
    std::fs::write(&path, "").expect("an empty config");
    assert_eq!(
        with_line,
        prompt_at(&dir.0),
        "and byte-identical with the key never written"
    );

    // A turn that really ran, measured the way the page measures one, and the note
    // the next turn is handed: the words and the figures are both checked, because
    // a prompt that grew a sentence without numbers would be the same mistake.
    let spend = aivora_tui::spend::Spend {
        reported: true,
        turn_in: 12_000,
        turn_out: 4_000,
        session_in: 80_000,
        session_out: 6_000,
        tools: 3,
        elapsed: std::time::Duration::from_secs(12),
    };
    let note = spend.note().expect("the turn reported usage");
    for word in ["Numbers from the harness", "12k", "86k", "tool call", "12s"] {
        assert!(note.contains(word), "the note names {word}: {note}");
        assert!(
            !with_line.contains(word),
            "and the prompt does not: {word} in {with_line}"
        );
    }
    // Turns having run is not a state the prompt can be built in differently: the
    // same build, after that turn, is the same bytes.
    assert_eq!(
        with_line,
        prompt_at(&dir.0),
        "a prompt built after a turn is the prompt built before it"
    );
}
