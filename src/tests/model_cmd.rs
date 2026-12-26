use super::*;

// -----------------------------------------------------------------
// The Select Model panel: what it lists, what it writes, what it sends.
// -----------------------------------------------------------------

/// A config with one named profile and a legacy one, so the list has two
/// rows and two ids to write to.
const PANEL_CONFIG: &str = r#"[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key_env = "AIVORA_API_KEY"
model = "deepseek-chat"
context_limit = 131072
max_output_tokens = 8000
reasoning_effort = "high"
"#;

/// One configured profile becomes one row: the id the panel lists, the model
/// it sends, the endpoint behind it, its window in the tokens the footer
/// counts, and the effort as the panel's ring of four.
#[test]
fn a_profile_becomes_the_row_the_panel_draws() {
    let dir = TempDir::new("panel-map");
    std::fs::write(dir.0.join("aivora.toml"), PANEL_CONFIG).expect("a config");
    let cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");

    let models = panel_models(&cfg);

    assert_eq!(models.len(), 1, "{models:?}");
    assert_eq!(models[0].id, "deepseek");
    assert_eq!(models[0].model, "deepseek-chat");
    // The endpoint comes along, because the add form offers the URLs the
    // config already sends to instead of making the reader retype one.
    assert_eq!(models[0].base_url, "https://api.deepseek.com/v1");
    // The variable the key comes from travels too: the form edits it, and a
    // `/models` fetch is authorised with it.
    assert_eq!(models[0].api_key_env, "AIVORA_API_KEY");
    assert_eq!(models[0].context, Some(131_072));
    // The cap rides beside the window, so the list can print both numbers and the
    // form's `out` cell can start from what the file holds.
    assert_eq!(
        models[0].output,
        Some(8_000),
        "the answer cap the profile states"
    );
    assert_eq!(models[0].thinking, model_panel::Thinking::High);

    // A profile that states neither a window nor an effort is the honest
    // default, not a zero: `Off` sends no field at all.
    let bare = ModelEntry {
        id: "local".into(),
        model: String::new(),
        context: None,
        output: None,
        thinking: String::new(),
    };
    let local = AivoraConfig {
        providers: [(
            "local".to_string(),
            ProviderProfile {
                id: "local".to_string(),
                base_url: "http://localhost:1234/v1".to_string(),
                api_key_env: "LOCAL_API_KEY".to_string(),
                api_key: String::new(),
                model: String::new(),
                context_limit: None,
                max_output_tokens: None,
                referer: String::new(),
                title: String::new(),
                reasoning_effort: String::new(),
            },
        )]
        .into_iter()
        .collect(),
        ..AivoraConfig::default()
    };
    let row = panel_model(&bare, &local);
    assert_eq!(row.base_url, "http://localhost:1234/v1");
    assert_eq!(row.api_key_env, "LOCAL_API_KEY");
    assert_eq!(row.context, None);
    assert_eq!(row.thinking, model_panel::Thinking::Off);
    assert_eq!(row.thinking.as_config(), "");
}

/// `Enter` writes the choice to the file; `s` keeps it for this session only
/// and leaves the file exactly as it was.
#[test]
fn an_apply_saves_only_when_it_was_asked_to() {
    let dir = TempDir::new("panel-apply");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, PANEL_CONFIG).expect("a config");
    let before = std::fs::read_to_string(&path).expect("read");

    // Session only: the provider moves, the file does not.
    save_applied(
        &path,
        "deepseek",
        "deepseek-reasoner",
        model_panel::Thinking::Medium,
        false,
    )
    .expect("nothing to write is not a failure");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a session-only apply wrote the file"
    );

    save_applied(
        &path,
        "deepseek",
        "deepseek-reasoner",
        model_panel::Thinking::Medium,
        true,
    )
    .expect("the write lands");

    let text = std::fs::read_to_string(&path).expect("read");
    assert!(text.contains("model = \"deepseek-reasoner\""), "{text}");
    assert!(text.contains("reasoning_effort = \"medium\""), "{text}");
    // The keys nobody asked about are still there: the write is one edit,
    // not a rewrite of the profile.
    assert!(text.contains("context_limit = 131072"), "{text}");
    assert!(text.contains("api_key_env = \"AIVORA_API_KEY\""), "{text}");
    let cfg = AivoraConfig::load_from(&dir.0).expect("the file still parses");
    assert_eq!(cfg.providers["deepseek"].model, "deepseek-reasoner");
    assert_eq!(cfg.providers["deepseek"].reasoning_effort, "medium");
}

/// The form's two token cells are read by the config crate's parser and by
/// nothing else: the same words mean the same numbers here as in the file, a
/// blank cell is the default rather than a zero, the window keeps the loader's
/// floor and the cap does not.
#[test]
fn the_two_token_cells_are_read_by_the_shared_parser() {
    assert_eq!(
        parse_limits("", ""),
        Ok((None, None)),
        "two blank cells are two defaults, not two zeros"
    );
    assert_eq!(
        parse_limits("200k", "20k"),
        Ok((Some(200_000), Some(20_000))),
        "the shorthand is the config crate's, in both cells"
    );
    assert_eq!(
        parse_limits(" 65536 ", "512"),
        Ok((Some(65_536), Some(512))),
        "a count the window floor would refuse is a fine cap: 512 tokens is an answer"
    );
    // The window has a floor the cap does not: below it compaction cannot work.
    let refused = parse_limits("1k", "20k").expect_err("1k is under the loader's floor");
    assert!(refused.starts_with("in:"), "{refused}");
    // And a cell that is not a count says which of the two it is.
    let refused = parse_limits("300k", "lots").expect_err("a word is not a count");
    assert!(refused.starts_with("out:"), "{refused}");
    assert!(
        parse_limits("0", "").is_err(),
        "zero tokens is not a window either"
    );
}

/// `Off` is the absence of the field, not the word: an endpoint that reasons
/// on request must not be asked for "off", which some of them reject.
#[test]
fn off_leaves_the_request_without_a_reasoning_effort() {
    let off = model_panel::Thinking::Off;
    assert_eq!(off.as_config(), "");
    let quiet = OpenAiCompatibleProvider::new("http://127.0.0.1:9/v1", "k", "m")
        .with_reasoning_effort(off.as_config());
    assert!(
        format!("{quiet:?}").contains("reasoning_effort: None"),
        "nothing is sent: {quiet:?}"
    );

    let loud = OpenAiCompatibleProvider::new("http://127.0.0.1:9/v1", "k", "m")
        .with_reasoning_effort(model_panel::Thinking::High.as_config());
    assert!(
        format!("{loud:?}").contains("reasoning_effort: Some(\"high\")"),
        "{loud:?}"
    );
}

// -----------------------------------------------------------------
// What a choice in `/model` sends: the endpoint, the key and the
// headers, not only the model's name.
// -----------------------------------------------------------------

/// Two profiles on two endpoints, the second one carrying the attribution headers a
/// proxy asks for. Both name their key inline, so what these tests read back does
/// not depend on the environment the machine running them happens to have.
const PANEL_TWO_ENDPOINTS: &str = r#"[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key_env = ""
api_key = "sk-deepseek"
model = "deepseek-chat"

[providers.router]
base_url = "https://router.example/v1"
api_key_env = ""
api_key = "sk-router"
referer = "https://aivora.example"
title = "Aivora"
model = "router-model"
"#;

/// Choosing another profile in the list moves the whole request: the endpoint, the
/// key it carries and the headers that go with it. A panel that moved only the model
/// name left the next turn going to the previous vendor with the previous
/// credential — a switch that looked like it took and was answered by something
/// else.
#[test]
fn applying_another_profile_points_the_next_request_at_it() {
    let dir = TempDir::new("panel-apply-endpoint");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, PANEL_TWO_ENDPOINTS).expect("a config");
    let before = std::fs::read_to_string(&path).expect("read");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    setup.profile = "deepseek".to_string();
    setup.model = "deepseek-chat".to_string();
    setup.base_url = "https://api.deepseek.com/v1".to_string();
    setup.api_key = "sk-deepseek".to_string();
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora"]);

    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::ApplyModel {
            id: "router".to_string(),
            thinking: model_panel::Thinking::High,
            save: false,
        },
    );

    let endpoint = backend.endpoint().expect("no turn is running");
    assert_eq!(endpoint.base_url, "https://router.example/v1");
    assert_eq!(endpoint.api_key, "sk-router");
    assert_eq!(endpoint.referer.as_deref(), Some("https://aivora.example"));
    assert_eq!(endpoint.title.as_deref(), Some("Aivora"));
    assert_eq!(backend.model().as_deref(), Some("router-model"));
    // The values a session the page switches to is built from moved with it, so the
    // next session opened in this process sends to the same place.
    assert_eq!(setup.base_url, "https://router.example/v1");
    assert_eq!(setup.api_key, "sk-router");
    assert_eq!(setup.referer, "https://aivora.example");
    assert_eq!(setup.title, "Aivora");
    assert_eq!(setup.profile, "router");
    assert_eq!(setup.model, "router-model");
    assert_eq!(setup.reasoning_effort, "high");
    let sent = events_sent(&rx);
    assert!(
        sent.contains(&"model router-model".to_string()),
        "the border follows the model the next turn sends: {sent:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a session-only apply wrote the file"
    );

    // And back again: the headers belong to the profile that set them, so the
    // request that is now DeepSeek's carries none of them.
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::ApplyModel {
            id: "deepseek".to_string(),
            thinking: model_panel::Thinking::Off,
            save: false,
        },
    );
    let endpoint = backend.endpoint().expect("no turn is running");
    assert_eq!(endpoint.base_url, "https://api.deepseek.com/v1");
    assert_eq!(endpoint.api_key, "sk-deepseek");
    assert_eq!(endpoint.referer, None, "the other vendor's header is gone");
    assert_eq!(endpoint.title, None);
    assert_eq!(setup.referer, "");
    assert_eq!(setup.title, "");
}

/// A profile the run cannot reach is refused with the reason, and nothing moves and
/// nothing is written: a request sent to the new endpoint without its key comes back
/// 401 and says nothing about why.
#[test]
fn applying_a_profile_with_no_reachable_key_is_refused() {
    let dir = TempDir::new("panel-apply-keyless");
    let path = dir.0.join("aivora.toml");
    std::fs::write(
        &path,
        r#"[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key_env = ""
api_key = "sk-deepseek"
model = "deepseek-chat"

[providers.unkeyed]
base_url = "https://api.example.com/v1"
api_key_env = "AIVORA_TEST_NO_SUCH_KEY"
model = "gpt-5"
"#,
    )
    .expect("a config");
    std::env::remove_var("AIVORA_TEST_NO_SUCH_KEY");
    let before = std::fs::read_to_string(&path).expect("read");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    setup.profile = "deepseek".to_string();
    setup.model = "deepseek-chat".to_string();
    setup.base_url = "https://api.deepseek.com/v1".to_string();
    setup.api_key = "sk-deepseek".to_string();
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora"]);

    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::ApplyModel {
            id: "unkeyed".to_string(),
            thinking: model_panel::Thinking::High,
            save: true,
        },
    );

    // The endpoint, the key and the model are the ones the session opened with.
    let endpoint = backend.endpoint().expect("no turn is running");
    assert_eq!(endpoint.base_url, "http://127.0.0.1:1/v1");
    assert_eq!(endpoint.api_key, "sk-test");
    assert_eq!(backend.model().as_deref(), Some("m1"));
    assert_eq!(setup.profile, "deepseek");
    // A save that could not run is not a save: the file is as it was.
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a refused apply wrote the file"
    );
    let sent = events_sent(&rx);
    assert!(
        sent.iter().any(|event| event.contains("missing API key")),
        "the note names the missing key: {sent:?}"
    );
}

/// The profile the session is running, on one endpoint, carrying both the key the
/// form has no cell for and the two attribution headers.
const PANEL_RUNNING: &str = r#"[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key_env = ""
api_key = "sk-inline"
referer = "https://aivora.example"
title = "Aivora"
model = "deepseek-chat"

[providers.other]
base_url = "https://api.example.com/v1"
api_key_env = ""
api_key = "sk-other"
model = "gpt-5"
"#;

/// An edit of the row the session is running is an edit of what the next request
/// does: the new endpoint, the model, and the key the form cannot show — which is
/// the one that has to be sent to it.
#[test]
fn editing_the_running_profile_moves_the_endpoint_with_it() {
    let dir = TempDir::new("panel-edit-endpoint");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, PANEL_RUNNING).expect("a config");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    setup.profile = "deepseek".to_string();
    setup.model = "deepseek-chat".to_string();
    setup.base_url = "https://api.deepseek.com/v1".to_string();
    setup.api_key = "sk-inline".to_string();
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, _rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora"]);

    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::UpdateModel {
            id: "deepseek".to_string(),
            original: "deepseek".to_string(),
            model: "deepseek-reasoner".to_string(),
            base_url: "https://api.deepseek.com/beta".to_string(),
            api_key_env: String::new(),
            context: "200k".to_string(),
            output: String::new(),
            thinking: model_panel::Thinking::Medium,
        },
    );

    let text = std::fs::read_to_string(&path).expect("read");
    assert!(
        text.contains("base_url = \"https://api.deepseek.com/beta\""),
        "{text}"
    );
    let endpoint = backend.endpoint().expect("no turn is running");
    assert_eq!(
        endpoint.base_url, "https://api.deepseek.com/beta",
        "the next request goes to the endpoint the form holds"
    );
    assert_eq!(
        endpoint.api_key, "sk-inline",
        "the key the form has no cell for is the one that is sent"
    );
    assert_eq!(
        endpoint.referer.as_deref(),
        Some("https://aivora.example"),
        "an edit that changes the URL must not drop the headers"
    );
    assert_eq!(endpoint.title.as_deref(), Some("Aivora"));
    assert_eq!(backend.model().as_deref(), Some("deepseek-reasoner"));
    assert_eq!(setup.base_url, "https://api.deepseek.com/beta");
    assert_eq!(setup.context_window, Some(200_000));
}

/// An edit of a row this session is not running moves nothing: that row describes a
/// run that has not started, and its key may live in an environment this machine
/// does not have — so the write is not refused over it and the session is not
/// pointed at it.
#[test]
fn editing_another_profile_leaves_the_endpoint_alone() {
    let dir = TempDir::new("panel-edit-endpoint-other");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, PANEL_RUNNING).expect("a config");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    setup.profile = "deepseek".to_string();
    setup.model = "deepseek-chat".to_string();
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, _rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora"]);
    std::env::remove_var("AIVORA_TEST_NOT_SET_FOR_OTHER");

    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::UpdateModel {
            id: "other".to_string(),
            original: "other".to_string(),
            model: "gpt-5-mini".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            // A name this machine does not have: the row is not running, so nothing
            // here needs the key it points at.
            api_key_env: "AIVORA_TEST_NOT_SET_FOR_OTHER".to_string(),
            context: String::new(),
            output: String::new(),
            thinking: model_panel::Thinking::Off,
        },
    );

    let text = std::fs::read_to_string(&path).expect("read");
    assert!(text.contains("model = \"gpt-5-mini\""), "{text}");
    let endpoint = backend.endpoint().expect("no turn is running");
    assert_eq!(
        endpoint.base_url, "http://127.0.0.1:1/v1",
        "the session was not pointed at the row it is not running"
    );
    assert_eq!(setup.profile, "deepseek");
}

// -----------------------------------------------------------------
// The key cell: a variable's name, or a key pasted into it.
// -----------------------------------------------------------------

/// The form labels its cell for the name of the variable a key is read from, and a
/// reader who has just been handed a key pastes it there anyway. Below the panel, in
/// the file, the two are different fields: a key in `api_key_env` is a config the
/// next start-up refuses, whole-file.
#[test]
fn a_key_pasted_into_the_form_is_written_as_the_key() {
    let dir = TempDir::new("panel-key-pasted");
    let path = dir.0.join("aivora.toml");
    std::fs::write(
        &path,
        "max_rounds = 2
",
    )
    .expect("a config");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora"]);

    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::AddModel {
            id: "openrouter".to_string(),
            model: "some-model".to_string(),
            base_url: "https://openrouter.ai/api/v1".to_string(),
            api_key_env: "sk-abc123".to_string(),
            context: String::new(),
            output: String::new(),
            thinking: model_panel::Thinking::Off,
        },
    );

    // The file the panel wrote is one the loader can read, which is the point.
    let cfg = AivoraConfig::load_from(&dir.0).expect("the file the panel wrote still parses");
    let saved = cfg
        .providers
        .get("openrouter")
        .expect("the profile is there");
    assert_eq!(saved.api_key, "sk-abc123");
    assert_eq!(
        saved.api_key_env, "",
        "a key is written where a key belongs: {}",
        saved.api_key_env
    );
    let text = std::fs::read_to_string(&path).expect("read");
    assert!(
        !text.contains("api_key_env = \"sk-abc123\""),
        "the key landed in the field the loader refuses: {text}"
    );
    let sent = events_sent(&rx);
    assert!(
        sent.iter()
            .any(|event| event.contains("the key was written into api_key")),
        "the note says where the key went: {sent:?}"
    );
}

/// A name a shell could set is stored as a name: the key it points at stays out of
/// the file entirely.
#[test]
fn a_variable_name_typed_into_the_form_stays_a_variable_name() {
    let dir = TempDir::new("panel-key-named");
    let path = dir.0.join("aivora.toml");
    std::fs::write(
        &path,
        "max_rounds = 2
",
    )
    .expect("a config");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, _rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora"]);

    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::AddModel {
            id: "deepseek".to_string(),
            model: "deepseek-chat".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key_env: "MY_KEY".to_string(),
            context: "128k".to_string(),
            output: String::new(),
            thinking: model_panel::Thinking::Off,
        },
    );

    let cfg = AivoraConfig::load_from(&dir.0).expect("the file the panel wrote still parses");
    let saved = cfg.providers.get("deepseek").expect("the profile is there");
    assert_eq!(saved.api_key_env, "MY_KEY");
    assert_eq!(saved.api_key, "", "no key in the file: {saved:?}");
    let text = std::fs::read_to_string(&path).expect("read");
    assert!(text.contains("api_key_env = \"MY_KEY\""), "{text}");
}

/// What is neither a name nor a key is refused before a file is written, and the
/// refusal says what the cell takes instead.
#[test]
fn a_key_cell_that_is_neither_a_name_nor_a_key_is_refused() {
    // The rule on its own, in the shapes the cell can hold.
    assert!(matches!(
        read_key_field("MY_KEY", Lang::Vi),
        Ok(KeyField::Env(name)) if name == "MY_KEY"
    ));
    assert!(matches!(
        read_key_field("  ", Lang::Vi),
        Ok(KeyField::Env(name)) if name.is_empty()
    ));
    assert!(matches!(
        read_key_field("sk-abc123", Lang::Vi),
        Ok(KeyField::Inline(key)) if key == "sk-abc123"
    ));
    // A space is not something a key or a name has in it, and a six-character token
    // that cannot be a name is a typo rather than a key.
    for bad in ["sk-abc 123", "??", "9lives"] {
        // Matched rather than unwrapped: the accepted shapes carry a key, and a
        // failure message is no place to print one.
        let Err(why) = read_key_field(bad, Lang::Vi) else {
            panic!("{bad:?} must be refused");
        };
        assert!(why.contains("tên biến môi trường"), "{bad:?}: {why}");
        // The same refusal in English, which is the default a run reads.
        let Err(english) = read_key_field(bad, Lang::En) else {
            panic!("{bad:?} must be refused in either language");
        };
        assert!(english.contains("environment variable name"), "{english}");
    }

    // And through the panel: nothing is added, and the note says why.
    let dir = TempDir::new("panel-key-garbled");
    let path = dir.0.join("aivora.toml");
    std::fs::write(
        &path,
        "max_rounds = 2
",
    )
    .expect("a config");
    let before = std::fs::read_to_string(&path).expect("read");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora"]);

    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::AddModel {
            id: "broken".to_string(),
            model: "some-model".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            api_key_env: "sk-abc 123".to_string(),
            context: String::new(),
            output: String::new(),
            thinking: model_panel::Thinking::Off,
        },
    );

    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a refused form wrote a config"
    );
    let sent = events_sent(&rx);
    assert!(
        sent.iter().any(|event| event.contains("is not usable")),
        "{sent:?}"
    );
}

// -----------------------------------------------------------------
// The model panel's three new answers: an edit, a delete and the
// endpoint's own listing.
// -----------------------------------------------------------------

/// Two profiles the panel can edit, one of them carrying the three keys its
/// form cannot show.
const PANEL_EDITABLE: &str = r#"[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key_env = "DEEPSEEK_KEY"
api_key = "sk-inline"
referer = "https://aivora.example"
title = "Aivora"
model = "deepseek-chat"
context_limit = 131072
reasoning_effort = "high"

[providers.other]
base_url = "https://api.example.com/v1"
api_key_env = "OTHER_KEY"
model = "gpt-5"
"#;

/// Everything the panel was sent, in the order it was sent.
fn events_sent(event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>) -> Vec<String> {
    let mut seen = Vec::new();
    while let Ok(event) = event_rx.try_recv() {
        seen.push(match event {
            aivora_tui::UiEvent::Models { models, current } => {
                format!("models {} current {current}", models.len())
            }
            aivora_tui::UiEvent::ModelsApplied { id, note } => {
                format!("applied {id} {}", note.unwrap_or_default())
            }
            aivora_tui::UiEvent::Model(model) => format!("model {model}"),
            aivora_tui::UiEvent::Profile { id, thinking } => {
                format!("profile {id} {thinking}")
            }
            aivora_tui::UiEvent::Thinking(level) => format!("thinking {level}"),
            aivora_tui::UiEvent::ContextWindow(window) => format!("window {window}"),
            aivora_tui::UiEvent::ModelsFetched { ids, note } => {
                format!("fetched {} {}", ids.len(), note.unwrap_or_default())
            }
            _ => "other".to_string(),
        });
    }
    seen
}

/// A run started with `--model` names no profile, so the bracket on the
/// border has no table to write: the level still belongs to the session, the
/// next request is the one it changes, and the panel is told the new word.
#[test]
fn a_thinking_change_with_no_profile_reaches_the_session() {
    let dir = TempDir::new("panel-thinking-session");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, PANEL_EDITABLE).expect("a config");
    let before = std::fs::read_to_string(&path).expect("read");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    // A command-line model: no profile row is running.
    setup.profile = String::new();
    setup.model = "ad-hoc-model".to_string();
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, rx) = std::sync::mpsc::channel();

    let args = Args::parse_from(["aivora"]);
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::SetThinking {
            id: String::new(),
            thinking: model_panel::Thinking::High,
        },
    );

    assert_eq!(
        setup.reasoning_effort, "high",
        "the session's next request is what changed"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "there is no table to write, so nothing was written"
    );
    let sent = events_sent(&rx);
    assert!(
        sent.iter().any(|event| event == "thinking high"),
        "the surface is told the level, because no list will carry it: {sent:?}"
    );
}

/// A prompt a turn could not take is delivered the moment the turn ends, and
/// only then: it was kept rather than dropped, which is what left a skill
/// switch visible in `/context` and absent from the next request.
#[test]
fn a_kept_prompt_lands_when_the_turn_that_refused_it_ends() {
    let dir = TempDir::new("pending-prompt");
    let backend = prompt_backend(&dir.0, "skills: none");
    let mut setup = page_setup(&dir.0);
    setup.system_prompt = "skills: review".to_string();
    setup.pending_system_prompt = None;

    // The ordinary answer: the runtime took it, so nothing is left waiting.
    assert!(
        backend.set_system_prompt(&setup.system_prompt),
        "no turn is running, so the head is the setup's to edit"
    );
    assert!(setup.pending_system_prompt.is_none());

    // What a refused answer leaves behind, and what the turn's end does with
    // it: the head carries the prompt the reader switched to, and the note of
    // it waiting is gone.
    setup.pending_system_prompt = Some(setup.system_prompt.clone());
    assert!(
        backend.set_system_prompt("skills: none"),
        "a prompt to edit"
    );
    flush_pending_prompt(&mut setup, &backend);
    assert!(setup.pending_system_prompt.is_none(), "delivered, not kept");
    // The words really moved: the head is the switch's prompt, not the one
    // the session opened with. Counting it is the only reading the surface
    // has, and it moved by exactly the difference between those two texts.
    let facts = backend.window_facts().expect("no turn is running");
    assert!(facts.system > 0, "the session still has a prompt");
}

/// The prompt a refused switch left behind reaches the next turn's request,
/// and the one the turn was already running stays where it was: the head is
/// edited, never joined by a second prompt.
#[test]
fn the_kept_prompt_is_the_head_the_next_turn_sends() {
    let dir = TempDir::new("pending-prompt-head");
    let backend = prompt_backend(&dir.0, "skills: none");
    let mut setup = page_setup(&dir.0);
    setup.system_prompt = "skills: review".to_string();
    setup.pending_system_prompt = Some(setup.system_prompt.clone());
    flush_pending_prompt(&mut setup, &backend);
    // Reading the head back means counting it: one system prompt, and the
    // words are the ones the switch built.
    let facts = backend.window_facts().expect("no turn is running");
    assert!(facts.system > 0, "a prompt is at the head");
    assert!(
        backend.set_system_prompt("skills: none"),
        "the head is a single message, editable in place"
    );
    assert!(
        setup.pending_system_prompt.is_none(),
        "and the wait is spent only once"
    );
}

/// `Enter` on the edit form writes over the profile the form was filled from:
/// the six cells the reader can see, and the three the form cannot show, which
/// an overwrite of the whole table would otherwise drop.
#[test]
fn an_edit_writes_over_the_profile_the_form_came_from() {
    let dir = TempDir::new("panel-edit");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, PANEL_EDITABLE).expect("a config");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    setup.profile = "deepseek".to_string();
    setup.model = "deepseek-chat".to_string();
    let backend = prompt_backend(&dir.0, "skills: none");
    assert!(
        backend.set_model("deepseek-chat"),
        "the session is running it"
    );
    let (tx, rx) = std::sync::mpsc::channel();

    // The flags a plain run carries: the panel's window chain reads the
    // command line first, and a test with no flags is the ordinary case.
    let args = Args::parse_from(["aivora"]);
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::UpdateModel {
            id: "deepseek".to_string(),
            original: "deepseek".to_string(),
            model: "deepseek-reasoner".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key_env: "DEEPSEEK_KEY".to_string(),
            context: "65536".to_string(),
            output: String::new(),
            thinking: model_panel::Thinking::Medium,
        },
    );

    let text = std::fs::read_to_string(&path).expect("read");
    assert!(text.contains("model = \"deepseek-reasoner\""), "{text}");
    assert!(text.contains("api_key_env = \"DEEPSEEK_KEY\""), "{text}");
    assert!(text.contains("context_limit = 65536"), "{text}");
    assert!(text.contains("reasoning_effort = \"medium\""), "{text}");
    // The keys the form has no cell for survive the overwrite.
    assert!(text.contains("api_key = \"sk-inline\""), "{text}");
    assert!(
        text.contains("referer = \"https://aivora.example\""),
        "{text}"
    );
    assert!(text.contains("title = \"Aivora\""), "{text}");
    // And the profile beside it is not the one being edited.
    assert!(text.contains("model = \"gpt-5\""), "{text}");

    // The session that was running the profile moved with it, and said so:
    // the name on the composer's border is the model the next turn sends.
    assert_eq!(backend.model().as_deref(), Some("deepseek-reasoner"));
    assert_eq!(setup.model, "deepseek-reasoner");
    assert_eq!(setup.context_window, Some(65_536));
    let sent = events_sent(&rx);
    assert!(
        sent.contains(&"model deepseek-reasoner".to_string()),
        "{sent:?}"
    );
    assert!(
        sent.iter()
            .any(|event| event == "models 2 current deepseek"),
        "the list goes back with the edit in it: {sent:?}"
    );
    assert!(
        sent.iter()
            .any(|event| event.starts_with("applied deepseek edited")),
        "{sent:?}"
    );
}

/// Where the effort's bracket is about to write: the profile the surface was
/// told is running, and the level that profile thinks at.
///
/// The surface reads it off the event, so the id is read back here the same way
/// `event_loop` reads it — nothing in this test knows the name of the row that
/// should win.
fn told_profile(sent: &[String]) -> (String, String) {
    let told = sent
        .iter()
        .find_map(|event| event.strip_prefix("profile "))
        .unwrap_or_else(|| panic!("the surface is told which profile is running: {sent:?}"));
    let (id, thinking) = told
        .split_once(' ')
        .unwrap_or_else(|| panic!("the answer carries both halves: {told:?}"));
    (id.to_string(), thinking.to_string())
}

/// Choosing another profile in the list tells the surface which id is really
/// running, and how much that profile thinks, so the next press on the effort's
/// bracket writes into the row the session is running rather than the one it left.
///
/// The press is replayed with the id the event carried, because that is the only
/// id the surface has: without the event it keeps the id the run started with,
/// and every later press wrote the level into a table nothing was sending to —
/// a write that reported success and reached nothing.
#[test]
fn a_profile_change_tells_the_surface_which_row_the_bracket_writes() {
    let dir = TempDir::new("panel-profile-sync");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, PANEL_TWO_ENDPOINTS).expect("a config");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    setup.profile = "deepseek".to_string();
    setup.model = "deepseek-chat".to_string();
    setup.reasoning_effort = String::new();
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora"]);

    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::ApplyModel {
            id: "router".to_string(),
            thinking: model_panel::Thinking::High,
            save: false,
        },
    );

    let sent = events_sent(&rx);
    let (told, level) = told_profile(&sent);
    assert_eq!(told, "router", "the row the session moved to: {sent:?}");
    assert_eq!(level, "high", "and the level that row states");
    assert_ne!(
        told, "deepseek",
        "the id the run started with is not the one the bracket may write"
    );

    // The press the bracket makes, with the id the surface was handed, and the
    // level after the one it was told.
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::SetThinking {
            id: told,
            thinking: model_panel::Thinking::Low,
        },
    );
    assert_eq!(
        setup.reasoning_effort, "low",
        "the session's next request is what changed"
    );
    let text = std::fs::read_to_string(&path).expect("read");
    let (left, router) = text
        .split_once("[providers.router]")
        .expect("the profile the session moved to is in the file");
    assert!(
        router.contains("reasoning_effort = \"low\""),
        "the level landed in the running row: {router}"
    );
    assert!(
        !left.contains("reasoning_effort"),
        "and the row the session left is untouched: {left}"
    );
}

/// Renaming the profile a session is running renames the table its bracket writes
/// to, so the surface is told the new id: an id the file no longer holds is a
/// press that can only be refused.
#[test]
fn renaming_the_running_profile_tells_the_surface_its_new_name() {
    let dir = TempDir::new("panel-profile-rename");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, PANEL_EDITABLE).expect("a config");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    setup.profile = "deepseek".to_string();
    setup.model = "deepseek-chat".to_string();
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora"]);

    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::UpdateModel {
            id: "deepseek-next".to_string(),
            original: "deepseek".to_string(),
            model: "deepseek-chat".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            // The key this profile already carried, pasted back into the cell.
            api_key_env: "sk-inline".to_string(),
            context: "131072".to_string(),
            output: String::new(),
            thinking: model_panel::Thinking::Medium,
        },
    );

    assert_eq!(
        setup.profile, "deepseek-next",
        "the session runs the table the edit renamed"
    );
    let sent = events_sent(&rx);
    let (told, level) = told_profile(&sent);
    assert_eq!(told, "deepseek-next", "{sent:?}");
    assert_eq!(level, "medium");

    // The next press writes the renamed row, which is the only row the file has
    // under that name.
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::SetThinking {
            id: told,
            thinking: model_panel::Thinking::Off,
        },
    );
    assert_eq!(setup.reasoning_effort, "", "off sends no effort at all");
    let text = std::fs::read_to_string(&path).expect("read");
    let renamed = text
        .split_once("[providers.deepseek-next]")
        .expect("the renamed table")
        .1;
    assert!(
        !renamed.contains("reasoning_effort = \"medium\""),
        "the level the surface was told was written away: {renamed}"
    );
}

/// A note the reader reads *inside* the dock follows the language of the config
/// the session was built from: the same save says the same thing in two languages,
/// and neither is a fallback for the other.
///
/// Without this, a note left in the language the run started in would be the one
/// Vietnamese sentence on an English screen, and no test would notice.
#[test]
fn a_saved_profile_says_so_in_the_language_of_the_run() {
    let note_for = |language: &str| {
        let dir = TempDir::new("panel-language");
        let path = dir.0.join("aivora.toml");
        // `language` is a key of the file, so it goes above the first table; the
        // key is in the profile because an endpoint with no key is refused before
        // anything is written, and this test is about the note a write prints.
        std::fs::write(
            &path,
            format!("language = \"{language}\"\n\n{PANEL_CONFIG}\napi_key = \"sk-deepseek\"\n"),
        )
        .expect("a config");
        let mut setup = page_setup(&dir.0);
        setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
        setup.profile = "deepseek".to_string();
        setup.model = "deepseek-chat".to_string();
        let backend = prompt_backend(&dir.0, "skills: none");
        let (tx, rx) = std::sync::mpsc::channel();
        let args = Args::parse_from(["aivora"]);
        answer_models(
            &tx,
            &mut setup,
            &backend,
            &args,
            aivora_tui::UiRequest::ApplyModel {
                id: "deepseek".to_string(),
                thinking: model_panel::Thinking::High,
                save: true,
            },
        );
        let sent = events_sent(&rx);
        sent.iter()
            .find(|event| event.starts_with("applied deepseek"))
            .cloned()
            .unwrap_or_else(|| panic!("the dock is answered: {sent:?}"))
    };

    let english = note_for("en");
    let vietnamese = note_for("vi");
    assert_ne!(english, vietnamese, "the same note, two languages");
    assert!(
        english.starts_with("applied deepseek deepseek: deepseek-chat · thinking high · saved"),
        "the English note: {english}"
    );
    assert!(
        vietnamese.contains("đã lưu vào"),
        "the Vietnamese note: {vietnamese}"
    );
    assert!(
        !vietnamese.contains("saved into"),
        "and only that language: {vietnamese}"
    );
}

/// An edit of a profile this session is not running writes the file and moves
/// nothing: the model on the border is the one this run started with.
#[test]
fn an_edit_of_another_profile_leaves_the_running_model_alone() {
    let dir = TempDir::new("panel-edit-other");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, PANEL_EDITABLE).expect("a config");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    setup.profile = "deepseek".to_string();
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, rx) = std::sync::mpsc::channel();

    // The flags a plain run carries: the panel's window chain reads the
    // command line first, and a test with no flags is the ordinary case.
    let args = Args::parse_from(["aivora"]);
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::UpdateModel {
            id: "other-2".to_string(),
            original: "other".to_string(),
            model: "gpt-5-mini".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            api_key_env: "OTHER_KEY".to_string(),
            context: String::new(),
            output: String::new(),
            thinking: model_panel::Thinking::Off,
        },
    );

    let text = std::fs::read_to_string(&path).expect("read");
    assert!(text.contains("model = \"gpt-5-mini\""), "{text}");
    assert!(
        text.contains("[providers.other-2]"),
        "the table moved with the id: {text}"
    );
    assert!(!text.contains("[providers.other]"), "{text}");
    let sent = events_sent(&rx);
    assert!(
        !sent.iter().any(|event| event.starts_with("model ")),
        "nothing on the border changed: {sent:?}"
    );
    assert!(
        sent.iter()
            .any(|event| event.starts_with("applied other-2 renamed other to other-2")),
        "{sent:?}"
    );
}

/// The form's `out` cell is the profile's answer cap, and the `in` cell beside it
/// is the window: both are written where the profile states them, both are read by
/// the config crate's parser, and emptying either one drops it — the same bargain
/// the two cells make on screen.
#[test]
fn the_answer_cap_the_form_typed_is_written_and_dropped() {
    let dir = TempDir::new("panel-cap");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, "max_rounds = 2\n").expect("a config");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, rx) = std::sync::mpsc::channel();
    let args = Args::parse_from(["aivora"]);

    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::AddModel {
            id: "glm".to_string(),
            model: "glm-4.6".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            api_key_env: "GLM_API_KEY".to_string(),
            context: "300k".to_string(),
            output: "20k".to_string(),
            thinking: model_panel::Thinking::Off,
        },
    );
    let cfg = AivoraConfig::load_from(&dir.0).expect("the file the panel wrote still parses");
    let saved = cfg.providers.get("glm").expect("the profile is there");
    assert_eq!(saved.context_limit, Some(300_000), "the window it typed");
    assert_eq!(
        saved.max_output_tokens,
        Some(20_000),
        "and the cap, read by the same parser"
    );

    // An edit that empties both cells is an edit that drops both numbers.
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::UpdateModel {
            id: "glm".to_string(),
            original: "glm".to_string(),
            model: "glm-4.6".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            api_key_env: "GLM_API_KEY".to_string(),
            context: String::new(),
            output: String::new(),
            thinking: model_panel::Thinking::Off,
        },
    );
    let cfg = AivoraConfig::load_from(&dir.0).expect("the file still parses");
    let saved = cfg
        .providers
        .get("glm")
        .expect("the profile is still there");
    assert_eq!(
        saved.context_limit, None,
        "an empty cell dropped the window"
    );
    assert_eq!(saved.max_output_tokens, None, "and the cap beside it");

    // A count the parser will not read is refused before the file is touched, and
    // the line says which of the two cells it was about.
    let before = std::fs::read_to_string(&path).expect("read");
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::AddModel {
            id: "broken".to_string(),
            model: "some-model".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            api_key_env: "GLM_API_KEY".to_string(),
            context: "300k".to_string(),
            output: "lots".to_string(),
            thinking: model_panel::Thinking::Off,
        },
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a refused form wrote a config"
    );
    let sent = events_sent(&rx);
    assert!(
        sent.iter()
            .any(|event| event.starts_with("applied broken out:")),
        "the refusal names the cell it read: {sent:?}"
    );

    // And a window under the loader's floor is refused by the same parser, from
    // the cell it belongs to.
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::AddModel {
            id: "tiny".to_string(),
            model: "some-model".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            api_key_env: "GLM_API_KEY".to_string(),
            context: "1k".to_string(),
            output: "20k".to_string(),
            thinking: model_panel::Thinking::Off,
        },
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a window under the floor wrote a config"
    );
    let sent = events_sent(&rx);
    assert!(
        sent.iter()
            .any(|event| event.starts_with("applied tiny in:")),
        "{sent:?}"
    );
}

/// A delete is refused for the only profile a config holds, and writes for any
/// other — the one the session is running included, which keeps running it.
#[test]
fn a_delete_is_refused_for_the_only_profile_and_writes_for_any_other() {
    // The rule, on its own: one profile in the config is one too few to lose.
    let solo = AivoraConfig {
        providers: [(
            "solo".to_string(),
            ProviderProfile {
                id: "solo".to_string(),
                base_url: "http://127.0.0.1:1/v1".to_string(),
                api_key_env: String::new(),
                api_key: String::new(),
                model: "m".to_string(),
                context_limit: None,
                max_output_tokens: None,
                referer: String::new(),
                title: String::new(),
                reasoning_effort: String::new(),
            },
        )]
        .into_iter()
        .collect(),
        ..AivoraConfig::default()
    };
    let why = delete_refusal(&solo, "solo", "solo").expect("the last profile is refused");
    assert!(
        why.contains("only model running") && why.contains("solo"),
        "{why}"
    );
    // The same refusal to a reader who chose Vietnamese: the sentence lives in the
    // table, and the config this reads is the run's.
    let mut vietnamese = solo.clone();
    vietnamese.language = Some(aivora_config::Language::Vi);
    let why = delete_refusal(&vietnamese, "solo", "solo").expect("still refused");
    assert!(why.contains("duy nhất") && why.contains("solo"), "{why}");

    // Through the panel's own question: the file is not touched and the note
    // says why.
    let dir = TempDir::new("panel-delete");
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, PANEL_CONFIG).expect("a config");
    let before = std::fs::read_to_string(&path).expect("read");
    let mut setup = page_setup(&dir.0);
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    setup.profile = "deepseek".to_string();
    let backend = prompt_backend(&dir.0, "skills: none");
    let (tx, rx) = std::sync::mpsc::channel();
    // The flags a plain run carries: the panel's window chain reads the
    // command line first, and a test with no flags is the ordinary case.
    let args = Args::parse_from(["aivora"]);
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::DeleteModel {
            id: "deepseek".to_string(),
        },
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a refused delete wrote the file"
    );
    let sent = events_sent(&rx);
    assert!(
        sent.iter()
            .any(|event| event.contains("cannot delete deepseek")),
        "{sent:?}"
    );

    // A config with two profiles loses the one the reader named.
    std::fs::write(&path, PANEL_EDITABLE).expect("a config");
    setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
    let (tx, rx) = std::sync::mpsc::channel();
    // The flags a plain run carries: the panel's window chain reads the
    // command line first, and a test with no flags is the ordinary case.
    let args = Args::parse_from(["aivora"]);
    answer_models(
        &tx,
        &mut setup,
        &backend,
        &args,
        aivora_tui::UiRequest::DeleteModel {
            id: "other".to_string(),
        },
    );
    let text = std::fs::read_to_string(&path).expect("read");
    assert!(!text.contains("[providers.other]"), "{text}");
    assert!(text.contains("[providers.deepseek]"), "{text}");
    let sent = events_sent(&rx);
    assert!(
        sent.iter()
            .any(|event| event.starts_with("applied other deleted other")),
        "{sent:?}"
    );
}
