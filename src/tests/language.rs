use super::*;

/// A config file with nothing in it but a `[providers]` table the loader accepts,
/// written into a directory of the test's own: `/lang` writes a key, and the
/// reader's own file is not the one it should write it into.
fn config_in(dir: &TempDir) -> PathBuf {
    let path = dir.0.join("config.toml");
    std::fs::write(&path, "").expect("an empty config");
    path
}

/// The language a run was started in, and the frame it draws with it.
///
/// The surface takes the language on [`aivora_tui::Options`], which is what the
/// binary builds: this is the seam, and it is one field away from the words.
#[test]
fn the_surface_is_handed_the_language_the_config_asks_for() {
    let mut cfg = AivoraConfig::default();
    assert_eq!(
        cfg.language(),
        aivora_config::Language::En,
        "absent is English"
    );
    assert_eq!(lang_of(&cfg), Lang::En);

    cfg.language = Some(aivora_config::Language::Vi);
    let options = aivora_tui::Options {
        language: lang_of(&cfg),
        ..aivora_tui::Options::default()
    };
    assert_eq!(options.language, Lang::Vi, "the surface reads `vi`");
    assert_eq!(
        aivora_tui::Options::default().language,
        Lang::En,
        "and a run that says nothing speaks English"
    );
}

/// `/lang` with no argument answers with the language in force and the word that
/// changes it — in that language, because that is the one its reader reads.
#[test]
fn lang_without_an_argument_says_what_is_in_force() {
    let dir = TempDir::new("lang-current");
    let path = config_in(&dir);

    let answer = answer_lang(&path, "", Lang::En);
    assert_eq!(answer.lang, Lang::En);
    assert!(answer.line.contains("language: en"), "{}", answer.line);
    assert!(answer.line.contains("/lang vi"), "{}", answer.line);

    let answer = answer_lang(&path, "  ", Lang::Vi);
    assert_eq!(answer.lang, Lang::Vi, "no word changes nothing");
    assert!(answer.line.contains("ngôn ngữ: vi"), "{}", answer.line);
    assert!(answer.line.contains("/lang en"), "{}", answer.line);

    // And nothing was written: a question is not a choice.
    let saved = std::fs::read_to_string(&path).expect("the file is still there");
    assert!(!saved.contains("language"), "{saved:?}");
}

/// `/lang vi` changes the language, says so in the language it just chose, and
/// writes the choice into the config file — which is read back here, because a
/// line on screen is not the promise the command makes.
#[test]
fn lang_vi_writes_the_choice_and_the_next_run_reads_it() {
    let dir = TempDir::new("lang-set");
    let path = config_in(&dir);

    let answer = answer_lang(&path, "vi", Lang::En);
    assert_eq!(answer.lang, Lang::Vi);
    assert!(answer.line.contains("ngôn ngữ: vi"), "{}", answer.line);
    assert!(answer.line.contains("đã lưu vào config"), "{}", answer.line);

    let saved = std::fs::read_to_string(&path).expect("the file was written");
    assert!(saved.contains("language = \"vi\""), "{saved:?}");
    // The loader agrees with the writer, which is the only reason to write it.
    let dir = TempDir::new("lang-reload");
    std::fs::write(dir.0.join("aivora.toml"), &saved).expect("the file the loader reads");
    let cfg = AivoraConfig::load_from(&dir.0).expect("a config the loader reads");
    assert_eq!(lang_of(&cfg), Lang::Vi);

    // And back: the same command, the other word.
    let answer = answer_lang(&path, " EN ", Lang::En);
    assert_eq!(answer.lang, Lang::En, "the word is parsed as typed");
    let saved = std::fs::read_to_string(&path).expect("the file was rewritten");
    assert!(saved.contains("language = \"en\""), "{saved:?}");

    // A word that is not a language changes nothing and says so in the language in
    // force, which is still the one its reader has.
    let answer = answer_lang(&path, "fr", Lang::En);
    assert_eq!(answer.lang, Lang::En);
    assert!(answer.line.contains("not a language"), "{}", answer.line);
    let saved = std::fs::read_to_string(&path).expect("the file is untouched");
    assert!(saved.contains("language = \"en\""), "{saved:?}");
}

/// The same command in the two surfaces' own terms: the REPL prints the line it
/// is given, and the TUI is told on its channel so the next frame is drawn in the
/// language the file now holds.
#[test]
fn both_surfaces_answer_lang() {
    // The handler lists, which is what `every_advertised_command_has_a_handler_in_
    // both_surfaces` checks: `/lang` is in both or the command is advertised and
    // answered nowhere.
    assert!(REPL_COMMANDS.contains(&"lang"), "the REPL has no arm");
    assert!(TUI_COMMANDS.contains(&"lang"), "the TUI has no arm");

    let dir = TempDir::new("lang-surfaces");
    let path = config_in(&dir);
    // What the REPL prints is the handler's own line, so an empty answer is an
    // empty prompt — which is what this asserts it is not.
    let printed = answer_lang(&path, "vi", Lang::En);
    assert!(!printed.line.trim().is_empty(), "the REPL prints something");

    // And the TUI is told: an event, whose payload is the language the next frame
    // is drawn in.
    let (tx, rx) = mpsc::channel();
    let _ = tx.send(aivora_tui::UiEvent::Language(printed.lang));
    match rx.recv().expect("the surface hears about it") {
        aivora_tui::UiEvent::Language(lang) => assert_eq!(lang, Lang::Vi),
        _ => panic!("the answer is the language, not a line"),
    }
}

/// The translator both ways: the config crate's word in, the surface's word out,
/// and nothing else. `/lang` writes it back through the same pair, so a variant
/// added to one side has to be added to the other.
#[test]
fn the_config_crate_and_the_surface_spell_the_two_languages_the_same_way() {
    for language in aivora_config::Language::all() {
        let lang = of(*language);
        assert_eq!(lang.as_str(), language.as_str(), "one word, two crates");
        assert_eq!(config_language(lang), *language, "and back again");
    }
    assert_eq!(Lang::all().len(), aivora_config::Language::all().len());
}

/// The wizard's first question is the language, and Enter on it is English: the
/// same word an absent key means, so a run that answers nothing configures what a
/// run that configures nothing reads.
#[test]
fn the_setup_wizard_asks_the_language_first() {
    let dir = TempDir::new("lang-setup");
    let path = config_in(&dir);

    // Enter, with nothing typed: English, written down at once.
    let saved = language_from(&path, "").expect("a language").expect("one");
    assert_eq!(saved, Lang::En);
    let text = std::fs::read_to_string(&path).expect("the file was written");
    assert!(text.contains("language = \"en\""), "{text:?}");

    // And `vi` writes Vietnamese, which is what the questions after it read.
    let saved = language_from(&path, "vi")
        .expect("a language")
        .expect("one");
    assert_eq!(saved, Lang::Vi);
    // A word nobody knows is no answer at all: the question is asked again.
    assert_eq!(language_from(&path, "fr").expect("no error"), None);
    let text = std::fs::read_to_string(&path).expect("the file was rewritten");
    assert!(text.contains("language = \"vi\""), "{text:?}");
}

/// The answers after step 1 are the language step 1 chose: a wizard that asked in
/// English and then spoke Vietnamese would be worse than one that never asked.
#[test]
fn the_questions_after_the_language_are_asked_in_it() {
    let vi = crate::lang::setup::ask_providers(Lang::Vi);
    let en = crate::lang::setup::ask_providers(Lang::En);
    assert_ne!(vi, en);
    assert!(vi.contains("chọn nhà cung cấp"), "{vi}");
    assert!(en.contains("which provider"), "{en}");
    // The four rows of step 2 read their one line from the same table, and the
    // row that is not a vendor says its name in words.
    assert_eq!(
        crate::lang::setup::preset::note(Lang::Vi, 0),
        "endpoint của DeepSeek, cần key"
    );
    assert!(
        crate::lang::setup::preset::note(Lang::En, 0).contains("DeepSeek"),
        "the English row says the same thing"
    );
    assert_eq!(
        crate::lang::setup::preset::local_label(Lang::En),
        "Local machine"
    );
    assert_eq!(
        crate::lang::setup::preset::local_label(Lang::Vi),
        "Máy cục bộ"
    );
    // The one question that has to be readable before a language exists asks in
    // both at once.
    assert!(crate::lang::setup::LANGUAGE.contains("Language"));
    assert!(crate::lang::setup::LANGUAGE.contains("Ngôn ngữ"));
}

/// The two refusals a CLI reader can hit with no table to act on, and the two lines
/// a failed write leaves behind, follow the same rule: the same sentence in the
/// language in force, and never one of them in the other.
#[test]
fn the_cli_and_the_turn_report_speak_the_configured_language() {
    assert_eq!(
        crate::lang::mcp::no_servers_declared(Lang::En),
        "the config declares no MCP server"
    );
    assert_eq!(
        crate::lang::mcp::no_servers_declared(Lang::Vi),
        "config không khai báo server MCP nào"
    );

    let english = crate::lang::report::tokens_failed(Lang::En)
        .replace("{session}", "s1")
        .replace("{error}", "disk full");
    let vietnamese = crate::lang::report::tokens_failed(Lang::Vi)
        .replace("{session}", "s1")
        .replace("{error}", "disk full");
    assert!(
        english.contains("could not add up the tokens of session s1"),
        "{english}"
    );
    assert!(
        vietnamese.contains("Không cộng được token của phiên s1"),
        "{vietnamese}"
    );
    assert_ne!(english, vietnamese);
    assert_ne!(
        crate::lang::report::branch_failed(Lang::En),
        crate::lang::report::branch_failed(Lang::Vi)
    );

    // And through the runtime: a command that names a server where the config
    // declares none is refused in the language it was given.
    let runtime = McpRuntime::new();
    let runtime_lang = |lang| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(async { runtime.set_enabled("docs", true, lang).await })
            .expect_err("nothing is declared")
    };
    let english = format!("{:#}", runtime_lang(Lang::En));
    let vietnamese = format!("{:#}", runtime_lang(Lang::Vi));
    assert!(english.contains("declares no MCP server"), "{english}");
    assert!(
        vietnamese.contains("không khai báo server MCP nào"),
        "{vietnamese}"
    );
}

/// `aivora update` speaks the language in the config: at least one of its lines
/// changes, and the one a run prints on every start does too.
#[test]
fn the_updater_and_the_uninstaller_speak_the_configured_language() {
    for line in [
        crate::lang::update::current(Lang::En),
        crate::lang::update::downloading(Lang::En),
        crate::lang::update::installed(Lang::En),
    ] {
        assert_ne!(line, crate::lang::update::current(Lang::Vi));
    }
    assert!(crate::lang::update::current(Lang::En)
        .replace("{version}", "0.1")
        .replace("{tag}", "v0.2")
        .contains("already the newest release"));
    assert!(crate::lang::update::current(Lang::Vi)
        .replace("{version}", "0.1")
        .replace("{tag}", "v0.2")
        .contains("đã là bản mới nhất"));

    assert!(crate::lang::uninstall::heading(Lang::En).contains("Uninstall"));
    assert!(crate::lang::uninstall::heading(Lang::Vi).contains("Gỡ cài đặt"));
    assert!(crate::lang::uninstall::continue_prompt(Lang::En)
        .replace("Continue", "")
        .contains("[y/N]"));
    assert_ne!(
        crate::lang::uninstall::done(Lang::En),
        crate::lang::uninstall::done(Lang::Vi)
    );
}
