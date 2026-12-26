use super::*;

/// A lap names its step and both numbers, so two runs of the same command
/// can be compared line by line.
#[test]
fn a_startup_lap_names_its_step_and_both_numbers() {
    // Given a trace that started a moment ago and a step that took 2 ms.
    let mut trace = StartupTrace::new();
    let started = trace.start;
    let now = started + std::time::Duration::from_millis(2);

    // When the lap is rendered.
    let line = trace.line("skills discovered", now);

    // Then it carries the step, the step's own time and the running total,
    // in the same shape for every lap.
    assert!(line.starts_with("debug: startup "), "{line}");
    assert!(line.contains("2.00 ms"), "{line}");
    assert!(line.contains("(total "), "{line}");
    assert!(line.ends_with(" skills discovered"), "{line}");

    // And a lap that is taken resets the step clock, so the next line
    // measures only what came after this one.
    trace.enabled = false;
    trace.lap("quiet");
    assert!(trace.at >= started);
}

/// Every advertised command reaches the popup, and a skill carries the
/// label of the directory it was found under.
#[test]
fn the_palette_lists_every_command_and_labels_each_skill() {
    let cwd = std::path::Path::new("/tmp/aivora-project");
    // The paths come from the same roots discovery walks, so the test
    // exercises the label the real run would give them.
    let roots = aivora_config::skill_dirs(cwd);
    let personal = roots.len().saturating_sub(2);
    let skills = vec![
        Skill {
            name: "rust-review".into(),
            description: "review a diff".into(),
            path: roots[personal].join("rust-review/SKILL.md"),
            disable_model_invocation: false,
        },
        Skill {
            name: "commit".into(),
            description: "write a commit".into(),
            path: roots[0].join("commit/SKILL.md"),
            disable_model_invocation: false,
        },
    ];

    let items = palette_items(&skills, cwd, Lang::En);

    for command in aivora_tui::commands::COMMANDS {
        assert!(
            items.iter().any(|item| item.name == command.name
                && item.source == aivora_tui::palette::Source::Builtin),
            "{} is advertised but not listed",
            command.name
        );
    }
    let project = items
        .iter()
        .find(|item| item.name == "rust-review")
        .expect("the project skill is listed");
    assert_eq!(project.source, aivora_tui::palette::Source::Project);
    assert_eq!(project.summary, "review a diff");
    let user = items
        .iter()
        .find(|item| item.name == "commit")
        .expect("the user skill is listed");
    assert_eq!(user.source, aivora_tui::palette::Source::User);
}

/// A slash command typed during a turn is held with a reason, not run: the
/// agent is busy, and the TUI's busy state belongs to the running turn.
#[test]
fn a_slash_command_waits_while_a_turn_runs() {
    let line = slash_while_busy("model agnes-3.0-flash", Lang::Vi);
    assert!(line.starts_with("/model:"), "{line}");
    assert!(line.contains("lượt đang chạy"), "{line}");
    assert!(
        line.contains("chèn vào lượt"),
        "it says how to reach the turn instead: {line}"
    );
    // And the same sentence in English, which is what a default run reads.
    let english = slash_while_busy("model agnes-3.0-flash", Lang::En);
    assert!(english.starts_with("/model:"), "{english}");
    assert!(english.contains("a turn is running"), "{english}");
}

/// Both surfaces answer every command the shared list advertises. The list
/// is one source (`aivora_tui::commands`), so this is what keeps the two
/// matches — and the banner — in step with it.
#[test]
fn every_advertised_command_has_a_handler_in_both_surfaces() {
    for command in aivora_tui::commands::COMMANDS {
        assert!(
            REPL_COMMANDS.contains(&command.name),
            "the REPL has no arm for /{}",
            command.name
        );
        assert!(
            TUI_COMMANDS.contains(&command.name),
            "the TUI has no arm for /{}",
            command.name
        );
    }
    // And nothing is handled that the list does not advertise, so a command
    // cannot exist while the banner hides it.
    for name in REPL_COMMANDS.iter().chain(TUI_COMMANDS.iter()) {
        assert!(
            aivora_tui::commands::is_known(name),
            "/{name} is handled but never advertised"
        );
    }
}

/// `/context` reaches a handler on both surfaces, and both draw one
/// breakdown: the TUI's panel and the REPL's plain table are the same rows,
/// so neither surface can count a window its own way.
#[test]
fn the_context_command_has_a_handler_on_both_surfaces() {
    let command = aivora_tui::commands::COMMANDS
        .iter()
        .find(|command| command.name == "context")
        .expect("/context is advertised");
    assert_eq!(command.usage(), "/context", "it takes no argument");
    assert!(REPL_COMMANDS.contains(&"context"), "the REPL has no arm");
    assert!(TUI_COMMANDS.contains(&"context"), "the TUI has no arm");
    assert!(aivora_tui::commands::help(Lang::En).contains("/context"));

    // Both answer from this breakdown, and both say the same thing when
    // there is none to answer with.
    let facts = WindowFacts {
        window: Some(131_072),
        reserve: 16_384,
        system: 0,
        tools: 0,
        conversation: 0,
    };
    let breakdown = context_breakdown(facts, &[], &[], None);
    assert!(aivora_tui::context_panel::title(&breakdown, Lang::En).starts_with("Context"));
    assert!(aivora_tui::context_panel::plain(&breakdown, 40, Lang::En).len() > 1);
    let busy = context_busy(Lang::Vi);
    assert!(busy.starts_with("/context:"), "{busy}");
    assert!(context_busy(Lang::En).contains("cannot be counted yet"));
}

/// The parts are the total: the skills listing is taken out of the system
/// prompt rather than added beside it, and the threshold falls out of the
/// reserve the turn compacts at instead of a constant.
#[test]
fn the_context_breakdown_counts_each_part_once_and_marks_the_threshold() {
    let facts = WindowFacts {
        window: Some(131_072),
        reserve: 16_384,
        system: 3_000,
        tools: 4_000,
        conversation: 50_000,
    };
    let breakdown = context_breakdown(facts, &[], &[], Some(57_400));

    assert_eq!(breakdown.window, Some(131_072));
    assert_eq!(breakdown.reserve, 16_384);
    assert_eq!(breakdown.skills, 0);
    assert_eq!(breakdown.system_prompt, 3_000);
    assert_eq!(breakdown.tool_definitions, 4_000);
    assert_eq!(breakdown.conversation, 50_000);
    assert_eq!(breakdown.used(), 57_000);
    // The provider's own count is carried as it came, not recomputed.
    assert_eq!(breakdown.measured, Some(57_400));
    assert_eq!(
        aivora_tui::context_panel::threshold(&breakdown, Lang::En).as_deref(),
        Some("auto-compact at 87% ▼")
    );
}

/// A skill rides inside the system prompt, so it moves tokens from one part
/// to the other; an unresolved window has no threshold, and the plain table
/// the REPL prints says that instead of dividing by nothing.
#[test]
fn skills_leave_the_system_prompt_and_an_unknown_window_has_no_threshold() {
    let skills = vec![Skill {
        name: "commit".into(),
        description: "write a commit message".into(),
        path: PathBuf::from("/home/reader/.aivora/skills/commit/SKILL.md"),
        disable_model_invocation: false,
    }];
    let listing = format_skills_for_prompt_for(&skills, &[]);
    let listing_tokens = aivora_agent::compaction::estimate_text_tokens(&listing);
    let system = listing_tokens + 100;
    let facts = WindowFacts {
        window: Some(131_072),
        reserve: 16_384,
        system,
        tools: 0,
        conversation: 0,
    };
    let breakdown = context_breakdown(facts, &skills, &[], None);
    assert_eq!(breakdown.skills, listing_tokens);
    assert_eq!(breakdown.system_prompt + breakdown.skills, system);
    // No provider spoke, so there is nothing measured to pass off as one.
    assert_eq!(breakdown.measured, None);

    let unknown = context_breakdown(
        WindowFacts {
            window: None,
            reserve: 16_384,
            system: 0,
            tools: 0,
            conversation: 10,
        },
        &[],
        &[],
        None,
    );
    assert_eq!(
        aivora_tui::context_panel::threshold(&unknown, Lang::En),
        None
    );
    let rows = aivora_tui::context_panel::plain(&unknown, 40, Lang::En);
    assert!(rows[0].contains("window unknown"), "{rows:?}");
    // And the same panel in Vietnamese: the words a reader who chose it reads.
    let rows = aivora_tui::context_panel::plain(&unknown, 40, Lang::Vi);
    assert!(rows[0].contains("chưa rõ context window"), "{rows:?}");
}

// -----------------------------------------------------------------
// The posture: one vocabulary for the flag, the config file, the
// composer's label and the binary's own answer.
// -----------------------------------------------------------------

/// Every posture round-trips through the gate's type and through its own
/// word, `plan` included. The flag, the config key and the label all name a
/// mode by that word, so a word the binary cannot read back is a posture
/// nobody can ask for.
#[test]
fn every_posture_round_trips_through_its_word_and_the_gate() {
    let all = [
        PermissionMode::ReadOnly,
        PermissionMode::Ask,
        PermissionMode::AcceptEdits,
        PermissionMode::FullAccess,
        PermissionMode::Plan,
    ];
    for mode in all {
        assert_eq!(PermissionMode::from_gate(mode.to_gate()), mode);
        assert_eq!(PermissionMode::from_word(mode.as_str()), Some(mode));
        // The gate spells its modes the same way, which is what lets the
        // answer be a word rather than an enum the surface would have to
        // link a gate to read.
        assert_eq!(mode.to_gate().as_str(), mode.as_str());
    }
    // The five words, in full: a rename here is a rename of the flag.
    assert_eq!(
        all.map(|mode| mode.as_str()),
        ["read-only", "ask", "accept-edits", "full-access", "plan"]
    );
    // A surface may send what it drew, padded; a word nobody knows is not a
    // posture at all.
    assert_eq!(
        PermissionMode::from_word(" plan "),
        Some(PermissionMode::Plan)
    );
    assert_eq!(PermissionMode::from_word("Plan"), None);
    assert_eq!(PermissionMode::from_word("yolo"), None);
    assert_eq!(PermissionMode::from_word(""), None);
}

/// Plan mode is a sentence in the system prompt, not a flag beside it: the
/// prompt built for it says so and the prompt built for `ask` does not —
/// which is why a posture change has to rebuild the prompt to mean anything.
#[test]
fn the_plan_instruction_rides_in_the_prompt_only_in_plan_mode() {
    let dir = TempDir::new("plan-prompt");
    let args = Args::parse_from(["aivora", "--no-context-files"]);
    let plan = build_system_prompt(&args, &dir.0, &[], &[], PermissionMode::Plan, false).0;
    let ask = build_system_prompt(&args, &dir.0, &[], &[], PermissionMode::Ask, false).0;

    assert!(plan.contains("Plan mode is on"), "{plan}");
    assert!(plan.contains("step-by-step plan"), "{plan}");
    assert!(!ask.contains("Plan mode is on"), "{ask}");
    // Nothing else about the run moves: the directory the model stands in is
    // in both, so the posture is an addition and not a different prompt.
    let cwd = format!("Current working directory: {}", dir.0.display());
    assert!(plan.contains(&cwd), "{plan}");
    assert!(ask.contains(&cwd), "{ask}");
}

/// The posture the surface was told, skipping whatever came first. `None` is
/// an answer of its own: an ask that changed nothing says nothing about the
/// gate, so the label keeps the posture it had.
fn mode_sent(event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>) -> Option<String> {
    while let Ok(event) = event_rx.try_recv() {
        if let aivora_tui::UiEvent::Mode(mode) = event {
            return Some(mode);
        }
    }
    None
}

/// The one line the binary says back instead of a posture.
fn line_sent(event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>) -> Option<String> {
    while let Ok(event) = event_rx.try_recv() {
        if let aivora_tui::UiEvent::Line(line) = event {
            return Some(line);
        }
    }
    None
}

/// A word this build knows moves the gate, rebuilds the prompt that carries
/// the plan instruction, and is answered with the posture really in force;
/// a word it does not know changes nothing and says so in one line.
#[test]
fn a_posture_word_moves_the_gate_and_an_unknown_one_only_says_so() {
    let dir = TempDir::new("mode-ask");
    let mut setup = page_setup(&dir.0);
    let backend = prompt_backend(&dir.0, "no posture yet");
    let args = Args::parse_from(["aivora", "--no-context-files"]);
    let (tx, rx) = std::sync::mpsc::channel();

    assert!(
        answer_mode(&tx, &mut setup, &backend, &[], &args, "plan", Lang::Vi),
        "nothing is running, so the gate takes the word"
    );
    assert_eq!(backend.permission_mode().as_deref(), Some("plan"));
    assert_eq!(setup.mode, PermissionMode::Plan);
    // The prompt is the one the next turn sends, and it is a plan prompt.
    assert!(
        setup.system_prompt.contains("Plan mode is on"),
        "{}",
        setup.system_prompt
    );
    assert_eq!(mode_sent(&rx).as_deref(), Some("plan"));
    let line = mode_line(setup.mode, Lang::Vi);
    assert!(line.contains("plan") && line.contains("chỉ đọc"), "{line}");

    // A word nobody knows: the gate keeps its posture, the setup keeps its
    // word, and the one line is the whole answer — no `Mode` follows it.
    assert!(!answer_mode(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        "yolo",
        Lang::Vi
    ));
    assert_eq!(backend.permission_mode().as_deref(), Some("plan"));
    assert_eq!(setup.mode, PermissionMode::Plan);
    assert!(
        setup.system_prompt.contains("Plan mode is on"),
        "a word that never landed must not rebuild the prompt: {}",
        setup.system_prompt
    );
    let line = line_sent(&rx).expect("an unknown word is answered with a line");
    assert!(
        line.contains("không biết") && line.contains("yolo"),
        "{line}"
    );
    assert_eq!(mode_sent(&rx), None, "an unknown word claims no posture");
}
