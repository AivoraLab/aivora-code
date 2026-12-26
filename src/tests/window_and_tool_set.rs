/// The two options added for the harness comparison: the context window's tiers
/// and the tool set. Both are decided here, once, from the flag and the config —
/// so both are tested here, without a provider, a session or a turn.
use super::*;
use std::net::TcpListener;

fn args_with(window: Option<u32>, toolset: Option<&str>) -> Args {
    let mut args = Args::parse_from(["aivora"]);
    args.context_window = window;
    args.toolset = toolset.map(str::to_string);
    args
}

fn profile_with(window: Option<u32>) -> aivora_config::ProviderProfile {
    aivora_config::ProviderProfile {
        id: "local".to_string(),
        base_url: "http://127.0.0.1:1/v1".to_string(),
        api_key_env: String::new(),
        api_key: String::new(),
        model: "m".to_string(),
        context_limit: window,
        max_output_tokens: None,
        referer: String::new(),
        title: String::new(),
        reasoning_effort: String::new(),
    }
}

/// Resolve the window against `base_url`, on a runtime of this test's own.
fn window_for(
    args: &Args,
    cfg: &AivoraConfig,
    profile: Option<&aivora_config::ProviderProfile>,
    base_url: &str,
    model: &str,
) -> (u32, aivora_provider::WindowSource) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(resolve_context_window(
            args, cfg, profile, base_url, "sk-test", model,
        ))
}

/// A base URL nothing listens on: the `/models` probe answers "unknown"
/// immediately, which is what "the endpoint says nothing" looks like.
fn dead_end() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    format!("http://127.0.0.1:{port}/v1")
}

/// A value the user set wins, and the listing is not even asked for: a
/// request nobody needs is a request that can only go wrong or cost time.
#[test]
fn a_user_value_wins_and_the_listing_is_not_asked() {
    // A listener that is never accepted from: if a request were made, it
    // would be connected here.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base_url = format!(
        "http://127.0.0.1:{}/v1",
        listener.local_addr().unwrap().port()
    );
    let args = args_with(Some(48_000), None);
    let cfg = AivoraConfig::default();

    let (window, source) = window_for(&args, &cfg, None, &base_url, "acme-1");

    assert_eq!(window, 48_000);
    assert_eq!(source, aivora_provider::WindowSource::User);
    assert!(
        listener.accept().is_err(),
        "the probe must not run when the user already answered"
    );
}

/// A window written down beats the endpoint's own listing, and the more
/// specific of the two written-down windows wins: a profile that states its
/// own is a sentence about that one endpoint, while the config's key is the
/// default a profile with nothing to say inherits.
#[test]
fn the_profile_window_outranks_the_global_key_and_both_outrank_the_listing() {
    let args = args_with(None, None);
    let cfg = AivoraConfig {
        context_window: Some(64_000),
        ..AivoraConfig::default()
    };
    let (window, source) = window_for(&args, &cfg, None, &dead_end(), "gpt-4o");
    assert_eq!(
        (window, source),
        (64_000, aivora_provider::WindowSource::User)
    );

    // The flag outranks the config key.
    let args = args_with(Some(32_000), None);
    let (window, source) = window_for(&args, &cfg, None, &dead_end(), "gpt-4o");
    assert_eq!(
        (window, source),
        (32_000, aivora_provider::WindowSource::User)
    );

    // A profile that declares one is the user speaking too, and it is the
    // narrower statement: it outranks the global key.
    let args = args_with(None, None);
    let empty = AivoraConfig::default();
    let profile = profile_with(Some(16_384));
    let (window, source) = window_for(&args, &empty, Some(&profile), &dead_end(), "acme-1");
    assert_eq!(
        (window, source),
        (16_384, aivora_provider::WindowSource::User)
    );
    let (window, source) = window_for(&args, &cfg, Some(&profile), &dead_end(), "acme-1");
    assert_eq!(
        (window, source),
        (16_384, aivora_provider::WindowSource::User),
        "the profile's own window outranks the config's global key"
    );

    // The flag still outranks both of them, which is the whole point of
    // typing it on this run.
    let args = args_with(Some(32_000), None);
    let (window, _) = window_for(&args, &cfg, Some(&profile), &dead_end(), "acme-1");
    assert_eq!(window, 32_000);
}

/// With nobody saying anything, a model this build knows is sized from the
/// table — and that is a different tier from an assumption, so the run says
/// nothing about it.
#[test]
fn a_known_model_is_sized_from_the_table() {
    let args = args_with(None, None);
    let cfg = AivoraConfig::default();
    let (window, source) = window_for(&args, &cfg, None, &dead_end(), "claude-sonnet-4-5");
    assert_eq!(window, 200_000);
    assert_eq!(source, aivora_provider::WindowSource::Table);
    assert!(!source.needs_warning(), "a known model is not a guess");
}

/// A model nobody knows, on an endpoint that reports no window, ends in the
/// documented assumption — the one case the run warns about.
#[test]
fn an_unknown_model_ends_in_the_assumed_window() {
    let args = args_with(None, None);
    let cfg = AivoraConfig::default();
    let (window, source) = window_for(&args, &cfg, None, &dead_end(), "acme-1");
    assert_eq!(window, aivora_provider::ASSUMED_CONTEXT_WINDOW);
    assert_eq!(window, 128_000);
    assert_eq!(source, aivora_provider::WindowSource::Assumed);
    assert!(source.needs_warning());
}

/// The tool set comes from the flag, else the config, else today's `core`,
/// and a word neither of them may be is a usage error rather than a silent
/// fallback.
#[test]
fn the_tool_set_is_the_flag_then_the_config_then_core() {
    assert_eq!(
        resolve_tool_set(None, None).unwrap(),
        aivora_tools::ToolSet::Core,
        "a run that says nothing gets the reduced set"
    );
    assert_eq!(
        resolve_tool_set(None, Some("core")).unwrap(),
        aivora_tools::ToolSet::Core
    );
    assert_eq!(
        resolve_tool_set(None, Some("full")).unwrap(),
        aivora_tools::ToolSet::Full,
        "the config opts into the whole surface"
    );
    assert_eq!(
        resolve_tool_set(Some("core"), Some("full")).unwrap(),
        aivora_tools::ToolSet::Core,
        "the flag wins"
    );
    assert_eq!(
        resolve_tool_set(Some("full"), Some("core")).unwrap(),
        aivora_tools::ToolSet::Full,
        "and the flag wins the other way round too"
    );

    let error = resolve_tool_set(Some("minimal"), None).expect_err("not a set");
    let text = format!("{error:#}");
    assert!(text.contains("minimal"), "{text}");
    assert!(text.contains("full") && text.contains("core"), "{text}");
}

/// `core` is every mode's default and `full` is opt-in, in a `--print` run
/// and in a terminal session alike: the mode no longer reaches this
/// decision at all, which is why the same flag and config resolve to the same
/// set either way.
#[test]
fn core_is_the_default_in_every_mode_and_full_is_opt_in() {
    for print in [None, Some("hi")] {
        let mut args = Args::parse_from(["aivora"]);
        args.print = print.map(str::to_string);
        assert_eq!(
            resolve_tool_set(args.toolset.as_deref(), None).unwrap(),
            aivora_tools::ToolSet::Core,
            "no flag and no config is `core`, with print = {:?}",
            args.print
        );

        args.toolset = Some("full".to_string());
        assert_eq!(
            resolve_tool_set(args.toolset.as_deref(), None).unwrap(),
            aivora_tools::ToolSet::Full,
            "`--toolset full` is the whole surface, with print = {:?}",
            args.print
        );

        args.toolset = Some("core".to_string());
        assert_eq!(
            resolve_tool_set(args.toolset.as_deref(), Some("full")).unwrap(),
            aivora_tools::ToolSet::Core,
            "`--toolset core` stays valid, with print = {:?}",
            args.print
        );
    }
}

/// A profile with everything a test needs to tell two of them apart.
fn profile(id: &str, model: &str) -> ProviderProfile {
    ProviderProfile {
        id: id.to_string(),
        base_url: "http://127.0.0.1:1/v1".to_string(),
        api_key_env: String::new(),
        api_key: String::new(),
        model: model.to_string(),
        context_limit: None,
        max_output_tokens: None,
        referer: String::new(),
        title: String::new(),
        reasoning_effort: String::new(),
    }
}

/// A name the file does not hold is a miss, even when the file keeps the
/// legacy table. The fallback used to answer every unknown id with the
/// legacy values, so an edit of a profile that never existed started from
/// them and wrote them under a new name, and a delete refused on a config
/// that had nothing to refuse.
#[test]
fn an_unknown_profile_id_is_a_miss_even_with_the_legacy_table() {
    let cfg = AivoraConfig {
        provider: Some(profile(DEFAULT_PROFILE_ID, "legacy-model")),
        ..AivoraConfig::default()
    };
    assert!(
        profile_of(&cfg, "nonexistent").is_none(),
        "a miss is a miss, legacy table or not"
    );
    assert!(profile_of(&cfg, "").is_none(), "not even the empty id");
    // The one id the legacy table stands in for still finds it, which is what
    // the panel lists it under.
    let found = profile_of(&cfg, DEFAULT_PROFILE_ID).expect("the stand-in id names it");
    assert_eq!(found.model, "legacy-model");

    // A named table is found by its own name and never by the legacy one.
    let cfg = AivoraConfig {
        providers: [("named".to_string(), profile("named", "named-model"))]
            .into_iter()
            .collect(),
        provider: Some(profile(DEFAULT_PROFILE_ID, "legacy-model")),
        ..AivoraConfig::default()
    };
    assert_eq!(
        profile_of(&cfg, "named").expect("the named table").model,
        "named-model"
    );
    assert!(profile_of(&cfg, "other").is_none());
}
