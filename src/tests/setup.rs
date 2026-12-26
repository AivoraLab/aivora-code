use super::*;

/// The arguments of a bare interactive run.
///
/// `base_url` and `api_key` are cleared after parsing rather than left as clap
/// read them: both are filled from `AIVORA_BASE_URL` / `AIVORA_API_KEY` when the
/// shell has them, and a machine that exports either would make every first run
/// below look configured. These tests are about the decision, not about the shell
/// they happen to be run from.
fn bare_args() -> Args {
    let mut args = Args::parse_from(["aivora"]);
    args.base_url = None;
    args.api_key = None;
    args
}

/// A config with one profile written in it, as a second run would load it.
fn configured() -> AivoraConfig {
    let mut cfg = AivoraConfig::default();
    cfg.providers.insert(
        "local".to_string(),
        ProviderProfile {
            id: "local".to_string(),
            base_url: "http://localhost:1234/v1".to_string(),
            api_key_env: String::new(),
            api_key: String::new(),
            model: "local-model".to_string(),
            context_limit: None,
            max_output_tokens: None,
            referer: String::new(),
            title: String::new(),
            reasoning_effort: String::new(),
        },
    );
    cfg
}

/// The row of [`PRESETS`] that needs no key, which is the one the empty-key case
/// is about.
fn local_row() -> usize {
    PRESETS
        .iter()
        .position(|preset| !preset.needs_key)
        .expect("the table offers an endpoint that needs no key")
}

/// What the wizard opens itself for: a terminal on stdin, no `--print`, nothing
/// configured, and neither a base URL nor a key already given. Every one of those
/// is a reason not to ask, and each is asserted on its own so a broken condition
/// names itself.
#[test]
fn the_wizard_opens_only_on_a_first_interactive_run() {
    let args = bare_args();
    assert!(
        should_run(&args, &AivoraConfig::default(), true),
        "a first run in a terminal is exactly what the wizard is for"
    );

    assert!(
        !should_run(&args, &configured(), true),
        "a profile is an answer already written down"
    );

    let mut with_url = bare_args();
    with_url.base_url = Some("https://api.example.com/v1".to_string());
    assert!(!should_run(&with_url, &AivoraConfig::default(), true));

    let mut with_key = bare_args();
    with_key.api_key = Some("sk-test".to_string());
    assert!(!should_run(&with_key, &AivoraConfig::default(), true));

    assert!(
        !should_run(&args, &AivoraConfig::default(), false),
        "stdin is not a terminal: nobody to ask"
    );

    let print = Args::parse_from(["aivora", "--print", "go"]);
    assert!(!should_run(&print, &AivoraConfig::default(), true));

    let setup = Args::parse_from(["aivora", "setup"]);
    assert!(
        !should_run(&setup, &AivoraConfig::default(), true),
        "the subcommand is the wizard asked for by name, not the run's own offer"
    );
}

/// The two places `aivora setup` cannot run are refused before a question is
/// asked, and each refusal names the command, so the reader who typed it is told
/// what to type instead rather than what a pipe is.
#[test]
fn setup_is_refused_without_a_terminal_or_with_print() {
    assert!(
        check_terminal(false, true, true, Lang::En).is_ok(),
        "a terminal with no --print is where the wizard runs"
    );

    for (print, stdin, stdout, why) in [
        (false, false, true, "redirected stdin"),
        (false, true, false, "redirected stdout"),
        (true, true, true, "--print"),
    ] {
        let refused = check_terminal(print, stdin, stdout, Lang::En).expect_err(why);
        let text = format!("{refused:#}");
        assert!(
            text.contains("aivora setup"),
            "the refusal names the command to run instead ({why}): {text}"
        );
    }
}

/// What step 3 collects becomes a profile the next run loads: the id is the table
/// key, the endpoint is the one row chosen, and exactly one of the two key fields
/// carries the key — the one the reader picked.
#[test]
fn a_saved_profile_is_the_one_the_next_run_loads() {
    let dir = TempDir::new("setup-save");
    // `<dir>/aivora.toml` is the first place `load_from` looks, so reading this
    // back needs no environment and cannot see this machine's own config.
    let path = dir.0.join("aivora.toml");

    // (b) the key itself, in a file only its owner can read.
    let inline = Answers {
        preset: 0,
        api_key: "sk-wizard-secret".to_string(),
        model: "deepseek-v4-1-flash".to_string(),
        context: Some(128_000),
        ..Answers::default()
    };
    let (id, profile) = profile_from(&inline);
    assert_eq!(
        id, PRESETS[0].id,
        "the row names the id `--provider` selects"
    );
    save(&path, &id, &profile).expect("the first profile is written");

    let cfg = AivoraConfig::load_from(&dir.0).expect("the file reads back");
    let saved = cfg.providers.get(&id).expect("the profile is under the id");
    assert_eq!(
        saved.base_url, PRESETS[0].base_url,
        "the row's own endpoint"
    );
    assert_eq!(saved.model, "deepseek-v4-1-flash");
    assert_eq!(saved.context_limit, Some(128_000));
    assert_eq!(saved.api_key, "sk-wizard-secret");
    assert!(
        saved.api_key_env.is_empty(),
        "a written key and a named variable are alternatives, never both"
    );
    assert_eq!(
        cfg.models().len(),
        1,
        "the panel lists the profile just added"
    );

    // (a) the name of a variable, and the key nowhere in the file.
    let named = Answers {
        preset: PRESETS.len(),
        base_url: "https://api.example.com/v1".to_string(),
        api_key_env: "MY_PROVIDER_KEY".to_string(),
        model: "some-model".to_string(),
        ..Answers::default()
    };
    let (id, profile) = profile_from(&named);
    assert_eq!(id, "example", "a custom endpoint is named after its host");
    save(&path, &id, &profile).expect("a second profile, a different id");

    let cfg = AivoraConfig::load_from(&dir.0).expect("the file reads back");
    let saved = cfg.providers.get(&id).expect("the custom profile is there");
    assert_eq!(saved.base_url, "https://api.example.com/v1");
    assert_eq!(
        saved.api_key_env, "MY_PROVIDER_KEY",
        "the variable it names"
    );
    assert!(saved.api_key.is_empty(), "no key in the file: {saved:?}");
    assert_eq!(saved.context_limit, None, "step 5 was left empty");
    assert_eq!(cfg.providers.len(), 2, "two ids, two tables");
}

/// Step 5 asks for both numbers — what goes in, what comes back — in the same
/// shorthand, and Enter at either writes no key at all. The test hands over what
/// the two questions hand over, parsed by the crate the questions use, so the
/// shorthand and the profile it reaches are one path.
#[test]
fn the_last_step_sets_both_the_window_and_the_answer_cap() {
    let dir = TempDir::new("setup-two-counts");
    let path = dir.0.join("aivora.toml");

    let answered = Answers {
        preset: 0,
        model: "deepseek-v4-1-flash".to_string(),
        context: parse_context_window("300k").expect("a shorthand window"),
        output: aivora_config::parse_output_tokens("8k").expect("a shorthand cap"),
        ..Answers::default()
    };
    let (id, profile) = profile_from(&answered);
    assert_eq!(profile.context_limit, Some(300_000));
    assert_eq!(profile.max_output_tokens, Some(8_000));
    save(&path, &id, &profile).expect("the profile is written");

    let cfg = AivoraConfig::load_from(&dir.0).expect("the file reads back");
    let saved = cfg.providers.get(&id).expect("the profile is under the id");
    assert_eq!(
        saved.context_limit,
        Some(300_000),
        "300k is what the window question typed"
    );
    assert_eq!(
        saved.max_output_tokens,
        Some(8_000),
        "8k is what the cap question typed"
    );

    // Enter at both questions: the documented default, which is no key for
    // either — not a line saying zero.
    let entered = Answers {
        preset: PRESETS.len(),
        base_url: "https://api.example.com/v1".to_string(),
        model: "some-model".to_string(),
        context: parse_context_window("").expect("an emptied window field"),
        output: aivora_config::parse_output_tokens("").expect("an emptied cap field"),
        ..Answers::default()
    };
    let (id, profile) = profile_from(&entered);
    assert_eq!(profile.context_limit, None);
    assert_eq!(profile.max_output_tokens, None);
    save(&path, &id, &profile).expect("the second profile is written");
    // The second profile's own table, which is the one both questions were
    // emptied for: the first profile keeps the two keys it was given.
    let text = std::fs::read_to_string(&path).expect("the file is readable");
    let table = text
        .split(&format!("[providers.{id}]"))
        .nth(1)
        .expect("the second profile's table");
    assert!(
        !table.contains("max_output_tokens") && !table.contains("context_limit"),
        "an emptied field wrote a key of its own:\n{table}"
    );
    let cfg = AivoraConfig::load_from(&dir.0).expect("reads back");
    assert_eq!(cfg.providers[&id].max_output_tokens, None);
    assert_eq!(cfg.providers[&id].context_limit, None);
}

/// An endpoint that needs no key is written as exactly that: an empty
/// `api_key_env`, which is the file's way of saying "send nothing", and not a
/// variable name that would send an empty bearer to a local server.
#[test]
fn an_endpoint_that_needs_no_key_is_saved_with_no_key_at_all() {
    let dir = TempDir::new("setup-no-key");
    let path = dir.0.join("aivora.toml");
    let answers = Answers {
        preset: local_row(),
        model: "local-model".to_string(),
        ..Answers::default()
    };
    let (id, profile) = profile_from(&answers);
    assert!(profile.api_key_env.is_empty(), "{profile:?}");
    assert!(profile.api_key.is_empty(), "{profile:?}");
    save(&path, &id, &profile).expect("written");

    let cfg = AivoraConfig::load_from(&dir.0).expect("the file reads back");
    let saved = cfg.providers.get(&id).expect("the profile is there");
    assert_eq!(saved.base_url, PRESETS[local_row()].base_url);
    assert!(saved.api_key_env.is_empty());
    assert!(saved.api_key.is_empty());
    assert_eq!(
        cfg.api_key_for(Some(saved)).expect("no key needed"),
        "",
        "a local endpoint runs with the empty key it asked for"
    );
}

/// Saving the same id twice edits the profile the first save wrote: the file keeps
/// one `[providers.<id>]`, and the model it names is the second one. A wizard
/// re-run on a configured machine must not grow a second row for the same
/// endpoint.
#[test]
fn saving_twice_edits_the_profile_it_wrote_the_first_time() {
    let dir = TempDir::new("setup-update");
    let path = dir.0.join("aivora.toml");
    let first = Answers {
        preset: 0,
        api_key: "sk-test".to_string(),
        model: "first-model".to_string(),
        ..Answers::default()
    };
    let (id, profile) = profile_from(&first);
    save(&path, &id, &profile).expect("the first save adds the profile");
    let cfg = AivoraConfig::load_from(&dir.0).expect("the file reads back");
    assert_eq!(cfg.models().len(), 1);
    assert_eq!(cfg.providers[&id].model, "first-model");

    let second = Answers {
        model: "second-model".to_string(),
        ..first
    };
    let (same_id, profile) = profile_from(&second);
    assert_eq!(same_id, id, "the same row is the same id");
    save(&path, &same_id, &profile).expect("the second save edits it");

    let cfg = AivoraConfig::load_from(&dir.0).expect("the file reads back");
    assert_eq!(cfg.models().len(), 1, "one profile, not two: {cfg:?}");
    assert_eq!(cfg.providers[&id].model, "second-model");
}

/// Step 5's three answers: a count said in thousands, one said in millions, and
/// nothing at all — which writes no key, because a profile that states no window
/// is sized from the endpoint, and the wizard must not freeze today's answer into
/// the file.
#[test]
fn the_context_window_step_writes_what_was_typed_and_nothing_when_left_empty() {
    let dir = TempDir::new("setup-window");
    let path = dir.0.join("aivora.toml");
    for (typed, window) in [
        ("128k", Some(128_000u32)),
        ("1m", Some(1_000_000)),
        ("", None),
    ] {
        let answers = Answers {
            preset: 0,
            api_key: "sk-test".to_string(),
            model: "a-model".to_string(),
            // The step's own parser, so the test and the question accept the same
            // shapes.
            context: parse_context_window(typed).expect("a window the step accepts"),
            ..Answers::default()
        };
        assert_eq!(answers.context, window, "{typed:?}");
        let (id, profile) = profile_from(&answers);
        save(&path, &id, &profile).expect("written");
        let cfg = AivoraConfig::load_from(&dir.0).expect("the file reads back");
        assert_eq!(cfg.providers[&id].context_limit, window, "{typed:?}");
    }

    // The last answer emptied the field, and an emptied field is an absent key
    // rather than a zero the loader would refuse.
    let text = std::fs::read_to_string(&path).expect("the file");
    assert!(!text.contains("context_limit"), "{text}");
}

/// Every row of the preset table is a usable answer by itself: a name to save
/// under, an endpoint to call, a line saying what it is — and no two rows claiming
/// the same name, which would make the fourth choice quietly overwrite the first.
#[test]
fn every_preset_names_a_distinct_endpoint() {
    for (at, preset) in PRESETS.iter().enumerate() {
        assert!(!preset.id.trim().is_empty(), "{preset:?}");
        assert!(
            preset.base_url.starts_with("http://") || preset.base_url.starts_with("https://"),
            "{}: {}",
            preset.id,
            preset.base_url
        );
        assert!(!preset.label.trim().is_empty(), "{}", preset.id);
        // The row's one line is a sentence, so it comes from the table of words
        // rather than from the row: both languages have one, and neither is empty.
        for lang in [Lang::En, Lang::Vi] {
            assert!(
                !crate::lang::setup::preset::note(lang, at).trim().is_empty(),
                "{} has no note in {lang:?}",
                preset.id
            );
        }
    }
    let mut ids: Vec<&str> = PRESETS.iter().map(|preset| preset.id).collect();
    let offered = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), offered, "two rows share an id: {ids:?}");

    // The four kinds the first screen promises: a vendor endpoint, a large public
    // one, an aggregating gateway, and a local server with no key.
    assert!(
        PRESETS
            .iter()
            .any(|preset| preset.id.contains("deepseek") && preset.needs_key),
        "DeepSeek is on the table"
    );
    assert!(
        PRESETS.iter().filter(|preset| preset.needs_key).count() >= 3,
        "three keyed endpoints at least"
    );
    assert!(
        PRESETS
            .iter()
            .any(|preset| preset.base_url.contains("localhost") && !preset.needs_key),
        "one local endpoint that needs no key"
    );
}

/// A listing that failed, timed out or came back empty is not the end of step 4:
/// it becomes the line that invites a model id to be typed, and the endpoint's own
/// words stay in it so a 401 and a timeout are told apart. This is the rule that
/// keeps the wizard alive on an endpoint with no `/models`.
#[test]
fn a_listing_that_fails_invites_a_typed_model_instead() {
    let (ids, note) = model_choices(
        Err("không tải được /models — HTTP 401".to_string()),
        Lang::Vi,
    );
    assert!(ids.is_empty());
    let note = note.expect("a line to show before the question");
    assert!(note.contains("gõ tay"), "{note}");
    assert!(
        note.contains("401"),
        "the endpoint's reason is kept: {note}"
    );

    let (ids, note) = model_choices(Ok(Vec::new()), Lang::Vi);
    assert!(ids.is_empty(), "an empty listing offers nothing");
    assert!(
        note.as_deref().is_some_and(|note| note.contains("gõ tay")),
        "{note:?}"
    );

    let listed = vec![("some-model".to_string(), Some(200_000))];
    let (ids, note) = model_choices(Ok(listed.clone()), Lang::Vi);
    assert_eq!(ids, listed);
    assert!(note.is_none(), "a listing needs no excuse: {note:?}");
}

/// Step 4 reads its list through the source it was handed, so where a list comes
/// from is the caller's decision — and a test's is a stub. This one answers in
/// terms of what it was asked, which is how the assertion knows the endpoint and
/// the key travelled; nothing here opens a socket.
#[tokio::test]
async fn the_model_step_asks_the_source_it_was_given() {
    struct Stub;

    impl ModelSource for Stub {
        fn list<'a>(
            &'a self,
            base_url: &'a str,
            api_key: &'a str,
            _lang: Lang,
        ) -> ModelListing<'a> {
            let answer = if base_url.is_empty() {
                Err("không có endpoint".to_string())
            } else {
                Ok(vec![(format!("{base_url}|{api_key}"), Some(128_000u32))])
            };
            Box::pin(async move { answer })
        }
    }

    let listed = model_choices(
        Stub.list("http://127.0.0.1:1/v1", "k-test", Lang::Vi).await,
        Lang::Vi,
    );
    assert_eq!(
        listed.0,
        vec![("http://127.0.0.1:1/v1|k-test".to_string(), Some(128_000u32))],
        "the question, and its key, reached the source"
    );
    assert!(listed.1.is_none());

    // A source that answers with a failure lands on the invitation, not on a
    // panic: the wizard's next step is a typed id either way.
    let failed = model_choices(Stub.list("", "k-test", Lang::Vi).await, Lang::Vi);
    assert!(failed.0.is_empty());
    assert!(failed
        .1
        .is_some_and(|note| note.contains("không có endpoint")));
}

/// A profile that landed in a file this run does not read is a failed setup,
/// and the message has to say both files: the one written and the one read.
///
/// The search order takes the first config that exists, whole, so a project
/// `aivora.toml` shadows the agent dir instead of merging with it. Naming only
/// the written file would point the reader at the one file where they have
/// already done what it asks.
#[test]
fn a_profile_written_under_a_shadowing_file_names_both_files() {
    let written = Path::new("C:/home/.aivora/config.toml");
    let shadowing = Path::new("C:/work/aivora.toml");

    let said = shadowed_profile_message(written, Some(shadowing));

    assert!(said.contains(&written.display().to_string()));
    assert!(said.contains(&shadowing.display().to_string()));
    // The fix is a table to add, or a file to take away.
    assert!(said.contains("[providers."));
    assert!(said.contains("remove it"));

    // No file at all read is a different report: nothing shadows, so the
    // written path is the thing to check.
    let unread = shadowed_profile_message(written, None);
    assert!(unread.contains("no config file"));
    assert!(unread.contains(&written.display().to_string()));
}

/// The seventh question writes the key it asks about, and only the two words that
/// are answers do.
///
/// Enter has to mean what an absent key means in the file, because the wizard and the
/// loader would otherwise disagree about the default and the question would write the
/// opposite of what it says. A word that is neither answer writes nothing and asks
/// again, which is why it is asserted on the file: the step must not pick a setting
/// for a reader who typed something else.
///
/// The resolver is not asserted on here — [`AivoraConfig::auto_update`] folds in
/// `AIVORA_NO_UPDATE_CHECK`, and that variable belongs to the process the tests share.
/// The file's own answer is what the wizard is responsible for, and it is the field.
#[test]
fn the_self_update_question_writes_the_answer_it_was_given() {
    let dir = TempDir::new("setup-auto-update");
    // The name the loader reads in a project directory, so the file the step wrote
    // is the file the next start loads — asserted through both, because a key
    // written into a name nothing reads is not a setting.
    let path = dir.0.join("aivora.toml");
    std::fs::write(&path, "").expect("an empty config");

    assert_eq!(
        auto_update_from(&path, "").expect("write the answer"),
        Some(true),
        "Enter is yes, because an absent key means yes"
    );
    assert_eq!(
        AivoraConfig::load_from(&dir.0)
            .expect("the config parses")
            .auto_update,
        Some(true),
        "and the file says so"
    );

    assert_eq!(
        auto_update_from(&path, " n ").expect("write the answer"),
        Some(false)
    );
    assert_eq!(
        AivoraConfig::load_from(&dir.0)
            .expect("the config parses")
            .auto_update,
        Some(false),
        "the file says no"
    );

    // Every spelling the wizard accepts, including the Vietnamese ones, and the
    // empty answer as the default.
    assert_eq!(auto_update_from(&path, "có").expect("write"), Some(true));
    assert_eq!(
        auto_update_from(&path, "không").expect("write"),
        Some(false)
    );
    assert_eq!(auto_update_from(&path, "y").expect("write"), Some(true));
    assert_eq!(
        auto_update_from(&path, "maybe").expect("no answer, so no write"),
        None,
        "a word that is neither answer asks again"
    );
    assert_eq!(
        AivoraConfig::load_from(&dir.0)
            .expect("the config parses")
            .auto_update,
        Some(true),
        "and the file is as the last answer left it"
    );
}
