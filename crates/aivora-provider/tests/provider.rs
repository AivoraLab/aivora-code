//! Independent behavior tests for the provider layer. The SSE decoder
//! and stream accumulator are private, so these drive the public API
//! against a local stub HTTP server on 127.0.0.1 (no external network)
//! and assert on assembled responses, emitted deltas, and the request
//! the provider actually sends.

use aivora_provider::*;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One scripted response: status, content type, body, extra headers.
type Responses = Vec<(u16, &'static str, String, Vec<(&'static str, String)>)>;

struct Stub {
    base_url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

/// Serve `responses` (status, content-type, body) in order, one per
/// connection; the last response repeats if more requests arrive.
/// Bodies are written in small pieces to exercise incremental decoding.
fn stub(responses: Vec<(u16, &'static str, String)>) -> Stub {
    stub_with_headers(
        responses
            .into_iter()
            .map(|(status, ctype, body)| (status, ctype, body, Vec::new()))
            .collect(),
    )
}

/// [`stub`] with extra response headers per entry, for things like
/// `Retry-After`.
fn stub_with_headers(responses: Responses) -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    std::thread::spawn(move || {
        for (i, stream) in listener.incoming().enumerate() {
            let mut stream = match stream {
                Ok(s) => s,
                Err(_) => break,
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            let request = read_request(&mut stream);
            seen.lock().unwrap().push(request);
            let (status, ctype, body, extra) = &responses[i.min(responses.len() - 1)];
            let mut head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n",
                body.len()
            );
            for (name, value) in extra {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
            head.push_str("\r\n");
            let _ = stream.write_all(head.as_bytes());
            for piece in body.as_bytes().chunks(7) {
                if stream.write_all(piece).is_err() {
                    break;
                }
                let _ = stream.flush();
            }
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    Stub {
        base_url: format!("http://127.0.0.1:{port}/v1"),
        requests,
    }
}

fn read_request(stream: &mut std::net::TcpStream) -> String {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let len = text[..head_end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buf.len() >= head_end + 4 + len {
                        break;
                    }
                }
            }
        }
    }
    String::from_utf8_lossy(&buf).to_string()
}

fn sse(chunks: &[Value]) -> String {
    let mut out = String::new();
    for c in chunks {
        out.push_str(&format!("data: {c}\n\n"));
    }
    out.push_str("data: [DONE]\n\n");
    out
}
fn delta(d: Value) -> Value {
    json!({"choices": [{"delta": d}]})
}
fn provider(stub: &Stub) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::new(&stub.base_url, "sk-test-key-123", "test-model")
}
fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}
fn chat(stub: &Stub) -> (ChatResponse, Vec<StreamEvent>) {
    let p = provider(stub);
    let mut events = Vec::new();
    let resp = block_on(async {
        p.chat_stream(&[Message::user("hi")], &[], &mut |e| events.push(e))
            .await
    })
    .expect("chat succeeds");
    (resp, events)
}

// ------------------------------------------------------------------ basics

#[test]
fn streaming_text_usage_and_done_ordering() {
    let body = sse(&[
        delta(json!({"content": "Hel"})),
        delta(json!({"content": "lo"})),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}}),
    ]);
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let (resp, events) = chat(&stub);
    assert_eq!(resp.content.as_deref(), Some("Hello"));
    assert_eq!(resp.finish_reason, FinishReason::EndTurn);
    assert_eq!(resp.finish_reason_raw.as_deref(), Some("stop"));
    let usage = resp.usage.unwrap();
    assert_eq!(
        (usage.input_tokens, usage.output_tokens, usage.total_tokens),
        (10, 5, 15)
    );
    // Deltas in wire order; Usage once, then Done, at the very end.
    assert_eq!(events[0], StreamEvent::TextDelta { text: "Hel".into() });
    assert!(matches!(events[events.len() - 2], StreamEvent::Usage(_)));
    assert_eq!(
        events[events.len() - 1],
        StreamEvent::Done {
            finish_reason: FinishReason::EndTurn
        }
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, StreamEvent::Usage(_)))
            .count(),
        1
    );
}

#[test]
fn request_shape_stream_options_tools_and_auth() {
    let body = sse(&[json!({"choices": [{"delta": {"content": "ok"}, "finish_reason": "stop"}]})]);
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let p = provider(&stub);
    let tools = vec![json!({"type": "function", "function": {"name": "read"}})];
    let options = ChatOptions {
        max_tokens: Some(99),
        temperature: Some(0.5),
        ..ChatOptions::default()
    };
    let mut events = Vec::new();
    block_on(async {
        p.chat_stream_with_options(&[Message::user("hi")], &tools, &options, &mut |e| {
            events.push(e)
        })
        .await
    })
    .unwrap();
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let req = &requests[0];
    assert!(req.starts_with("POST /v1/chat/completions"), "{req:.80}");
    assert!(
        req.to_ascii_lowercase()
            .contains("authorization: bearer sk-test-key-123"),
        "{req:.300}"
    );
    let body: Value = serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["model"], json!("test-model"));
    assert_eq!(body["stream"], json!(true));
    assert_eq!(body["stream_options"]["include_usage"], json!(true));
    assert_eq!(body["tools"][0]["function"]["name"], json!("read"));
    assert_eq!(body["max_tokens"], json!(99));
    assert_eq!(body["temperature"], json!(0.5));
    assert_eq!(body["messages"][0]["content"], json!("hi"));
}

/// Endpoints that only reason when asked (Agnes) get the switch when the
/// profile sets one, and the plain body when it does not.
#[test]
fn reasoning_effort_is_sent_only_when_asked_for() {
    let body = sse(&[json!({"choices": [{"delta": {"content": "ok"}, "finish_reason": "stop"}]})]);
    let stub = stub(vec![(200, "text/event-stream", body)]);

    let asked = OpenAiCompatibleProvider::new(&stub.base_url, "sk-test-key-123", "test-model")
        .with_reasoning_effort(" HIGH ");
    block_on(async { asked.chat(&[Message::user("hi")], &[]).await }).unwrap();

    let blank = OpenAiCompatibleProvider::new(&stub.base_url, "sk-test-key-123", "test-model")
        .with_reasoning_effort("  ");
    block_on(async { blank.chat(&[Message::user("hi")], &[]).await }).unwrap();

    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let sent = |request: &str| -> Value {
        serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap()
    };
    assert_eq!(sent(&requests[0])["reasoning_effort"], json!("high"));
    assert!(
        sent(&requests[1]).get("reasoning_effort").is_none(),
        "an unset profile must send no switch: {}",
        sent(&requests[1])
    );
}

/// The profile's answer cap reaches the request, and only when it should: a call
/// that names none of its own (every ordinary turn) sends the profile's, a profile
/// that states none sends no field at all, and a call that does name one — the
/// summariser, with a budget of its own — gets exactly what it asked for rather
/// than the profile's bound.
#[test]
fn the_profiles_output_cap_is_sent_unless_the_call_states_its_own() {
    let body = sse(&[json!({"choices": [{"delta": {"content": "ok"}, "finish_reason": "stop"}]})]);
    let stub = stub(vec![(200, "text/event-stream", body)]);

    // The cap a profile with `max_output_tokens = 20000` is built with, on the
    // path an ordinary turn takes: `chat`, which names no options at all.
    let capped = provider(&stub).with_max_output_tokens(Some(20_000));
    block_on(async { capped.chat(&[Message::user("hi")], &[]).await }).unwrap();

    // The same call on a profile that states no cap: byte for byte what this
    // provider sent before the key existed.
    let uncapped = provider(&stub).with_max_output_tokens(None);
    block_on(async { uncapped.chat(&[Message::user("hi")], &[]).await }).unwrap();

    // A call with a budget of its own wins over the profile's.
    let asked = ChatOptions {
        max_tokens: Some(1_234),
        ..ChatOptions::default()
    };
    block_on(async {
        capped
            .chat_with_options(&[Message::user("hi")], &[], &asked)
            .await
    })
    .unwrap();

    // And taking the profile's cap away puts the request back to sending none,
    // which is what a panel moving to a profile without one asks for.
    let mut cleared = capped.clone();
    cleared.set_max_output_tokens(None);
    block_on(async { cleared.chat(&[Message::user("hi")], &[]).await }).unwrap();

    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    let sent = |request: &str| -> Value {
        serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap()
    };
    assert_eq!(
        sent(&requests[0])["max_tokens"],
        json!(20_000),
        "the profile's cap is the one an ordinary turn sends"
    );
    assert!(
        sent(&requests[1]).get("max_tokens").is_none(),
        "a profile with no cap must send no field: {}",
        sent(&requests[1])
    );
    assert_eq!(
        sent(&requests[2])["max_tokens"],
        json!(1_234),
        "a call's own budget wins over the profile's"
    );
    assert!(
        sent(&requests[3]).get("max_tokens").is_none(),
        "a cleared cap must send nothing: {}",
        sent(&requests[3])
    );
}

#[test]
fn empty_api_key_sends_no_auth_header_and_omits_tools() {
    let body = sse(&[json!({"choices": [{"delta": {"content": "ok"}, "finish_reason": "stop"}]})]);
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let p = OpenAiCompatibleProvider::new(&stub.base_url, "", "local-model");
    block_on(async { p.chat(&[Message::user("hi")], &[]).await }).unwrap();
    let requests = stub.requests.lock().unwrap();
    assert!(
        !requests[0].to_ascii_lowercase().contains("authorization"),
        "{}",
        requests[0]
    );
    let body: Value = serde_json::from_str(requests[0].split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert!(body.get("tools").is_none(), "empty tools omitted: {body}");
    assert!(body.get("max_tokens").is_none());
}

// ------------------------------------------------------- SSE wire handling

#[test]
fn sse_crlf_keepalives_and_non_json_pings() {
    let body = concat!(
        ": keepalive\r\n\r\n",
        "event: message\r\nid: 1\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\r\n\r\n",
        "data: plain-text-ping\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"b\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let (resp, _) = chat(&stub);
    assert_eq!(resp.content.as_deref(), Some("ab"));
}

#[test]
fn sse_multi_line_data_and_unterminated_tail() {
    // One event split over two data: lines; final event has no
    // trailing blank line and no [DONE] — finish_reason ends it.
    let body = concat!(
        "data: {\"choices\":[{\"delta\":\n",
        "data: {\"content\":\"joined\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}",
    )
    .to_string();
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let (resp, _) = chat(&stub);
    assert_eq!(resp.content.as_deref(), Some("joined"));
    assert_eq!(resp.finish_reason, FinishReason::EndTurn);
}

#[test]
fn done_marker_without_finish_reason_completes() {
    let stub = stub(vec![(
        200,
        "text/event-stream",
        sse(&[delta(json!({"content": "x"}))]),
    )]);
    let (resp, _) = chat(&stub);
    assert_eq!(resp.content.as_deref(), Some("x"));
    assert_eq!(resp.finish_reason, FinishReason::EndTurn);
    assert_eq!(resp.finish_reason_raw, None);
}

#[test]
fn stream_ending_mid_generation_is_an_error() {
    let body = format!("data: {}\n\n", delta(json!({"content": "partial"})));
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let p = provider(&stub);
    let mut events = Vec::new();
    let err = block_on(async {
        p.chat_stream(&[Message::user("hi")], &[], &mut |e| events.push(e))
            .await
    })
    .expect_err("truncated transport must fail");
    assert!(
        format!("{err:#}").contains("without a finish reason"),
        "{err:#}"
    );
    // Partial text was delivered, then exactly one Error event.
    assert!(events.contains(&StreamEvent::TextDelta {
        text: "partial".into()
    }));
    assert!(matches!(events.last(), Some(StreamEvent::Error { .. })));
}

// ------------------------------------------------------------ wrong answer

/// A `base_url` missing its `/v1`, or a proxy serving its own site, answers
/// `200` with a page. That has to be reported as a page rather than as an
/// empty stream, and the report carries neither the page's text nor the key
/// the request sent.
#[test]
fn html_page_answer_is_reported_as_a_page() {
    let page = "<!DOCTYPE html>\n<html lang=\"en\"><body>\
                <h1>Acme API portal</h1>\
                <p>Create a key, then call /v1/chat/completions.</p>\
                </body></html>";
    for (content_type, body) in [
        ("text/html; charset=utf-8", page.to_string()),
        // A header that does not admit to being a page, and whitespace
        // ahead of the marker: the opening bytes already said it.
        ("text/plain", format!("  \n\t{page}")),
    ] {
        let stub = stub(vec![(200, content_type, body)]);
        let p = provider(&stub);
        let mut events = Vec::new();
        let err = block_on(async {
            p.chat_stream(&[Message::user("hi")], &[], &mut |e| events.push(e))
                .await
        })
        .expect_err("a page is not an answer");
        let shown = format!("{err:#}");
        assert!(
            shown.contains("HTML page rather than an API stream"),
            "{content_type}: {shown}"
        );
        assert!(
            shown.contains(&format!("{}/chat/completions", stub.base_url)),
            "{content_type} must name the URL it asked: {shown}"
        );
        assert!(
            shown.contains("base_url is probably missing /v1"),
            "{content_type}: {shown}"
        );
        assert!(
            !shown.contains("Acme API portal"),
            "the page itself must not be quoted: {shown}"
        );
        assert!(!shown.contains("sk-test-key-123"), "key leaked: {shown}");
        match events.last() {
            Some(StreamEvent::Error { message }) => {
                assert!(!message.contains("sk-test-key-123"), "{message}")
            }
            other => panic!("expected Error event, got {other:?}"),
        }
    }
}

/// The case the check sits beside still belongs to the stream: a well-formed
/// event stream ending with neither a finish reason nor `[DONE]` says
/// exactly what it said before, and the bytes read to look at the body still
/// reach the caller as the stream's first deltas.
#[test]
fn unfinished_event_stream_still_blames_the_stream() {
    let body = format!("data: {}\n\n", delta(json!({"content": "partial answer"})));
    let stub = stub(vec![(200, "text/event-stream; charset=utf-8", body)]);
    let p = provider(&stub);
    let mut events = Vec::new();
    let err = block_on(async {
        p.chat_stream(&[Message::user("hi")], &[], &mut |e| events.push(e))
            .await
    })
    .expect_err("an unfinished stream is still an error");
    assert_eq!(
        format!("{err:#}"),
        "provider stream ended without a finish reason"
    );
    assert!(
        events.contains(&StreamEvent::TextDelta {
            text: "partial answer".into()
        }),
        "{events:?}"
    );
    assert!(matches!(events.last(), Some(StreamEvent::Error { .. })));
}

/// Neither an event stream nor a completion body: the report says which
/// `Content-Type` arrived and the start of what it carried, so a moved
/// endpoint is visible here instead of as an empty stream later.
#[test]
fn unexpected_content_type_is_named_with_a_short_body_start() {
    // Long enough to be cut, and multi-byte, so a cut on a byte boundary
    // would show: one é split in half stops the run from matching.
    let long = stub(vec![(200, "application/x-unknown-page", "é".repeat(400))]);
    let p = provider(&long);
    let err = block_on(async {
        p.chat_stream(&[Message::user("hi")], &[], &mut |_| {})
            .await
    })
    .expect_err("an unknown body shape must fail");
    let shown = format!("{err:#}");
    assert!(shown.contains("application/x-unknown-page"), "{shown}");
    assert!(
        shown.contains(&"é".repeat(200)),
        "the first two hundred characters are quoted whole: {shown}"
    );
    assert!(
        !shown.contains(&"é".repeat(201)),
        "and no more than two hundred: {shown}"
    );

    // Whatever the body holds, the key stays out of the message.
    let echoing = stub(vec![(
        200,
        "text/x-unknown",
        "sk-test-key-123 served a plain-text notice".to_string(),
    )]);
    let p = provider(&echoing);
    let err = block_on(async {
        p.chat_stream(&[Message::user("hi")], &[], &mut |_| {})
            .await
    })
    .expect_err("an unknown body shape must fail");
    let shown = format!("{err:#}");
    assert!(shown.contains("text/x-unknown"), "{shown}");
    assert!(shown.contains("plain-text notice"), "{shown}");
    assert!(!shown.contains("sk-test-key-123"), "key leaked: {shown}");
}

#[test]
fn mid_stream_error_object_fails() {
    let body = sse(&[
        delta(json!({"content": "x"})),
        json!({"error": {"message": "upstream exploded"}}),
    ]);
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let p = provider(&stub);
    let mut events = Vec::new();
    let err = block_on(async {
        p.chat_stream(&[Message::user("hi")], &[], &mut |e| events.push(e))
            .await
    })
    .expect_err("error object must fail");
    assert!(format!("{err:#}").contains("upstream exploded"), "{err:#}");
    assert!(matches!(events.last(), Some(StreamEvent::Error { .. })));
}

#[test]
fn http_error_status_reports_without_leaking_key() {
    // Even if the provider echoes the key back in its error body.
    let stub = stub(vec![(
        401,
        "application/json",
        "bad key sk-test-key-123".to_string(),
    )]);
    let p = provider(&stub);
    let mut events = Vec::new();
    let err = block_on(async {
        p.chat_stream(&[Message::user("hi")], &[], &mut |e| events.push(e))
            .await
    })
    .expect_err("401 must fail");
    let shown = format!("{err:#}");
    assert!(shown.contains("401"), "{shown}");
    assert!(!shown.contains("sk-test-key-123"), "key leaked: {shown}");
    match events.last() {
        Some(StreamEvent::Error { message }) => {
            assert!(!message.contains("sk-test-key-123"), "{message}")
        }
        other => panic!("expected Error event, got {other:?}"),
    }
}

// ---------------------------------------------------- reasoning separation

#[test]
fn reasoning_never_mixes_into_visible_text() {
    let body = sse(&[
        delta(json!({"reasoning_content": "plan A "})),
        delta(json!({"reasoning": "plan B"})),
        // Both spellings in one delta: counted once, not doubled.
        delta(json!({"reasoning_content": "same", "reasoning": "same"})),
        delta(json!({"content": "answer"})),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ]);
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let (resp, events) = chat(&stub);
    assert_eq!(resp.content.as_deref(), Some("answer"));
    assert_eq!(resp.reasoning_content.as_deref(), Some("plan A plan Bsame"));
    assert!(events.contains(&StreamEvent::ThinkingDelta {
        text: "plan A ".into()
    }));
    assert!(!events.contains(&StreamEvent::TextDelta {
        text: "plan A ".into()
    }));
}

#[test]
fn refusal_text_kept_apart() {
    let body = sse(&[
        delta(json!({"refusal": "I cannot help with that."})),
        json!({"choices": [{"delta": {}, "finish_reason": "refusal"}]}),
    ]);
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let (resp, events) = chat(&stub);
    assert_eq!(resp.refusal.as_deref(), Some("I cannot help with that."));
    assert_eq!(resp.content, None);
    assert_eq!(resp.finish_reason, FinishReason::Refusal);
    assert!(events
        .iter()
        .any(|e| matches!(e, StreamEvent::RefusalDelta { .. })));
}

// ------------------------------------------------------------- tool calls

/// Some endpoints leak the tool call as markup in `content` instead of
/// sending a `tool_calls` array. The provider has to recover it and never
/// show the markup, on both separator spellings.
#[test]
fn leaked_call_markup_becomes_a_tool_call() {
    for sigil in [
        "|DSML|",
        "\u{FF5C}DSML\u{FF5C}",
        "\u{FF5C}\u{FF5C}DSML\u{FF5C}\u{FF5C}",
    ] {
        let open = format!("<{sigil}function_calls>");
        let close = format!("</{sigil}function_calls>");
        let invoke = format!(
            "<{sigil}invoke name=\"bash\">\
             <{sigil}parameter name=\"command\" string=\"true\">ls -la</{sigil}parameter>\
             </{sigil}invoke>"
        );
        let body = sse(&[
            delta(json!({"content": "hello "})),
            delta(json!({"content": format!("{open}{invoke}{close}")})),
            delta(json!({"content": " bye"})),
            json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        ]);
        let stub = stub(vec![(200, "text/event-stream", body)]);
        let (resp, events) = chat(&stub);

        assert_eq!(resp.content.as_deref(), Some("hello  bye"), "{sigil}");
        assert_eq!(resp.finish_reason, FinishReason::ToolCalls);
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].name, "bash");
        assert_eq!(resp.tool_calls[0].arguments, json!({"command": "ls -la"}));
        assert!(
            resp.tool_calls[0].id.starts_with("dsml_call_"),
            "{}",
            resp.tool_calls[0].id
        );
        // Echo-ready for the assistant turn.
        let raw = resp.raw_tool_calls.expect("raw array");
        assert_eq!(raw[0]["type"], json!("function"));
        assert_eq!(raw[0]["function"]["name"], json!("bash"));
        // No fragment ever carried the markup to a surface.
        let shown: String = events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(shown, "hello  bye");
        assert!(!shown.contains("DSML"), "{shown}");
        assert!(events.iter().any(|e| matches!(
            e,
            StreamEvent::ToolCallDelta { name: Some(name), .. } if name == "bash"
        )));
    }
}

/// The same leak also arrives as `<|DSML| calls>`, with a space after the
/// separator and a shorter block name. One live session showed it in the
/// transcript as raw text, so the whole path is covered here: no text delta
/// may carry the markup and the call has to come back real.
#[test]
fn spaced_leak_spelling_becomes_a_tool_call() {
    for sigil in [
        "|DSML|",
        "\u{FF5C}DSML\u{FF5C}",
        "\u{FF5C}\u{FF5C}DSML\u{FF5C}\u{FF5C}",
    ] {
        let body = sse(&[
            delta(json!({"content": "checking "})),
            delta(json!({"content": format!("<{sigil} calls>\n")})),
            delta(json!({"content": format!("<{sigil} invoke name=\"bash\">\n")})),
            delta(json!({"content": format!(
                "<{sigil} parameter name=\"command\" string=\"true\">dir /b</{sigil} parameter>\n"
            )})),
            delta(json!({"content": format!("</{sigil} invoke>\n</{sigil} calls>")})),
            json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
        ]);
        let stub = stub(vec![(200, "text/event-stream", body)]);
        let (resp, events) = chat(&stub);

        assert_eq!(resp.content.as_deref(), Some("checking "), "{sigil}");
        assert_eq!(resp.finish_reason, FinishReason::ToolCalls, "{sigil}");
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].name, "bash");
        assert_eq!(resp.tool_calls[0].arguments, json!({"command": "dir /b"}));
        let shown: String = events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(shown, "checking ", "no markup reached a surface");
    }
}

#[test]
fn tool_call_fragments_accumulate_across_interleaving() {
    let body = sse(&[
        delta(json!({"tool_calls": [
            {"index": 0, "id": "c1", "function": {"name": "re", "arguments": "{\"pa"}}
        ]})),
        delta(json!({"tool_calls": [
            {"index": 1, "id": "c2", "function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}}
        ]})),
        delta(json!({"tool_calls": [
            {"index": 0, "function": {"name": "ad", "arguments": "th\":\"a.rs\"}"}}
        ]})),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ]);
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let (resp, events) = chat(&stub);
    assert_eq!(resp.finish_reason, FinishReason::ToolCalls);
    assert_eq!(resp.tool_calls.len(), 2);
    assert_eq!(resp.tool_calls[0].id, "c1");
    assert_eq!(resp.tool_calls[0].name, "read", "name fragments join");
    assert_eq!(resp.tool_calls[0].arguments, json!({"path": "a.rs"}));
    assert_eq!(resp.tool_calls[0].arguments_raw, "{\"path\":\"a.rs\"}");
    assert_eq!(resp.tool_calls[1].name, "bash");
    // Raw array is echo-ready: ids, type, argument text verbatim.
    let raw = resp.raw_tool_calls.unwrap();
    assert_eq!(raw[0]["type"], json!("function"));
    assert_eq!(
        raw[0]["function"]["arguments"],
        json!("{\"path\":\"a.rs\"}")
    );
    assert_eq!(raw[1]["id"], json!("c2"));
    assert!(events
        .iter()
        .any(|e| matches!(e, StreamEvent::ToolCallDelta { index: 1, .. })));
}

#[test]
fn tool_call_without_id_gets_synthesized_id_and_bad_json_falls_back() {
    let body = sse(&[
        delta(json!({"tool_calls": [
            {"index": 0, "function": {"name": "bash", "arguments": "{\"command\":"}}
        ]})),
        json!({"choices": [{"delta": {}, "finish_reason": "length"}]}),
    ]);
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let (resp, _) = chat(&stub);
    assert!(resp.is_truncated());
    assert_eq!(resp.tool_calls[0].id, "call_0");
    assert_eq!(
        resp.tool_calls[0].arguments,
        json!({}),
        "truncated JSON -> {{}}"
    );
    assert_eq!(resp.tool_calls[0].arguments_raw, "{\"command\":");
}

// ------------------------------------------------------------------- usage

#[test]
fn usage_variants_across_providers() {
    // DeepSeek-style cache hit field, no total.
    let body = sse(&[
        json!({"choices": [{"delta": {"content": "x"}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {
            "prompt_tokens": 100, "completion_tokens": 20, "prompt_cache_hit_tokens": 80}}),
    ]);
    let stub1 = stub(vec![(200, "text/event-stream", body)]);
    let (resp, _) = chat(&stub1);
    let u = resp.usage.unwrap();
    assert_eq!(u.cached_input_tokens(), 80);
    assert_eq!(u.total_tokens, 120, "total computed when unreported");

    // input/output naming with nested details.
    let body = sse(&[
        json!({"choices": [{"delta": {"content": "x"}, "finish_reason": "stop"}]}),
        json!({"choices": [], "usage": {
            "input_tokens": 50, "output_tokens": 9,
            "input_tokens_details": {"cached_tokens": 30},
            "output_tokens_details": {"reasoning_tokens": 4},
            "total_tokens": 59}}),
    ]);
    let stub2 = stub(vec![(200, "text/event-stream", body)]);
    let (resp, _) = chat(&stub2);
    let u = resp.usage.unwrap();
    assert_eq!(
        (
            u.input_tokens,
            u.output_tokens,
            u.cached_tokens,
            u.reasoning_tokens
        ),
        (50, 9, 30, 4)
    );
}

// ---------------------------------------------------------- finish reasons

#[test]
fn finish_reason_mapping() {
    for (raw, want, name) in [
        ("stop", FinishReason::EndTurn, "end_turn"),
        ("length", FinishReason::MaxTokens, "max_tokens"),
        ("tool_calls", FinishReason::ToolCalls, "tool_calls"),
        ("function_call", FinishReason::ToolCalls, "tool_calls"),
        ("content_filter", FinishReason::Refusal, "refusal"),
        ("error", FinishReason::Error, "error"),
        (
            "weird_reason",
            FinishReason::Other("weird_reason".into()),
            "other",
        ),
    ] {
        let body = sse(&[json!({"choices": [{"delta": {"content": "x"}, "finish_reason": raw}]})]);
        let stub = stub(vec![(200, "text/event-stream", body)]);
        let (resp, _) = chat(&stub);
        assert_eq!(resp.finish_reason, want, "raw {raw}");
        assert_eq!(resp.finish_reason.as_str(), name);
        assert_eq!(resp.finish_reason_raw.as_deref(), Some(raw));
    }
    // `stop` carrying tool calls still means ToolCalls.
    let body = sse(&[
        delta(json!({"tool_calls": [
            {"index": 0, "id": "c", "function": {"name": "ls", "arguments": "{}"}}
        ]})),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ]);
    let stub = stub(vec![(200, "text/event-stream", body)]);
    let (resp, _) = chat(&stub);
    assert_eq!(resp.finish_reason, FinishReason::ToolCalls);
}

// ------------------------------------------------------ non-streaming body

#[test]
fn non_streaming_json_body_fallback() {
    let body = json!({
        "choices": [{
            "message": {
                "content": "done",
                "reasoning_content": "thought",
                "tool_calls": [{
                    "id": "c9", "type": "function",
                    "function": {"name": "bash", "arguments": "{\"command\":\"ls\"}"}
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": {"prompt_tokens": 3, "completion_tokens": 4, "total_tokens": 7}
    })
    .to_string();
    let stub = stub(vec![(200, "application/json", body)]);
    let (resp, events) = chat(&stub);
    assert_eq!(resp.content.as_deref(), Some("done"));
    assert_eq!(resp.reasoning_content.as_deref(), Some("thought"));
    assert_eq!(resp.tool_calls[0].arguments, json!({"command": "ls"}));
    assert_eq!(resp.usage.unwrap().total_tokens, 7);
    assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));
}

// ------------------------------------------------------------ public types

#[test]
fn debug_output_redacts_api_key() {
    let p = OpenAiCompatibleProvider::new("https://example.invalid/v1/", "sk-secret-xyz", "m");
    let shown = format!("{p:?}");
    assert!(!shown.contains("sk-secret-xyz"), "{shown}");
    assert_eq!(
        p.base_url, "https://example.invalid/v1",
        "trailing slash trimmed"
    );
    let cfg = ProviderConfig::new("https://example.invalid/v1", "sk-secret-xyz", "m")
        .with_header_timeout(Duration::from_secs(5));
    assert!(!format!("{cfg:?}").contains("sk-secret-xyz"));
    assert_eq!(cfg.header_timeout, Duration::from_secs(5));
    assert_eq!(p.header_timeout(), DEFAULT_HEADER_TIMEOUT);
    let p = p.with_header_timeout(Duration::from_secs(9));
    assert_eq!(p.header_timeout(), Duration::from_secs(9));
}

#[test]
fn message_echo_shapes() {
    let raw = json!([{"id": "c1", "type": "function",
                      "function": {"name": "read", "arguments": "{}"}}]);
    let assistant =
        Message::assistant_tool_calls(None, raw).with_reasoning_content(Some("plan".into()));
    let v = serde_json::to_value(&assistant).unwrap();
    assert_eq!(v["role"], json!("assistant"));
    assert_eq!(v["tool_calls"][0]["id"], json!("c1"));
    assert_eq!(v["reasoning_content"], json!("plan"));
    assert!(v.get("tool_call_id").is_none());

    let tool = Message::tool_result("c1", "ok");
    let v = serde_json::to_value(&tool).unwrap();
    assert_eq!(v["role"], json!("tool"));
    assert_eq!(v["tool_call_id"], json!("c1"));
    assert!(v.get("reasoning_content").is_none());
    assert!(v.get("tool_calls").is_none());

    // Saved messages from before reasoning echo existed still load.
    let old: Message = serde_json::from_str(r#"{"role":"user","content":"hi"}"#).unwrap();
    assert_eq!(old.content.as_deref(), Some("hi"));
    assert_eq!(Message::system("s").role, "system");
}

#[test]
fn chat_response_emptiness_and_truncation_flags() {
    let base = ChatResponse {
        content: None,
        reasoning_content: Some("thinking only".into()),
        refusal: None,
        tool_calls: vec![],
        raw_tool_calls: None,
        usage: None,
        finish_reason: FinishReason::EndTurn,
        finish_reason_raw: None,
    };
    assert!(base.is_empty(), "reasoning alone is not a reply");
    assert!(!base.is_truncated());
    let truncated = ChatResponse {
        finish_reason: FinishReason::MaxTokens,
        ..base.clone()
    };
    assert!(truncated.is_truncated());
    let with_text = ChatResponse {
        content: Some("hi".into()),
        ..base
    };
    assert!(!with_text.is_empty());
}

// ---------------------------------------------------------------- retrying

fn retrying(stub: &Stub) -> OpenAiCompatibleProvider {
    provider(stub).with_retry(3, Duration::from_millis(1))
}

fn ok_stream() -> String {
    sse(&[json!({
        "choices": [{"delta": {"content": "ok"}, "finish_reason": "stop"}]
    })])
}

/// A transport hiccup or an overloaded endpoint is retried; the caller
/// sees one clean response, not a failure and not a duplicate error.
#[test]
fn transient_failures_are_retried() {
    let stub = stub(vec![
        (
            503,
            "application/json",
            "{\"error\":\"overloaded\"}".to_string(),
        ),
        (200, "text/event-stream", ok_stream()),
    ]);
    let p = retrying(&stub);
    let mut events = Vec::new();
    let resp = block_on(async {
        p.chat_stream(&[Message::user("hi")], &[], &mut |e| events.push(e))
            .await
    })
    .expect("retry recovers");
    assert_eq!(resp.content.as_deref(), Some("ok"));
    assert_eq!(stub.requests.lock().unwrap().len(), 2, "exactly one retry");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, StreamEvent::Error { .. })),
        "a retried attempt reports nothing to the surface"
    );
}

/// A rejected request is deterministic: retrying only wastes the turn.
#[test]
fn rejected_requests_are_never_retried() {
    for status in [400u16, 401, 404, 422] {
        let stub = stub(vec![(
            status,
            "application/json",
            "{\"error\":\"nope\"}".to_string(),
        )]);
        let p = retrying(&stub);
        let err = block_on(async { p.chat(&[Message::user("hi")], &[]).await })
            .expect_err("client error must fail");
        assert!(format!("{err:#}").contains(&status.to_string()), "{err:#}");
        assert_eq!(
            stub.requests.lock().unwrap().len(),
            1,
            "{status} must not be retried"
        );
    }
}

#[test]
fn retry_gives_up_after_the_attempt_budget() {
    let stub = stub(vec![(
        500,
        "application/json",
        "upstream fell over".to_string(),
    )]);
    let p = retrying(&stub);
    let err = block_on(async { p.chat(&[Message::user("hi")], &[]).await })
        .expect_err("a 500 that never recovers fails");
    assert!(format!("{err:#}").contains("500"), "{err:#}");
    assert_eq!(stub.requests.lock().unwrap().len(), 3, "3 attempts total");
}

/// A server hint wins over the computed backoff, bounded so no hint can
/// park a turn.
#[test]
fn retry_after_header_sets_the_wait() {
    let stub = stub_with_headers(vec![
        (
            429,
            "application/json",
            "{\"error\":\"slow down\"}".to_string(),
            vec![("retry-after", "0.05".to_string())],
        ),
        (200, "text/event-stream", ok_stream(), vec![]),
    ]);
    // Base delay far larger than the hint, so only the hint can pass.
    let p = provider(&stub).with_retry(2, Duration::from_secs(10));
    let start = std::time::Instant::now();
    let resp = block_on(async { p.chat(&[Message::user("hi")], &[]).await }).expect("recovers");
    assert_eq!(resp.content.as_deref(), Some("ok"));
    let waited = start.elapsed();
    assert!(waited >= Duration::from_millis(45), "waited {waited:?}");
    assert!(waited < Duration::from_secs(5), "hint beaten by base delay");
}

/// `stream_options` is optional in the spec; a proxy that rejects the
/// request over it gets one narrower resend instead of a failed turn.
#[test]
fn rejected_stream_options_is_retried_without_it() {
    let stub = stub(vec![
        (
            400,
            "application/json",
            "{\"error\":{\"message\":\"Unrecognized request argument supplied: stream_options\"}}"
                .to_string(),
        ),
        (200, "text/event-stream", ok_stream()),
    ]);
    let p = retrying(&stub);
    let resp =
        block_on(async { p.chat(&[Message::user("hi")], &[]).await }).expect("fallback works");
    assert_eq!(resp.content.as_deref(), Some("ok"));

    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let body_of = |req: &str| -> Value {
        serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap()
    };
    let first = body_of(&requests[0]);
    let second = body_of(&requests[1]);
    assert_eq!(first["stream_options"]["include_usage"], json!(true));
    assert!(
        second.get("stream_options").is_none(),
        "dropped on the resend: {second}"
    );
    assert_eq!(second["stream"], json!(true), "still streaming");
}

// --------------------------------------------------------- provider extras

/// Gemini's OpenAI-compatible port signs every call and rejects the next
/// request when the signature is dropped. It has to survive the echo.
#[test]
fn gemini_thought_signature_survives_the_echo() {
    let signature = json!({"google": {"thought_signature": "sig-abc"}});
    let body = sse(&[
        delta(json!({"tool_calls": [{
            "index": 0, "id": "c1", "type": "function",
            "function": {"name": "read", "arguments": ""},
            "extra_content": signature,
        }]})),
        delta(json!({"tool_calls": [
            {"index": 0, "function": {"arguments": "{\"path\":\"a.rs\"}"}}
        ]})),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ]);
    let stub1 = stub(vec![(200, "text/event-stream", body)]);
    let (resp, _) = chat(&stub1);

    assert_eq!(resp.tool_calls[0].arguments, json!({"path": "a.rs"}));
    let extra = resp.tool_calls[0].extra.as_ref().expect("signature kept");
    assert_eq!(
        extra["extra_content"]["google"]["thought_signature"],
        json!("sig-abc")
    );
    // The echo array carries it where it arrived, and the assistant
    // message serializes back to the same shape.
    let raw = resp.raw_tool_calls.clone().expect("raw array");
    assert_eq!(
        raw[0]["extra_content"]["google"]["thought_signature"],
        json!("sig-abc")
    );
    let echoed = serde_json::to_value(Message::assistant_tool_calls(None, raw)).unwrap();
    assert_eq!(
        echoed["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
        json!("sig-abc")
    );

    // Same for a plain JSON body.
    let body = json!({
        "choices": [{
            "message": {"content": null, "tool_calls": [{
                "id": "c2", "type": "function",
                "function": {"name": "bash", "arguments": "{}"},
                "extra_content": {"google": {"thought_signature": "sig-def"}},
            }]},
            "finish_reason": "tool_calls",
        }],
    })
    .to_string();
    let stub2 = stub(vec![(200, "application/json", body)]);
    let (resp, _) = chat(&stub2);
    let raw = resp.raw_tool_calls.expect("raw array");
    assert_eq!(
        raw[0]["extra_content"]["google"]["thought_signature"],
        json!("sig-def")
    );
}

#[test]
fn app_headers_are_sent_when_configured() {
    let stub = stub(vec![(200, "text/event-stream", ok_stream())]);
    let p = provider(&stub).with_app_headers("https://aivora.example", "Aivora Code");
    block_on(async { p.chat(&[Message::user("hi")], &[]).await }).expect("call succeeds");
    let requests = stub.requests.lock().unwrap();
    let lowered = requests[0].to_ascii_lowercase();
    assert!(
        lowered.contains("http-referer: https://aivora.example"),
        "{}",
        requests[0]
    );
    assert!(lowered.contains("x-title: aivora code"), "{}", requests[0]);
}

// ------------------------------------------------------------ cancellation

/// Cancelling drops the future; the connection has to go with it rather
/// than sitting out the provider's next byte.
#[test]
fn dropping_the_stream_closes_the_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let closed = Arc::new(Mutex::new(false));
    let observed = closed.clone();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = read_request(&mut stream);
        let head = "HTTP/1.1 200 X\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        let _ = stream.write_all(head.as_bytes());
        // One delta, then silence: the body ends only when the client
        // goes away.
        let first = format!("data: {}\n\n", delta(json!({"content": "x"})));
        let _ = stream.write_all(first.as_bytes());
        let _ = stream.flush();
        let mut buf = [0u8; 64];
        let _ = stream.read(&mut buf);
        *observed.lock().unwrap() = true;
    });

    let p = OpenAiCompatibleProvider::new(&format!("http://127.0.0.1:{port}/v1"), "k", "m");
    let messages = [Message::user("hi")];
    let mut deltas = 0usize;
    let mut on_event = |e: StreamEvent| {
        if matches!(e, StreamEvent::TextDelta { .. }) {
            deltas += 1;
        }
    };
    let start = std::time::Instant::now();
    block_on(async {
        tokio::select! {
            r = p.chat_stream(&messages, &[], &mut on_event) => {
                panic!("stream must not finish: {:?}", r.map(|r| r.content))
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    });
    assert_eq!(deltas, 1, "the delta before the cancel arrived");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "the cancel did not wait for the provider"
    );
    for _ in 0..200 {
        if *closed.lock().unwrap() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        *closed.lock().unwrap(),
        "the socket must close when the future is dropped"
    );
}

/// A context overflow reads differently at every vendor, and each one is what
/// triggers a compaction in the agent.
#[test]
fn context_overflows_are_recognised_across_vendors() {
    let overflows = [
        // OpenAI and Azure OpenAI
        "This model's maximum context length is 128000 tokens. However, your messages resulted in 140000 tokens.",
        "Error code: 400 - {'error': {'code': 'context_length_exceeded'}}",
        "invalid_request_error: model_context_window_exceeded",
        // DeepSeek / vLLM
        "This model's maximum context length is 65536 tokens",
        "The input length exceeds the context window of this model",
        // llama.cpp
        "the prompt is too long for this model",
        "input is too long (8000 tokens, max 4096)",
        // Ollama
        "string too long: input length exceeds the available context size",
        // Anthropic-compatible gateways
        "prompt is too long: 210000 tokens > 200000 maximum",
        // vLLM / TGI style
        "reduce the length of the messages and try again",
    ];
    for text in overflows {
        assert!(is_context_overflow_text(text), "{text}");
    }
}

/// A quota, a timeout or an auth failure says "tokens" and "long" too, and
/// compacting the conversation would fix none of them.
#[test]
fn quota_timeout_and_auth_errors_are_not_context_overflows() {
    let others = [
        "Rate limit reached for requests: too many tokens per minute",
        "tokens per minute limit exceeded",
        "requests per minute exceeded; reduce the length of your requests",
        "request timed out after 60s waiting for maximum context length",
        "Unauthorized: invalid api key",
        "error code: 400 - invalid temperature: only 1 is allowed for this model",
    ];
    for text in others {
        assert!(!is_context_overflow_text(text), "{text}");
    }
    assert!(!is_context_overflow_text(""));
}

// --------------------------------------------------------- model listings

/// Run the window probe against `stub` for `model`.
fn window_of(stub: &Stub, model: &str) -> Option<u32> {
    block_on(model_context_window(
        &stub.base_url,
        "sk-test-key-123",
        model,
    ))
}

/// A model listing that reports the window is read, whichever of the four field
/// names the vendor chose and whether the number sits on the entry or in its
/// metadata. The probe asks `GET {base}/models`, so what it reads is the listing
/// the endpoint actually serves.
#[test]
fn a_model_listing_reports_the_context_window() {
    let cases = [
        // OpenRouter and friends: the field sits on the entry.
        (
            json!({"data": [{"id": "big-model", "context_length": 131072}]}),
            Some(131_072),
        ),
        // vLLM: its own name for the same number.
        (
            json!({"data": [{"id": "big-model", "max_model_len": 32768}]}),
            Some(32_768),
        ),
        // The same number one level down.
        (
            json!({"data": [{"id": "big-model", "metadata": {"context_window": 200000}}]}),
            Some(200_000),
        ),
        // A numeric string is as good as a number.
        (
            json!({"data": [{"id": "big-model", "max_context_tokens": "65536"}]}),
            Some(65_536),
        ),
        // A listing without the usual envelope.
        (
            json!([{"id": "big-model", "context_length": 8192}]),
            Some(8192),
        ),
    ];
    for (listing, expected) in cases {
        let stub = stub(vec![(200, "application/json", listing.to_string())]);
        assert_eq!(window_of(&stub, "big-model"), expected, "{listing}");
        let requests = stub.requests.lock().unwrap();
        assert!(
            requests[0].starts_with("GET /v1/models HTTP/1.1"),
            "the probe asks the listing endpoint: {}",
            requests[0]
        );
    }
}

/// A listing holding several models is read for the one asked about, by id; a
/// model the endpoint does not list is not given another model's window.
#[test]
fn a_listing_is_read_for_the_model_asked_about() {
    let listing = json!({"data": [
        {"id": "small-model", "context_length": 8192},
        {"id": "big-model", "context_length": 131072}
    ]});
    let many = stub(vec![(200, "application/json", listing.to_string())]);
    assert_eq!(window_of(&many, "big-model"), Some(131_072));
    assert_eq!(
        window_of(&many, "BIG-MODEL"),
        Some(131_072),
        "ids are case-insensitive"
    );
    assert_eq!(window_of(&many, "unknown-model"), None);

    // An endpoint serving exactly one model cannot be reporting another's
    // window, so a mismatched id still answers.
    let single = json!({"data": [{"id": "served-model", "context_length": 4096}]});
    let only_one = stub(vec![(200, "application/json", single.to_string())]);
    assert_eq!(window_of(&only_one, "some-alias"), Some(4096));
}

/// A listing that carries no window field answers `None`: a model listing is
/// allowed to be just a list of ids, and guessing a number would be worse than
/// falling back to the caller's own table.
#[test]
fn a_listing_without_a_window_field_is_no_window() {
    for listing in [
        json!({"data": [{"id": "big-model", "object": "model"}]}),
        json!({"data": [{"id": "big-model", "context_length": 0}]}),
        json!({"data": [{"id": "big-model", "context_length": null}]}),
        json!({"object": "list"}),
        json!({"data": []}),
    ] {
        let stub = stub(vec![(200, "application/json", listing.to_string())]);
        assert_eq!(window_of(&stub, "big-model"), None, "{listing}");
    }
}

/// A rejected listing is no window and no error: a key the listing endpoint does
/// not accept must not stop a run that could have started without it.
#[test]
fn a_rejected_model_listing_is_no_window() {
    let stub = stub(vec![(
        500,
        "application/json",
        json!({"error": {"message": "internal error"}}).to_string(),
    )]);
    assert_eq!(window_of(&stub, "big-model"), None);
}

/// A body that is not JSON is no window either — a proxy's HTML error page or a
/// truncated response must read as "unknown", not as a failure.
#[test]
fn a_garbage_model_listing_is_no_window() {
    for body in [
        "<html><body>gateway error</body></html>".to_string(),
        "{\"data\": [{\"id\": \"big-model\", \"context_length\": ".to_string(),
        String::new(),
    ] {
        let stub = stub(vec![(200, "application/json", body)]);
        assert_eq!(window_of(&stub, "big-model"), None);
    }
}

/// An endpoint that is not listening is no window and no panic.
#[test]
fn an_unreachable_model_listing_is_no_window() {
    // A port that was bound and released: nothing answers on it.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let base_url = format!("http://127.0.0.1:{port}/v1");
    assert_eq!(
        block_on(model_context_window(
            &base_url,
            "sk-test-key-123",
            "big-model"
        )),
        None
    );
    assert_eq!(
        block_on(model_context_window("", "sk-test-key-123", "big-model")),
        None,
        "an empty base URL is not a request"
    );
}
