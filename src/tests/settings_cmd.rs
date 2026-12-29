use super::*;
use aivora_tui::settings_panel;

/// What one answer from the binary said, gathered from the events it sent: the four
/// values the panel draws, the one line about a change that did not land, and the two
/// events a change to the language or to the gate's posture adds.
#[derive(Default)]
struct Answer {
    /// Whether a `SettingsApplied` arrived at all, so "no note" is told apart from
    /// "nothing was answered".
    applied: bool,
    values: Option<settings_panel::Settings>,
    note: Option<String>,
    language: Option<Lang>,
    mode: Option<String>,
}

/// Everything the binary sent back, in whatever order it sent it.
fn answer(event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>) -> Answer {
    let mut out = Answer::default();
    while let Ok(event) = event_rx.try_recv() {
        match event {
            aivora_tui::UiEvent::Settings { values } => out.values = Some(values),
            aivora_tui::UiEvent::SettingsApplied { note } => {
                out.applied = true;
                out.note = note;
            }
            aivora_tui::UiEvent::Language(lang) => out.language = Some(lang),
            aivora_tui::UiEvent::Mode(mode) => out.mode = Some(mode),
            _ => {}
        }
    }
    out
}

/// The words the panel's two switches are drawn with, spelled here instead of borrowed
/// from the table: a test that compared the table with itself would prove nothing.
const ON: &str = "on";
const OFF: &str = "off";

/// A config on disk and the setup that reads it: the directory is the test's own, so
/// the write a change makes lands there and nowhere else.
fn written_setup(dir: &Path, text: &str) -> SessionSetup {
    std::fs::write(dir.join("aivora.toml"), text).expect("a config");
    let mut setup = page_setup(dir);
    setup.cfg = AivoraConfig::load_from(dir).expect("the config parses");
    setup
}

/// The config a test starts from: two of the four keys set away from their defaults,
/// and the gate's posture written down.
const STARTING_POINT: &str = "model = \"m1\"\n\
                              language = \"vi\"\n\
                              auto_update = false\n\
                              co_author = false\n\
                              \n\
                              [permissions]\n\
                              mode = \"plan\"\n";

/// The config as the file holds it, read back through the crate that wrote it.
fn read(dir: &Path) -> AivoraConfig {
    AivoraConfig::load_from(dir).expect("the config still parses")
}

/// A backend over a conversation with no system prompt at its head, so a prompt this
/// session is handed is refused: the one refusal a test can produce on demand, and the
/// same one a running turn gives.
fn refusing_backend(cwd: &Path) -> InProcessBackend {
    let store = Arc::new(Mutex::new(
        SessionStore::open(&cwd.join("sessions.db")).expect("a session store"),
    ));
    let provider = OpenAiCompatibleProvider::new("http://127.0.0.1:1/v1", "sk-test", "m1");
    let agent = Agent::new(provider, None);
    let recorder = Recorder::new("s-settings".to_string(), 0, store.clone(), None);
    InProcessBackend::new(
        "s-settings".to_string(),
        cwd.to_path_buf(),
        store,
        agent,
        Vec::new(),
        recorder,
        Vec::new(),
        Arc::new(Mutex::new(Vec::new())),
    )
}

/// The five rows are the file's and the gate's: the language and the three switches as
/// the config crate resolves them, and the posture the session is really in. The five
/// words the panel walks are the config crate's own, in its own order.
#[test]
fn the_five_rows_are_the_file_and_the_gate() {
    assert_eq!(
        settings_panel::MODES,
        aivora_config::PERMISSION_MODES,
        "the ring the surface walks is the list the config writes"
    );

    let dir = TempDir::new("settings-rows");
    let setup = written_setup(&dir.0, STARTING_POINT);
    let values = panel_settings(&setup.cfg, PermissionMode::Plan);
    assert_eq!(values.language, Lang::Vi, "the file's language");
    assert!(!values.auto_update, "the file's update switch");
    assert!(!values.co_author, "the file's trailer switch");
    assert!(
        values.turn_line,
        "and the line a turn closes with, which the file never mentions"
    );
    assert_eq!(values.mode, "plan", "and the posture the gate is in");

    // An installation that configured nothing holds the documented defaults.
    let empty = AivoraConfig::default();
    let values = panel_settings(&empty, PermissionMode::Ask);
    assert_eq!(values.language, Lang::En);
    assert!(
        values.auto_update,
        "a run looks for a release unless told not to"
    );
    assert!(values.co_author, "and a commit carries the trailer");
    assert!(values.turn_line, "and a turn is closed with what it cost");
    assert_eq!(values.mode, "ask");
}

/// A language row writes the key, tells the surface to draw in the new language, and
/// answers with the four values the file now holds: the one step `/lang` takes.
#[test]
fn a_language_row_writes_the_key_and_tells_the_surface() {
    let dir = TempDir::new("settings-language");
    let mut setup = written_setup(&dir.0, STARTING_POINT);
    let backend = prompt_backend(&dir.0, "prompt");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora", "--no-context-files"]);

    let waiting = answer_settings(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        aivora_tui::UiRequest::SetSetting {
            key: "language".to_string(),
            value: "en".to_string(),
        },
    );
    assert!(waiting.is_none(), "no posture was asked for");
    let said = answer(&rx);
    assert!(said.applied, "the panel is told the change was answered");
    assert!(said.note.is_none(), "and a change that landed says nothing");
    assert_eq!(
        said.language,
        Some(Lang::En),
        "the surface is told to redraw"
    );
    assert_eq!(
        said.values.map(|values| values.language),
        Some(Lang::En),
        "and the row reads back the file's own word"
    );
    assert_eq!(
        read(&dir.0).language(),
        aivora_config::Language::En,
        "`language` is written"
    );
    // The copy this process carries moved with the file, so the next note is written
    // in the language the dock is now drawn in.
    assert_eq!(setup.cfg.language(), aivora_config::Language::En);
}

/// The two switches write their own keys and nothing else: one row of the panel is one
/// key in the file.
#[test]
fn a_switch_row_writes_its_own_key() {
    let dir = TempDir::new("settings-switches");
    let mut setup = written_setup(&dir.0, STARTING_POINT);
    let backend = prompt_backend(&dir.0, "prompt");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora", "--no-context-files"]);

    answer_settings(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        aivora_tui::UiRequest::SetSetting {
            key: "auto_update".to_string(),
            value: ON.to_string(),
        },
    );
    let said = answer(&rx);
    assert!(said.note.is_none(), "the write landed");
    assert_eq!(
        said.values.map(|values| values.auto_update),
        Some(true),
        "the row reads the file back"
    );
    let cfg = read(&dir.0);
    assert!(cfg.auto_update(), "`auto_update` is written");
    assert!(!cfg.co_author(), "and the other switch was not touched");
}

/// The commit trailer rides in the system prompt, so the co-author row writes the key
/// and builds the prompt again from that same file: the next turn's request carries the
/// switch the reader moved.
#[test]
fn the_co_author_row_rebuilds_the_prompt() {
    let dir = TempDir::new("settings-co-author");
    let mut setup = written_setup(&dir.0, STARTING_POINT);
    let backend = prompt_backend(&dir.0, "prompt");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora", "--no-context-files"]);
    // The file says no trailer, so the prompt that was built from it says none.
    assert!(
        !setup.system_prompt.contains(CO_AUTHOR_TRAILER),
        "the run opened without the trailer"
    );

    answer_settings(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        aivora_tui::UiRequest::SetSetting {
            key: "co_author".to_string(),
            value: ON.to_string(),
        },
    );
    let said = answer(&rx);
    assert!(said.note.is_none(), "the write landed");
    assert_eq!(
        said.values.map(|values| values.co_author),
        Some(true),
        "the row reads the file back"
    );
    assert!(read(&dir.0).co_author(), "`co_author` is written");
    // The prompt is the session's from now on, and it carries the rule the switch asks
    // for — exactly once, in the one place a commit is described.
    assert!(
        setup.system_prompt.contains(CO_AUTHOR_TRAILER),
        "the rebuilt prompt asks for the trailer"
    );
    assert_eq!(
        setup.system_prompt.matches(CO_AUTHOR_TRAILER).count(),
        1,
        "one trailer, in the rule that asks for it"
    );
    assert!(
        setup.pending_system_prompt.is_none(),
        "no turn was running, so nothing waits"
    );

    // And back: the switch off takes the rule out of the prompt again.
    answer_settings(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        aivora_tui::UiRequest::SetSetting {
            key: "co_author".to_string(),
            value: OFF.to_string(),
        },
    );
    assert!(
        !setup.system_prompt.contains(CO_AUTHOR_TRAILER),
        "a prompt with the trailer switched off does not mention it"
    );
}

/// A session that refuses the prompt keeps it rather than dropping it: the switch the
/// reader moved has to reach the next turn, and `flush_pending_prompt` is what hands it
/// over when the turn that owns the history ends.
#[test]
fn a_prompt_the_session_refuses_is_kept_for_the_next_turn() {
    let dir = TempDir::new("settings-pending");
    let mut setup = written_setup(&dir.0, STARTING_POINT);
    // A conversation with no system prompt at its head is the refusal a test can
    // produce: the runtime will not reshape a history this call did not build, which is
    // the same answer it gives while a turn runs.
    let backend = refusing_backend(&dir.0);
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora", "--no-context-files"]);

    answer_settings(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        aivora_tui::UiRequest::SetSetting {
            key: "co_author".to_string(),
            value: ON.to_string(),
        },
    );
    let said = answer(&rx);
    assert!(said.note.is_none(), "the config file was still written");
    assert!(read(&dir.0).co_author(), "`co_author` is written");
    let waiting = setup
        .pending_system_prompt
        .as_ref()
        .expect("the prompt waits rather than being dropped");
    assert!(
        waiting.contains(CO_AUTHOR_TRAILER),
        "and what waits is the prompt the switch asked for"
    );
}

/// The turn-line row writes `turn_line` and stops there: the surface reads the key it is
/// handed each frame and the note the model gets is read from the file at the end of a
/// turn, so nothing about the prompt moves — which is the whole point of the note going
/// into the conversation rather than into the cached prefix.
#[test]
fn the_turn_line_row_writes_the_key_and_leaves_the_prompt_alone() {
    let dir = TempDir::new("settings-turn-line");
    let mut setup = written_setup(&dir.0, STARTING_POINT);
    let backend = prompt_backend(&dir.0, "prompt");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora", "--no-context-files"]);
    // The file never mentions the key, so the row opens on the default.
    assert!(setup.cfg.turn_line(), "the line is on unless asked off");
    let before = setup.system_prompt.clone();

    answer_settings(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        aivora_tui::UiRequest::SetSetting {
            key: "turn_line".to_string(),
            value: OFF.to_string(),
        },
    );
    let said = answer(&rx);
    assert!(said.note.is_none(), "the write landed");
    assert_eq!(
        said.values.map(|values| values.turn_line),
        Some(false),
        "the row reads the file back"
    );
    assert!(!read(&dir.0).turn_line(), "`turn_line` is written");
    assert!(
        !read(&dir.0).co_author(),
        "and the switch beside it was not touched"
    );
    assert_eq!(
        setup.system_prompt, before,
        "the prompt is byte-identical: the numbers ride in the conversation, not in it"
    );
    assert!(
        setup.pending_system_prompt.is_none(),
        "and no prompt was kept waiting either"
    );

    // And back on, which is one more write and still not a prompt.
    answer_settings(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        aivora_tui::UiRequest::SetSetting {
            key: "turn_line".to_string(),
            value: ON.to_string(),
        },
    );
    assert!(read(&dir.0).turn_line(), "`turn_line` is on again");
    assert_eq!(setup.system_prompt, before, "still the same prompt");
}

/// The posture row writes `[permissions] mode` and hands the gate the same word by the
/// door every other posture change uses: the session is moved, and the surface is told
/// what is really in force.
#[test]
fn the_permission_row_writes_the_mode_and_moves_the_gate() {
    let dir = TempDir::new("settings-mode");
    let mut setup = written_setup(&dir.0, STARTING_POINT);
    let backend = prompt_backend(&dir.0, "prompt");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora", "--no-context-files"]);

    let waiting = answer_settings(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        aivora_tui::UiRequest::SetSetting {
            key: "mode".to_string(),
            value: "full-access".to_string(),
        },
    );
    assert!(waiting.is_none(), "no turn is running, so nothing waits");
    let said = answer(&rx);
    assert!(said.note.is_none(), "the write landed");
    assert_eq!(
        said.mode.as_deref(),
        Some("full-access"),
        "the surface is told the posture in force"
    );
    assert_eq!(
        said.values.map(|values| values.mode),
        Some("full-access".to_string()),
        "and the row reads it back"
    );
    assert_eq!(setup.mode.as_str(), "full-access", "the session moved");
    assert_eq!(
        backend.permission_mode().as_deref(),
        Some("full-access"),
        "and so did the gate the next call is decided under"
    );
    let cfg = read(&dir.0);
    assert_eq!(
        cfg.permissions.mode.as_deref(),
        Some("full-access"),
        "`[permissions] mode` is written"
    );
}

/// A write the config crate refuses is said back as one line, and nothing else moves:
/// a session that claimed a value the file never took would be the one lie the panel
/// exists to prevent.
#[test]
fn a_write_that_fails_says_why_and_changes_nothing() {
    let dir = TempDir::new("settings-refused");
    let mut setup = written_setup(&dir.0, STARTING_POINT);
    // A config path that is a directory: nothing can be read from it and nothing can be
    // written over it, and the reason comes back from the config crate rather than being
    // invented here.
    let blocked = dir.0.join("blocked");
    std::fs::create_dir(&blocked).expect("a directory where a file belongs");
    setup.cfg.source_path = Some(blocked);
    let backend = prompt_backend(&dir.0, "prompt");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora", "--no-context-files"]);

    answer_settings(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        aivora_tui::UiRequest::SetSetting {
            key: "language".to_string(),
            value: "en".to_string(),
        },
    );
    let said = answer(&rx);
    let note = said.note.expect("a refusal is said back");
    assert!(note.contains("language"), "the line names the key: {note}");
    assert!(
        said.language.is_none(),
        "the surface is not told to redraw in a language nobody wrote"
    );
    assert_eq!(
        said.values.map(|values| values.language),
        Some(Lang::Vi),
        "and the row still reads the file's own word"
    );
    assert_eq!(
        setup.cfg.language(),
        aivora_config::Language::Vi,
        "the session did not move either"
    );

    // A key no row answers to changes nothing and says so.
    let refused = answer_settings(
        &tx,
        &mut setup,
        &backend,
        &[],
        &args,
        aivora_tui::UiRequest::SetSetting {
            key: "theme".to_string(),
            value: "dark".to_string(),
        },
    );
    assert!(refused.is_none());
    let note = answer(&rx).note.expect("a refusal is said back");
    assert!(note.contains("theme"), "the line names the key: {note}");
}

/// `/settings` is answered on both surfaces, and the listing a surface without a frame
/// prints is the panel's five rows: the same names, the same values, in both languages.
#[test]
fn the_listing_prints_the_five_rows_on_both_surfaces() {
    assert!(REPL_COMMANDS.contains(&"settings"), "the REPL has no arm");
    assert!(TUI_COMMANDS.contains(&"settings"), "the TUI has no arm");
    let help = aivora_tui::commands::help(Lang::En);
    assert!(help.contains("/settings"), "{help}");

    let dir = TempDir::new("settings-listing");
    let setup = written_setup(&dir.0, STARTING_POINT);
    let english = settings_listing(&setup.cfg, PermissionMode::Plan, Lang::En);
    let vietnamese = settings_listing(&setup.cfg, PermissionMode::Plan, Lang::Vi);
    let rows: Vec<&str> = english.lines().collect();
    assert_eq!(rows.len(), 5, "one row per setting: {english}");
    for (at, item) in settings_panel::Item::ALL.iter().enumerate() {
        let name = item.name(Lang::En);
        assert!(
            rows[at].starts_with(name),
            "row {at} is `{name}`: {:?}",
            rows[at]
        );
    }
    assert!(
        rows[0].ends_with("vi"),
        "the file's language: {:?}",
        rows[0]
    );
    assert!(rows[1].ends_with("off"), "the file's switch: {:?}", rows[1]);
    assert!(
        rows[3].ends_with("on"),
        "the line a turn closes with, which the file left alone: {:?}",
        rows[3]
    );
    assert!(
        rows[4].ends_with("plan"),
        "the gate's posture: {:?}",
        rows[4]
    );
    // The same four rows in the other language: the names move, the two keys and the
    // posture do not.
    assert_ne!(english, vietnamese, "both listings are written");
    assert_eq!(vietnamese.lines().count(), 5);
    assert!(
        vietnamese
            .lines()
            .next()
            .is_some_and(|row| row.starts_with(settings_panel::Item::Language.name(Lang::Vi))),
        "{vietnamese}"
    );
    assert!(vietnamese.contains("plan"), "{vietnamese}");
}
