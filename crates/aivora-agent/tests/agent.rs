//! Independent behavior tests for the turn loop. The agent holds a
//! concrete provider (no trait to inject a fake through), so these
//! script a fake provider at the HTTP layer: a local stub on
//! 127.0.0.1 answering OpenAI-compatible SSE, one scripted response
//! per request. Assertions cover the outcome, the emitted protocol
//! events, the history, and what the model is told next.

use aivora_agent::{Agent, Approval, PreToolVerdict};
use aivora_gate::{Decision, Gate, Mode};
use aivora_protocol::{Event, StopReason};
use aivora_provider::{Message, OpenAiCompatibleProvider};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Stub {
    base_url: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

fn stub(bodies: Vec<String>) -> Stub {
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
            if let Some(body) = request.split("\r\n\r\n").nth(1) {
                if let Ok(v) = serde_json::from_str::<Value>(body) {
                    seen.lock().unwrap().push(v);
                }
            }
            let body = &bodies[i.min(bodies.len() - 1)];
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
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
fn text_reply(text: &str) -> String {
    sse(&[
        json!({"choices": [{"delta": {"content": text}, "finish_reason": "stop"}],
                 "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}}),
    ])
}
fn tool_reply(id: &str, name: &str, arguments: Value) -> String {
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": id, "function": {"name": name, "arguments": arguments.to_string()}}
        ]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

struct Harness {
    agent: Agent,
    history: Vec<Message>,
    events: Arc<Mutex<Vec<Event>>>,
}
impl Harness {
    fn new(stub: &Stub, max_rounds: usize) -> Self {
        Self::with_base_url(&stub.base_url, max_rounds)
    }
    fn with_base_url(base_url: &str, max_rounds: usize) -> Self {
        let provider = OpenAiCompatibleProvider::new(base_url, "sk-test", "test-model");
        let mut agent = Agent::new(provider, max_rounds);
        agent.streaming = false;
        agent.session_id = Some("test-session".to_string());
        Self {
            agent,
            history: vec![Message::system("you are a test agent")],
            events: Arc::new(Mutex::new(Vec::new())),
        }
    }
    fn turn(
        &mut self,
        input: &str,
        approve: &mut dyn FnMut(&str, &Value) -> Approval,
    ) -> aivora_agent::TurnReport {
        let events = self.events.clone();
        let mut emit = move |e: Event| events.lock().unwrap().push(e);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(
                self.agent
                    .run_turn_detailed(&mut self.history, input, &mut emit, approve),
            )
            .expect("turn succeeds")
    }
    fn tool_results(&self) -> Vec<String> {
        self.history
            .iter()
            .filter(|m| m.role == "tool")
            .filter_map(|m| m.content.clone())
            .collect()
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("aivora-agent-test-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn plain_text_turn_outcome_events_and_history() {
    let stub = stub(vec![text_reply("hello there")]);
    let mut h = Harness::new(&stub, 3);
    let outcome = h.turn("hi", &mut |_, _| Approval::Deny);
    assert_eq!(outcome.text, "hello there");
    assert_eq!(outcome.stop().as_str(), "end_turn");
    assert!(!outcome.stats.empty_final);
    assert_eq!(outcome.stats.tools_run, 0);
    assert_eq!(h.agent.last_outcome.as_ref().unwrap().text, "hello there");
    let events = h.events.lock().unwrap();
    let tags: Vec<&str> = events.iter().map(|e| e.type_tag()).collect();
    assert_eq!(tags.first(), Some(&"turn_started"));
    assert!(tags.contains(&"user_message"));
    assert!(tags.contains(&"usage"));
    assert!(tags.contains(&"assistant_message"));
    assert_eq!(tags.last(), Some(&"turn_ended"));
    assert_eq!(
        h.history.last().unwrap().content.as_deref(),
        Some("hello there")
    );
}

#[test]
fn gate_deny_reaches_model_as_error_text() {
    let dir = temp_dir("deny");
    let target = dir.join("x.txt").to_string_lossy().to_string();
    let stub = stub(vec![
        tool_reply("c1", "write", json!({"path": target, "content": "data"})),
        text_reply("understood, not writing"),
    ]);
    let mut h = Harness::new(&stub, 3);
    // Ask mode: write asks, approver says no.
    let outcome = h.turn("write it", &mut |_, _| Approval::Deny);
    assert_eq!(outcome.stats.tools_run, 0);
    assert_eq!(outcome.stats.tools_denied, 1);
    assert!(!dir.join("x.txt").exists(), "denied tool must not run");
    let results = h.tool_results();
    assert_eq!(results.len(), 1);
    assert!(
        results[0].contains("denied by permission gate"),
        "{}",
        results[0]
    );
    // The denial is what the model sees on the next request.
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let second = requests[1].to_string();
    assert!(second.contains("denied by permission gate"), "{second}");
    assert!(
        second.contains("\"tool_call_id\":\"c1\""),
        "paired by id: {second}"
    );
    // Gate event + failed tool result were emitted.
    let events = h.events.lock().unwrap();
    assert!(events.iter().any(|e| matches!(
        e,
        Event::ToolGate { decision, .. } if decision == "deny"
    )));
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::ToolResult { ok: false, .. })));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_approver_deny_reason_reaches_model() {
    let stub = stub(vec![
        tool_reply("c1", "bash", json!({"command": "cargo test"})),
        text_reply("ok"),
    ]);
    let mut h = Harness::new(&stub, 3);
    h.agent.gate.set_approver_available(false);
    let mut approve_calls = 0;
    let outcome = h.turn("run tests", &mut |_, _| {
        approve_calls += 1;
        Approval::Once
    });
    assert_eq!(outcome.stats.tools_denied, 1);
    assert_eq!(approve_calls, 0, "nobody to ask: callback not consulted");
    let results = h.tool_results();
    assert!(results[0].contains("no approver"), "{}", results[0]);
    assert!(
        results[0].contains("--yes"),
        "hint reaches model: {}",
        results[0]
    );
}

#[test]
fn allowed_read_tool_executes_and_result_returns() {
    let dir = temp_dir("read");
    let file = dir.join("note.txt");
    std::fs::write(&file, "the secret word is banana").unwrap();
    let stub = stub(vec![
        tool_reply("c1", "read", json!({"path": file.to_string_lossy()})),
        text_reply("it says banana"),
    ]);
    let mut h = Harness::new(&stub, 3);
    let outcome = h.turn("read the note", &mut |_, _| Approval::Deny);
    assert_eq!(outcome.stats.tools_run, 1);
    assert_eq!(outcome.stats.tools_denied, 0);
    assert!(h.tool_results()[0].contains("banana"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn malformed_tool_call_bounces_without_asking() {
    let stub = stub(vec![
        tool_reply("c1", "read", json!({})), // missing path
        text_reply("sorry"),
    ]);
    let mut h = Harness::new(&stub, 3);
    let mut approve_calls = 0;
    let outcome = h.turn("read something", &mut |_, _| {
        approve_calls += 1;
        Approval::Once
    });
    assert_eq!(outcome.stats.tools_run, 0);
    assert_eq!(outcome.stats.tool_errors, 1);
    assert_eq!(
        approve_calls, 0,
        "user is never asked to approve a malformed call"
    );
    assert!(
        h.tool_results()[0].contains("invalid arguments"),
        "{}",
        h.tool_results()[0]
    );
}

#[test]
fn always_approval_grants_the_group_for_the_session() {
    let dir = temp_dir("always");
    let a = dir.join("a.txt").to_string_lossy().to_string();
    let b = dir.join("b.txt").to_string_lossy().to_string();
    let stub = stub(vec![
        tool_reply("c1", "write", json!({"path": a, "content": "1"})),
        tool_reply("c2", "write", json!({"path": b, "content": "2"})),
        text_reply("both written"),
    ]);
    let mut h = Harness::new(&stub, 5);
    let mut approve_calls = 0;
    let outcome = h.turn("write both", &mut |_, _| {
        approve_calls += 1;
        Approval::Always
    });
    assert_eq!(outcome.stats.tools_run, 2);
    assert_eq!(
        approve_calls, 1,
        "second write covered by the session grant"
    );
    assert!(dir.join("a.txt").exists() && dir.join("b.txt").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn max_rounds_cap_then_final_tool_less_call() {
    let dir = temp_dir("rounds");
    let file = dir.join("note.txt");
    std::fs::write(&file, "x").unwrap();
    let read = tool_reply("c1", "read", json!({"path": file.to_string_lossy()}));
    let stub = stub(vec![read.clone(), read, text_reply("summary of findings")]);
    let mut h = Harness::new(&stub, 2);
    let outcome = h.turn("keep reading", &mut |_, _| Approval::Once);
    assert_eq!(outcome.stop().as_str(), "max_turn_requests");
    assert_eq!(outcome.text, "summary of findings");
    assert_eq!(outcome.stats.tools_run, 2);
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 3, "2 tool rounds + 1 final call");
    assert!(requests[0].get("tools").is_some());
    assert!(
        requests[2].get("tools").is_none(),
        "final call offers no tools"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_final_is_flagged() {
    let stub = stub(vec![text_reply("")]);
    let mut h = Harness::new(&stub, 3);
    let outcome = h.turn("say nothing", &mut |_, _| Approval::Once);
    assert!(outcome.stats.empty_final);
    assert_eq!(outcome.stop().as_str(), "end_turn");
    assert_eq!(outcome.stats.tools_run, 0);
    // A notice explains the empty final to the surface.
    assert!(h.events.lock().unwrap().iter().any(|e| matches!(
        e,
        Event::Notice { text, .. } if text.contains("empty final")
    )));
}

#[test]
fn refusal_text_surfaces_as_final() {
    let body = sse(&[
        json!({"choices": [{"delta": {"refusal": "I cannot do that."}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "refusal"}]}),
    ]);
    let stub = stub(vec![body]);
    let mut h = Harness::new(&stub, 3);
    let outcome = h.turn("do the thing", &mut |_, _| Approval::Once);
    assert_eq!(outcome.text, "I cannot do that.");
    assert_eq!(outcome.stop().as_str(), "refusal");
    assert!(!outcome.stats.empty_final);
}

#[test]
fn truncated_reply_auto_continues() {
    let truncated = sse(&[
        json!({"choices": [{"delta": {"content": "first half "}, "finish_reason": "length"}]}),
    ]);
    let stub = stub(vec![truncated, text_reply("second half")]);
    let mut h = Harness::new(&stub, 3);
    let outcome = h.turn("write a lot", &mut |_, _| Approval::Once);
    assert_eq!(outcome.text, "first half second half");
    assert_eq!(outcome.stats.continuations, 1);
    assert_eq!(outcome.stop().as_str(), "end_turn");
    // The continuation prompt is scratch-only, never persisted.
    assert!(!h.history.iter().any(|m| {
        m.content
            .as_deref()
            .unwrap_or("")
            .contains("cut off by the output limit")
    }));
}

#[test]
fn streaming_emits_chunks_between_started_and_ended() {
    let body = sse(&[
        json!({"choices": [{"delta": {"reasoning_content": "thinking"}}]}),
        json!({"choices": [{"delta": {"content": "visible"}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "stop"}]}),
    ]);
    let stub = stub(vec![body]);
    let mut h = Harness::new(&stub, 3);
    h.agent.streaming = true;
    let outcome = h.turn("hi", &mut |_, _| Approval::Once);
    assert_eq!(outcome.text, "visible");
    let events = h.events.lock().unwrap();
    let tags: Vec<&str> = events.iter().map(|e| e.type_tag()).collect();
    let started = tags.iter().position(|t| *t == "message_started").unwrap();
    let thought = tags.iter().position(|t| *t == "thought_chunk").unwrap();
    let chunk = tags.iter().position(|t| *t == "message_chunk").unwrap();
    let ended = tags.iter().position(|t| *t == "message_ended").unwrap();
    assert!(
        started < thought && thought < chunk && chunk < ended,
        "{tags:?}"
    );
}

#[test]
fn read_only_gate_blocks_write_without_approver_prompt() {
    let dir = temp_dir("readonly");
    let target = dir.join("x.txt").to_string_lossy().to_string();
    let stub = stub(vec![
        tool_reply("c1", "write", json!({"path": target, "content": "data"})),
        text_reply("cannot write in this mode"),
    ]);
    let mut h = Harness::new(&stub, 3);
    h.agent.gate = Gate::default().with_mode(Mode::ReadOnly);
    let mut approve_calls = 0;
    let outcome = h.turn("write it", &mut |_, _| {
        approve_calls += 1;
        Approval::Once
    });
    assert_eq!(outcome.stats.tools_denied, 1);
    assert_eq!(
        approve_calls, 0,
        "a deny verdict never reaches the approver"
    );
    assert!(!dir.join("x.txt").exists());
    assert_eq!(h.agent.gate.log().last().unwrap().decision, Decision::Deny);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A cancel between tool calls must end the turn cleanly: no orphan
/// tool call in the transcript (a strict provider would 400 on the
/// next request), a `turn_ended` event, and a `Cancelled` report — the
/// turn future is never dropped mid-flight.
#[test]
fn cancelled_turn_closes_the_transcript_and_reports_cancelled() {
    let dir = temp_dir("cancel-turn");
    let first = dir.join("a.txt");
    let second = dir.join("b.txt");
    std::fs::write(&first, "a").unwrap();
    std::fs::write(&second, "b").unwrap();
    let body = sse(&[
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": "call_a", "function": {"name": "read", "arguments": json!({"path": first.to_string_lossy()}).to_string()}}
        ]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 1, "id": "call_b", "function": {"name": "read", "arguments": json!({"path": second.to_string_lossy()}).to_string()}}
        ]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ]);
    let stub = stub(vec![body, text_reply("must not be reached")]);
    let mut h = Harness::new(&stub, 3);

    // Cancel while the first call is being decided, so the second one is
    // still pending when the loop notices.
    let token = h.agent.begin_turn();
    let hook_token = token.clone();
    h.agent.set_pre_tool_hook(move |_, _, _| {
        hook_token.cancel();
        PreToolVerdict::Allow
    });

    let report = h.turn("read both files", &mut |_, _| Approval::Once);

    assert_eq!(report.stop(), StopReason::Cancelled);
    assert!(report.text.is_empty());
    assert_eq!(report.stats.tools_run, 1, "the first call still ran");
    assert_eq!(report.stats.tool_errors, 1, "the second was answered");

    // The turn said how it ended.
    let events = h.events.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::TurnEnded { stop, .. } if stop == "cancelled")),
        "turn_ended must carry the cancelled stop"
    );
    let answered: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolResult { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answered, vec!["call_a", "call_b"], "no orphan tool call");
    drop(events);

    // Every call has a result message in the transcript, and the turn did
    // not ask the model for another round.
    let results = h.tool_results();
    assert_eq!(results.len(), 2);
    assert!(
        results
            .iter()
            .any(|r| r.contains("cancelled before this call could run")),
        "{results:?}"
    );
    assert_eq!(stub.requests.lock().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A cancel while the provider request is in flight drops the
/// connection and ends the turn: the agent does not sit waiting for an
/// endpoint that already owes it an answer.
#[test]
fn cancel_mid_request_ends_the_turn_immediately() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = read_request(&mut stream);
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        let _ = stream.write_all(head.as_bytes());
        let first = format!(
            "data: {}\n\n",
            json!({"choices": [{"delta": {"content": "x"}}]})
        );
        let _ = stream.write_all(first.as_bytes());
        let _ = stream.flush();
        // Silence: the body ends only when the client goes away.
        let mut buf = [0u8; 64];
        let _ = stream.read(&mut buf);
    });

    let mut h = Harness::with_base_url(&format!("http://127.0.0.1:{port}/v1"), 3);
    let token = h.agent.begin_turn();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        token.cancel();
    });

    let start = std::time::Instant::now();
    let report = h.turn("hello", &mut |_, _| Approval::Deny);
    let took = start.elapsed();

    assert_eq!(report.stop(), StopReason::Cancelled);
    assert!(report.text.is_empty(), "no partial reply is recorded");
    assert!(took < Duration::from_secs(2), "turn waited {took:?}");
    let events = h.events.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::TurnEnded { stop, .. } if stop == "cancelled")),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::AssistantMessage { .. })),
        "the abandoned reply is not announced"
    );
}
