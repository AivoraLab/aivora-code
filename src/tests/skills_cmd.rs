use super::*;

/// The rows the panel was just sent, skipping whatever else came first.
fn skills_sent(
    event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>,
) -> Vec<skills_panel::Skill> {
    loop {
        match event_rx.try_recv().expect("the panel is sent its rows") {
            aivora_tui::UiEvent::Skills { skills } => return skills,
            _ => continue,
        }
    }
}

/// The one line the binary says back, after the list that goes with it.
fn note_sent(event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>) -> Option<String> {
    loop {
        match event_rx.try_recv().expect("the panel is sent its note") {
            aivora_tui::UiEvent::SkillsApplied { note } => return note,
            _ => continue,
        }
    }
}

/// One discovered skill becomes one row: the name it is switched by, the root
/// it came from in a word, the description the dock previews, what its line
/// costs and the switch it was given.
///
/// The root is the palette's word — `project` — even though the row the config
/// crate hands over says `repo`: one place, one name.
#[test]
fn a_discovered_skill_becomes_the_row_the_panel_draws() {
    isolate_state();
    let cwd = Path::new("/tmp/aivora-project");
    let roots = aivora_config::skill_dirs(cwd);
    let personal = roots.len().saturating_sub(2);
    let skills = vec![
        discovered("rust-review", "review a diff", &roots[personal]),
        discovered("commit", "write a commit", &roots[0]),
    ];

    let rows = skill_rows(cwd, &skills, &["commit".to_string()]);
    assert_eq!(
        rows[0].source, "repo",
        "the config's own word is untouched: {rows:?}"
    );
    let panel: Vec<skills_panel::Skill> = rows.into_iter().map(panel_skill).collect();

    assert_eq!(panel.len(), 2, "{panel:?}");
    assert_eq!(panel[0].name, "rust-review");
    assert_eq!(panel[0].source, "project", "a root inside the project");
    assert_eq!(
        panel[0].description, "review a diff",
        "the dock previews the file's own words: {panel:?}"
    );
    assert!(panel[0].enabled);
    assert!(panel[0].tokens > 0, "a line costs something: {panel:?}");
    assert_eq!(panel[1].name, "commit");
    assert_eq!(panel[1].source, "global", "a root outside it");
    assert_eq!(panel[1].description, "write a commit");
    assert!(!panel[1].enabled, "the switch reached the row");
}

/// The prompt reads one list, and both switches have their say in it: a pack
/// the file keeps on can be put away for this run, and one the file switched
/// off can be turned back on for it.
#[test]
fn the_config_and_the_session_switches_join_both_ways() {
    let cfg = AivoraConfig {
        disabled_skills: vec!["off-in-file".to_string()],
        ..AivoraConfig::default()
    };
    let mut session = BTreeMap::new();
    assert_eq!(
        disabled_names(&cfg, &session),
        vec!["off-in-file".to_string()],
        "the file alone"
    );

    session.insert("pack".to_string(), false);
    assert_eq!(
        disabled_names(&cfg, &session),
        vec!["off-in-file".to_string(), "pack".to_string()],
        "off for this run only"
    );

    session.insert("off-in-file".to_string(), true);
    assert_eq!(
        disabled_names(&cfg, &session),
        vec!["pack".to_string()],
        "the session's word wins for a pack the file switched off"
    );

    session.insert("pack".to_string(), true);
    assert!(
        disabled_names(&cfg, &session).is_empty(),
        "nothing is off any more"
    );
}

/// `s` keeps the decision for this session and leaves the file alone;
/// `Enter` writes it down through the atomic edit, and the config the panel
/// re-reads is the file's own.
#[test]
fn a_saved_switch_writes_the_file_and_a_session_switch_does_not() {
    let dir = TempDir::new("skills-switch");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, "model = \"m1\"\n").expect("a config");
    let before = std::fs::read_to_string(&path).expect("read");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    let roots = aivora_config::skill_dirs(&dir.0);
    let skills = vec![
        discovered("graphify", "a knowledge graph of a repository", &roots[0]),
        discovered("commit", "write a commit", &roots[1]),
    ];
    let args = Args::parse_from(["aivora", "--no-context-files"]);
    let (tx, rx) = std::sync::mpsc::channel();
    // The session is running with a prompt of its own, so a switch that only
    // reached the *next* session would leave this one answering from the
    // catalog it started with.
    let backend = prompt_backend(&dir.0, "skills: graphify and commit");

    answer_skills(
        &tx,
        &mut setup,
        &backend,
        &skills,
        &args,
        aivora_tui::UiRequest::SetSkill {
            name: "graphify".into(),
            on: false,
            save: false,
        },
    );

    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a session switch wrote the file"
    );
    assert_eq!(
        setup.session_skills.lock().unwrap().get("graphify"),
        Some(&false),
        "the switch is the session's"
    );
    // The prompt the turn after this one sends is the rebuilt one, not the
    // one the session started with — and the runtime takes it at the head of
    // the running history, which is what makes the two the same prompt. The
    // runtime's own tests cover what it does with the head; here it is enough
    // that the call reaches a backend that still holds one.
    assert_ne!(
        setup.system_prompt, "skills: graphify and commit",
        "the prompt was not built again"
    );
    assert!(
        backend.set_system_prompt(&setup.system_prompt),
        "the running session has no system head to rewrite"
    );
    let rows = skills_sent(&rx);
    assert!(
        !rows[0].enabled,
        "the list the panel draws follows the switch: {rows:?}"
    );
    assert!(
        note_sent(&rx).is_some_and(|note| note.contains("this session only")),
        "the note says which half it wrote"
    );

    answer_skills(
        &tx,
        &mut setup,
        &backend,
        &skills,
        &args,
        aivora_tui::UiRequest::SetSkill {
            name: "graphify".into(),
            on: false,
            save: true,
        },
    );

    let text = std::fs::read_to_string(&path).expect("read");
    assert!(text.contains("disabled_skills"), "{text}");
    assert!(text.contains("graphify"), "{text}");
    assert!(
        !setup
            .session_skills
            .lock()
            .unwrap()
            .contains_key("graphify"),
        "the file has the last word, so the session's own is spent"
    );
    assert!(
        setup
            .cfg
            .disabled_skills
            .iter()
            .any(|name| name == "graphify"),
        "the config was read back from the file: {:?}",
        setup.cfg.disabled_skills
    );
    let rows = skills_sent(&rx);
    assert!(!rows[0].enabled, "and the row is still off: {rows:?}");
    assert!(rows[1].enabled, "the other row never moved: {rows:?}");
}

/// Switching a skill off takes its line out of the prompt, and the
/// `/context` reading counts the catalog that is really being sent: the
/// skills line shrinks by the row's own tokens.
#[test]
fn switching_a_skill_off_shortens_the_prompt_and_the_context_reading() {
    isolate_state();
    let cwd = Path::new("/tmp/aivora-project");
    let roots = aivora_config::skill_dirs(cwd);
    let skills = vec![
        discovered("graphify", "turn a repository into a graph", &roots[0]),
        discovered("archify", "draw the architecture of a system", &roots[1]),
    ];
    let off = vec!["graphify".to_string()];

    let all = format_skills_for_prompt_for(&skills, &[]);
    let some = format_skills_for_prompt_for(&skills, &off);
    assert!(some.chars().count() < all.chars().count(), "{some}");
    assert!(!some.contains("graphify"), "{some}");
    assert!(some.contains("archify"), "{some}");

    let tokens = |text: &str| aivora_agent::compaction::estimate_text_tokens(text);
    let facts = |system: u64| WindowFacts {
        window: Some(200_000),
        reserve: 16_384,
        system,
        tools: 0,
        conversation: 10,
    };
    let before = context_breakdown(facts(tokens(&all)), &skills, &[], None);
    // The prompt the session opens next with: the same panel, one line less.
    let after = context_breakdown(facts(tokens(&some)), &skills, &off, None);
    assert!(
        after.skills < before.skills,
        "the catalog costs less: {} vs {}",
        after.skills,
        before.skills
    );
    assert!(
        after.system_prompt + after.skills < before.system_prompt + before.skills,
        "and the prompt itself is shorter"
    );

    // The head a running session already sent is not rewritten under it, so
    // the same count is split differently: the skills line still drops by the
    // row's tokens, which is the number the row and the title both show.
    let same = context_breakdown(facts(tokens(&all)), &skills, &off, None);
    assert_eq!(
        same.system_prompt + same.skills,
        before.system_prompt + before.skills,
        "one head, one total"
    );
    // The skills line is the catalog's own count, so the difference is what
    // the listing lost — the row plus whatever else went with it.
    assert_eq!(
        before.skills,
        tokens(&all),
        "the skills line is the listing"
    );
    assert_eq!(same.skills, tokens(&some));
    assert!(
        same.skills < before.skills,
        "{} vs {}",
        same.skills,
        before.skills
    );
}

/// `/skills` on a terminal without the panel: the same rows, the same marks,
/// one line each.
#[test]
fn the_plain_listing_carries_the_mark_the_name_and_the_cost() {
    isolate_state();
    let cwd = Path::new("/tmp/aivora-project");
    let roots = aivora_config::skill_dirs(cwd);
    let skills = vec![
        discovered("graphify", "a knowledge graph", &roots[0]),
        discovered("commit", "write a commit", &roots[1]),
    ];
    let listing = skills_listing(cwd, &skills, &["commit".to_string()]);
    let lines: Vec<&str> = listing.lines().collect();
    assert_eq!(lines.len(), 2, "{listing}");
    assert!(lines[0].starts_with("● graphify "), "{listing}");
    assert!(lines[0].ends_with(" tok"), "{listing}");
    assert!(lines[1].starts_with("○ commit "), "{listing}");
    assert_eq!(skills_listing(cwd, &[], &[]), "no skills discovered");
}
