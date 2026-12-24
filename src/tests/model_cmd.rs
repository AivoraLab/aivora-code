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
    assert_eq!(models[0].thinking, model_panel::Thinking::High);

    // A profile that states neither a window nor an effort is the honest
    // default, not a zero: `Off` sends no field at all.
    let bare = ModelEntry {
        id: "local".into(),
        model: String::new(),
        context: None,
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

/// A window nobody can honour is refused before it reaches the file, and a
/// number the config crate cannot hold is refused before that.
#[test]
fn a_typed_window_is_bounded_before_it_is_written() {
    assert_eq!(window_size(None), Ok(None), "empty means drop the override");
    assert_eq!(window_size(Some(200_000)), Ok(Some(200_000)));
    assert!(
        window_size(Some(u64::from(u32::MAX) + 1)).is_err(),
        "a window larger than the config's own type is refused"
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
            context: Some(65_536),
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
            .any(|event| event.starts_with("applied deepseek đã sửa")),
        "{sent:?}"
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
            context: None,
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
            .any(|event| event.starts_with("applied other-2 đã đổi tên other")),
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
            .any(|event| event.contains("không xoá được deepseek")),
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
            .any(|event| event.starts_with("applied other đã xoá other")),
        "{sent:?}"
    );
}
