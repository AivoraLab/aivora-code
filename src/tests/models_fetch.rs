use super::*;

/// A `/models` body in the OpenAI-compatible shape becomes ids, each with the
/// window it states under either of the two names vendors use for it.
#[test]
fn a_models_listing_is_read_into_ids_and_windows() {
    let body = r#"{"data":[
        {"id":"gpt-5","context_length":200000},
        {"id":"local","max_context_length":"8192"},
        {"id":"no-window"},
        {"id":"  "},
        {"id":"gpt-5","context_length":1}
    ]}"#;
    assert_eq!(
        parse_models(body, Lang::Vi).expect("a listing"),
        vec![
            ("gpt-5".to_string(), Some(200_000)),
            ("local".to_string(), Some(8192)),
            ("no-window".to_string(), None),
        ],
        "a second row for one id is the same row"
    );
}

/// Anything else is not a listing: a body that is not JSON, a JSON object with
/// no `data` array, and a `data` that is not an array.
#[test]
fn a_body_that_is_not_a_listing_is_refused() {
    for body in [
        "<html>proxy error</html>",
        r#"{"oops": true}"#,
        r#"{"data": "gpt-5"}"#,
        r#"{"data": null}"#,
    ] {
        let refused = parse_models(body, Lang::Vi).expect_err(body);
        assert!(!refused.is_empty(), "{body}");
    }
    // An empty list is a listing with nothing in it, which is an answer: the
    // caller says so rather than pretending the endpoint failed.
    assert_eq!(parse_models(r#"{"data":[]}"#, Lang::Vi), Ok(Vec::new()));
}

/// The URL is tried as the profile states it, and under `/v1` only when that
/// is somewhere else: a base URL that already ends in `/v1` is the file saying
/// which one it means.
#[test]
fn the_models_url_is_tried_as_stated_and_then_under_v1() {
    assert_eq!(
        models_urls("https://api.example.com/v1"),
        vec!["https://api.example.com/v1/models".to_string()]
    );
    assert_eq!(
        models_urls("  https://api.example.com/v1/  "),
        vec!["https://api.example.com/v1/models".to_string()]
    );
    assert_eq!(
        models_urls("https://api.example.com"),
        vec![
            "https://api.example.com/models".to_string(),
            "https://api.example.com/v1/models".to_string(),
        ]
    );
    // A profile pointed at the chat endpoint has its listing beside it.
    assert_eq!(
        models_urls("https://api.example.com/v1/chat/completions"),
        vec!["https://api.example.com/v1/models".to_string()]
    );
    assert!(models_urls("   ").is_empty(), "no endpoint, nothing to try");
}

/// A server that answers one request with `status` and `body`, and the URL it
/// answered on.
fn serve_once(status: &str, body: &str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let at = listener.local_addr().expect("the port it took");
    let status = status.to_string();
    let body = body.to_string();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buffer = [0u8; 2048];
            let _ = std::io::Read::read(&mut stream, &mut buffer);
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: \
                 {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, head.as_bytes());
            let _ = std::io::Write::write_all(&mut stream, body.as_bytes());
        }
    });
    format!("http://{at}/v1/models")
}

/// The fetch itself, against a server on this machine: a 200 becomes the ids,
/// and a 404 is the one line that says which URL said what — never a listing
/// parsed out of an error body.
#[test]
fn the_fetch_reads_an_answer_and_refuses_an_error_page() {
    let body = r#"{"data":[{"id":"gpt-5","context_length":200000}]}"#;
    let ok = serve_once("200 OK", body);
    let ids = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(fetch_model_ids(std::slice::from_ref(&ok), "", Lang::Vi))
        .expect("a listing");
    assert_eq!(ids, vec![("gpt-5".to_string(), Some(200_000))]);

    // A 404 that happens to carry a body shaped like a listing is still a
    // 404: the status decides, not the text.
    let missing = serve_once("404 Not Found", body);
    let refused = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(fetch_model_ids(&[missing], "", Lang::Vi))
        .expect_err("a 404 is not a listing");
    assert!(refused.contains("404"), "{refused}");
}

/// The key the form's variable names, or the profile's own: a variable nobody
/// set is the mistake worth reporting, and an endpoint that needs no key is
/// the one case where nothing is missing.
#[test]
fn the_fetch_uses_the_variable_the_form_names_or_the_profiles_key() {
    let cfg = AivoraConfig {
        providers: [
            (
                "env".to_string(),
                ProviderProfile {
                    id: "env".to_string(),
                    base_url: String::new(),
                    api_key_env: "AIVORA_TEST_UNSET_KEY".to_string(),
                    api_key: String::new(),
                    model: String::new(),
                    context_limit: None,
                    max_output_tokens: None,
                    referer: String::new(),
                    title: String::new(),
                    reasoning_effort: String::new(),
                },
            ),
            (
                "inline".to_string(),
                ProviderProfile {
                    id: "inline".to_string(),
                    base_url: String::new(),
                    api_key_env: "AIVORA_TEST_INLINE_KEY".to_string(),
                    api_key: "sk-inline".to_string(),
                    model: String::new(),
                    context_limit: None,
                    max_output_tokens: None,
                    referer: String::new(),
                    title: String::new(),
                    reasoning_effort: String::new(),
                },
            ),
        ]
        .into_iter()
        .collect(),
        ..AivoraConfig::default()
    };

    let refused = fetch_api_key(&cfg, "AIVORA_TEST_UNSET_KEY", Lang::En)
        .expect_err("a variable nobody set is not a key");
    assert!(refused.contains("AIVORA_TEST_UNSET_KEY"), "{refused}");
    assert_eq!(
        fetch_api_key(&cfg, "AIVORA_TEST_INLINE_KEY", Lang::En).expect("the profile carries one"),
        "sk-inline"
    );
    assert_eq!(
        fetch_api_key(&cfg, "", Lang::En).expect("a local endpoint needs no key"),
        ""
    );
}

/// A key pasted into the form's key cell is the key the request carries.
///
/// The cell takes three shapes and the fetch has to read it the way the way the
/// write path does. Handing a pasted key to the loader as though it were a
/// variable's name made every fetch from a form holding one fail with a refusal
/// about a field the reader had not touched — the request had the key in hand and
/// asked a question about it instead of using it.
#[test]
fn a_pasted_key_is_the_key_the_fetch_uses() {
    let cfg = AivoraConfig {
        providers: [(
            "inline".to_string(),
            ProviderProfile {
                id: "inline".to_string(),
                base_url: "https://example.invalid/v1".to_string(),
                api_key_env: "AIVORA_TEST_INLINE_KEY".to_string(),
                api_key: "sk-kept-in-the-file".to_string(),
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

    // (1) A key typed over the variable's name: no variable, no profile lookup.
    let pasted =
        fetch_api_key(&cfg, "sk-pasted-1234567890", Lang::En).expect("a pasted key is a key");
    assert_eq!(pasted, "sk-pasted-1234567890");
    assert!(
        !pasted.contains("api_key_env"),
        "the loader's refusal must not be what a pasted key gets: {pasted}"
    );

    // (2) A variable's name: the profile that names it still answers with the key
    // it keeps in the file, which is the case of editing such a profile.
    assert_eq!(
        fetch_api_key(&cfg, "AIVORA_TEST_INLINE_KEY", Lang::En).expect("the profile carries one"),
        "sk-kept-in-the-file"
    );

    // (3) A name nobody set and no profile carries: the answer names the variable,
    // so a reader can tell this apart from the two cases above.
    let refused = fetch_api_key(&cfg, "AIVORA_TEST_UNSET_KEY", Lang::En)
        .expect_err("a variable nobody set is not a key");
    assert!(refused.contains("AIVORA_TEST_UNSET_KEY"), "{refused}");
    assert!(
        !refused.contains("looks like a key"),
        "this is a missing variable, not a key in the wrong field: {refused}"
    );

    // And something that is neither a name nor a key is refused by the same rule
    // the write path uses, rather than reaching the loader.
    let neither = fetch_api_key(&cfg, "not a name", Lang::En).expect_err("neither shape");
    assert!(neither.contains("not a name"), "{neither}");
}

/// An endpoint the form has not named is not asked: the answer is the one line
/// that says so, and no connection leaves the process.
#[test]
fn a_form_with_no_endpoint_asks_nothing() {
    let dir = TempDir::new("panel-no-endpoint");
    std::fs::write(dir.0.join("aivora.toml"), "max_rounds = 2\n").expect("a config");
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
        aivora_tui::UiRequest::FetchModels {
            base_url: "   ".to_string(),
            api_key_env: "ANY_KEY".to_string(),
        },
    );

    let note = match rx.try_recv() {
        Ok(aivora_tui::UiEvent::ModelsFetched { ids, note }) => {
            assert!(ids.is_empty(), "nothing was listed by nothing");
            note.expect("the line that says why")
        }
        _ => panic!("no answer left the binary"),
    };
    assert!(note.contains("base url"), "{note}");
}
