//! Independent behavior tests for the turn loop. The agent holds a
//! concrete provider (no trait to inject a fake through), so these
//! script a fake provider at the HTTP layer: a local stub on
//! 127.0.0.1 answering OpenAI-compatible SSE, one scripted response
//! per request. Assertions cover the outcome, the emitted protocol
//! events, the history, and what the model is told next.

use aivora_agent::{Agent, Approval, PreToolVerdict};
use aivora_gate::{Decision, Gate, Mode};
use aivora_protocol::{Event, PlanStatus, StopReason};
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

/// One assistant message calling several tools, in the model's own order.
fn tool_reply_many(calls: &[(&str, &str, Value)]) -> String {
    let deltas: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(index, (id, name, arguments))| {
            json!({
                "index": index,
                "id": id,
                "function": {"name": name, "arguments": arguments.to_string()},
            })
        })
        .collect();
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": deltas}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

/// [`stub`] that waits `delay` before answering the first request, so a run
/// budget can expire while the model call is in flight.
fn stub_delayed(bodies: Vec<String>, delay: Duration) -> Stub {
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
            if i == 0 {
                std::thread::sleep(delay);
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

struct Harness {
    agent: Agent,
    history: Vec<Message>,
    events: Arc<Mutex<Vec<Event>>>,
}
impl Harness {
    fn new(stub: &Stub, max_rounds: Option<usize>) -> Self {
        Self::with_base_url(&stub.base_url, max_rounds)
    }
    fn with_base_url(base_url: &str, max_rounds: Option<usize>) -> Self {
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
    /// A turn that keeps streaming and hands every emitted event to `watch`,
    /// so a test can act while the turn is still running.
    fn turn_watching(
        &mut self,
        input: &str,
        approve: &mut dyn FnMut(&str, &Value) -> Approval,
        watch: &mut (dyn FnMut(&Event) + Send),
    ) -> aivora_agent::TurnReport {
        let events = self.events.clone();
        let mut emit = move |e: Event| {
            watch(&e);
            events.lock().unwrap().push(e);
        };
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
    let mut h = Harness::new(&stub, Some(3));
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
        tool_reply(
            "c1",
            "write_file",
            json!({"path": target, "content": "data"}),
        ),
        text_reply("understood, not writing"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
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
        tool_reply("c1", "shell", json!({"command": "cargo test"})),
        text_reply("ok"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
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
    let dir = temp_dir("read_file");
    let file = dir.join("note.txt");
    std::fs::write(&file, "the secret word is banana").unwrap();
    let stub = stub(vec![
        tool_reply("c1", "read_file", json!({"path": file.to_string_lossy()})),
        text_reply("it says banana"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
    let outcome = h.turn("read the note", &mut |_, _| Approval::Deny);
    assert_eq!(outcome.stats.tools_run, 1);
    assert_eq!(outcome.stats.tools_denied, 0);
    assert!(h.tool_results()[0].contains("banana"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A model that asks for `read_lines` instead of a shell one-liner gets the same
/// treatment `read_file` gets: the gate allows it in read-only mode without
/// prompting, the call runs, the marker from the middle of a 3000-line file
/// reaches the transcript, and no tool call is left without a result.
#[test]
fn read_lines_tool_runs_in_read_only_mode_and_leaves_no_orphan_call() {
    let dir = temp_dir("read_lines-tool");
    let file = dir.join("big.txt");
    let body: String = (1..=3000)
        .map(|i| match i {
            2505 => "the marker word is papaya\n".to_string(),
            _ => format!("line {i}\n"),
        })
        .collect();
    std::fs::write(&file, &body).unwrap();
    let stub = stub(vec![
        tool_reply(
            "c1",
            "read_lines",
            json!({"path": file.to_string_lossy(), "ranges": [{"start": 2500, "end": 2510}]}),
        ),
        text_reply("it says papaya"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
    h.agent.gate = Gate::default().with_mode(Mode::ReadOnly);
    let mut approve_calls = 0;
    let outcome = h.turn("find the marker", &mut |_, _| {
        approve_calls += 1;
        Approval::Once
    });
    assert_eq!(
        outcome.stats.tools_run, 1,
        "read-only mode allows read_lines"
    );
    assert_eq!(outcome.stats.tools_denied, 0);
    assert_eq!(approve_calls, 0, "a read-only tool never asks");
    assert_eq!(h.agent.gate.log().last().unwrap().tool, "read_lines");
    assert_eq!(h.agent.gate.log().last().unwrap().decision, Decision::Allow);
    // The middle of the file is what the model sees on the next request.
    let results = h.tool_results();
    assert_eq!(results.len(), 1);
    assert!(
        results[0].contains("2505: the marker word is papaya"),
        "{}",
        results[0]
    );
    let second = stub.requests.lock().unwrap()[1].to_string();
    assert!(second.contains("the marker word is papaya"), "{second}");
    // Every tool call the turn announced was answered: a strict provider would
    // reject the next request otherwise.
    {
        let events = h.events.lock().unwrap();
        let called: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                Event::ToolCall { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        let answered: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                Event::ToolResult { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(called, vec!["c1"]);
        assert_eq!(called, answered, "no orphan tool call");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Stored session history calls the tools by their old names, so a model that
/// replays such a turn must still get a verdict, a run and a result paired to
/// its tool_call: an alias is not a broken call.
#[test]
fn a_tool_call_by_its_old_name_still_runs_and_is_answered() {
    let dir = temp_dir("alias-turn");
    let file = dir.join("note.txt");
    std::fs::write(&file, "the old name still works").unwrap();
    let stub = stub(vec![
        tool_reply_many(&[
            ("c1", "read", json!({"path": file.to_string_lossy()})),
            ("c2", "ls", json!({"path": dir.to_string_lossy()})),
        ]),
        text_reply("read through the alias"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
    let mut approve_calls = 0;

    let outcome = h.turn("read the old way", &mut |_, _| {
        approve_calls += 1;
        Approval::Once
    });

    assert_eq!(outcome.stats.tools_run, 2, "both aliases ran");
    assert_eq!(outcome.stats.tools_denied, 0);
    assert_eq!(outcome.stats.tool_errors, 0, "an alias is not a bad call");
    assert_eq!(approve_calls, 0, "a read never asks");
    // The gate decided them under the spelling the model used, and allowed both:
    // an alias is classified, not filed as an unknown tool.
    let log = h.agent.gate.log();
    let decided: Vec<(&str, Decision)> = log
        .iter()
        .map(|record| (record.tool.as_str(), record.decision))
        .collect();
    assert_eq!(
        decided,
        vec![("read", Decision::Allow), ("ls", Decision::Allow)],
        "the audit keeps the name the call was made with"
    );
    // Each call got its own result, and the old name's arguments reached the tool.
    let results = h.tool_results();
    assert_eq!(results.len(), 2);
    assert!(
        results[0].contains("the old name still works"),
        "{:?}",
        results[0]
    );
    assert!(results[1].contains("note.txt"), "{:?}", results[1]);
    let ids: Vec<&str> = h
        .history
        .iter()
        .filter_map(|message| message.tool_call_id.as_deref())
        .collect();
    assert_eq!(ids, vec!["c1", "c2"], "every call is answered, in order");
    let events = h.events.lock().unwrap();
    let called: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            Event::ToolCall { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    let answered: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            Event::ToolResult { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(called, vec!["c1", "c2"]);
    assert_eq!(called, answered, "no orphan tool call");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn malformed_tool_call_bounces_without_asking() {
    let stub = stub(vec![
        tool_reply("c1", "read_file", json!({})), // missing path
        text_reply("sorry"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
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
        tool_reply("c1", "write_file", json!({"path": a, "content": "1"})),
        tool_reply("c2", "write_file", json!({"path": b, "content": "2"})),
        text_reply("both written"),
    ]);
    let mut h = Harness::new(&stub, Some(5));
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
    let read = tool_reply("c1", "read_file", json!({"path": file.to_string_lossy()}));
    let stub = stub(vec![read.clone(), read, text_reply("summary of findings")]);
    let mut h = Harness::new(&stub, Some(2));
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

/// With no cap the turn runs every round the model asks for, and the stop is
/// whatever the model's last message says — loop has no per-turn cap either.
#[test]
fn no_cap_runs_every_round_the_model_asks_for() {
    let dir = temp_dir("uncapped");
    // Five different files, because five identical reads would be one call
    // repeated and the repeat rule would end the turn before the fifth round:
    // what is under test here is the cap, not the repeat guard.
    let mut bodies = (0..5)
        .map(|round| {
            let file = dir.join(format!("note{round}.txt"));
            std::fs::write(&file, format!("note {round}\n")).unwrap();
            tool_reply(
                &format!("c{round}"),
                "read_file",
                json!({"path": file.to_string_lossy()}),
            )
        })
        .collect::<Vec<String>>();
    bodies.push(text_reply("done reading"));
    let stub = stub(bodies);
    let mut h = Harness::new(&stub, None);

    let outcome = h.turn("keep reading", &mut |_, _| Approval::Once);

    assert_eq!(outcome.stats.tools_run, 5, "all five rounds ran");
    assert_eq!(
        outcome.stop().as_str(),
        "end_turn",
        "no cap, so the stop is the model's own"
    );
    assert_eq!(outcome.text, "done reading");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 6, "five tool rounds plus the answer");
    for request in requests.iter().take(5) {
        assert!(request.get("tools").is_some(), "tool rounds offer tools");
    }
    assert!(
        requests[5].get("tools").is_some(),
        "the answering round was not forced tool-less"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// One round is a real cap, not a floor: set it and the turn stops there.
#[test]
fn a_cap_of_one_round_stops_after_one_tool_round() {
    let dir = temp_dir("one-round");
    let file = dir.join("note.txt");
    std::fs::write(&file, "x").unwrap();
    let read = tool_reply("c1", "read_file", json!({"path": file.to_string_lossy()}));
    let stub = stub(vec![read, text_reply("wrapped up")]);
    let mut h = Harness::new(&stub, Some(1));

    let outcome = h.turn("read once", &mut |_, _| Approval::Once);

    assert_eq!(outcome.stats.tools_run, 1);
    assert_eq!(outcome.stop().as_str(), "max_turn_requests");
    assert_eq!(outcome.text, "wrapped up");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "one tool round + the final call");
    assert!(requests[1].get("tools").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A batch of read-only calls is preflighted in order, then runs together:
/// every call is announced before any result, and the results still come back
/// in the order the model asked for.
#[test]
fn a_read_only_batch_runs_together_and_keeps_its_order() {
    let dir = temp_dir("parallel");
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    std::fs::write(&a, "alpha").unwrap();
    std::fs::write(&b, "beta").unwrap();
    let stub = stub(vec![
        tool_reply_many(&[
            ("c1", "read_file", json!({"path": a.to_string_lossy()})),
            ("c2", "read_file", json!({"path": b.to_string_lossy()})),
        ]),
        text_reply("both read"),
    ]);
    let mut h = Harness::new(&stub, Some(3));

    let outcome = h.turn("read both", &mut |_, _| Approval::Once);

    assert_eq!(outcome.stats.tools_run, 2);
    let events = h.events.lock().unwrap();
    let tags: Vec<&str> = events.iter().map(|e| e.type_tag()).collect();
    let first_result = tags
        .iter()
        .position(|tag| *tag == "tool_result")
        .expect("a result was reported");
    let announced = tags[..first_result]
        .iter()
        .filter(|tag| **tag == "tool_call")
        .count();
    assert_eq!(
        announced, 2,
        "both calls are preflighted before either runs: {tags:?}"
    );
    drop(events);
    // Order is the model's, not the completion order.
    let ids: Vec<&str> = h
        .history
        .iter()
        .filter_map(|m| m.tool_call_id.as_deref())
        .collect();
    assert_eq!(ids, vec!["c1", "c2"]);
    let results = h.tool_results();
    assert!(results[0].contains("alpha"), "{:?}", results[0]);
    assert!(results[1].contains("beta"), "{:?}", results[1]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A batch holding one effectful call runs sequentially, whatever the mode
/// says: a later call may read what an earlier one wrote.
#[test]
fn a_batch_with_an_effectful_call_runs_sequentially() {
    let dir = temp_dir("mixed-batch");
    let a = dir.join("a.txt");
    std::fs::write(&a, "alpha").unwrap();
    let stub = stub(vec![
        tool_reply_many(&[
            (
                "c1",
                "write_file",
                json!({"path": a.to_string_lossy(), "content": "new"}),
            ),
            ("c2", "read_file", json!({"path": a.to_string_lossy()})),
        ]),
        text_reply("done"),
    ]);
    let mut h = Harness::new(&stub, Some(3));

    h.turn("write then read", &mut |_, _| Approval::Once);

    let events = h.events.lock().unwrap();
    let tags: Vec<&str> = events.iter().map(|e| e.type_tag()).collect();
    let first_call = tags.iter().position(|t| *t == "tool_call").unwrap();
    let first_result = tags.iter().position(|t| *t == "tool_result").unwrap();
    let second_call = tags
        .iter()
        .enumerate()
        .filter(|(_, t)| **t == "tool_call")
        .nth(1)
        .map(|(i, _)| i)
        .expect("two calls");
    assert!(
        first_call < first_result && first_result < second_call,
        "call, result, then the next call: {tags:?}"
    );
    drop(events);
    assert!(
        h.tool_results()[1].contains("new"),
        "the read saw the write"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A cancel in the middle of a batch still answers every call, so the history
/// keeps a tool_result for each tool_call and the next request is valid.
#[test]
fn a_cancel_mid_batch_answers_every_call() {
    let dir = temp_dir("cancel-batch");
    let stub = stub(vec![tool_reply_many(&[
        (
            "c1",
            "write_file",
            json!({"path": dir.join("a.txt").to_string_lossy(), "content": "1"}),
        ),
        (
            "c2",
            "write_file",
            json!({"path": dir.join("b.txt").to_string_lossy(), "content": "2"}),
        ),
        (
            "c3",
            "write_file",
            json!({"path": dir.join("c.txt").to_string_lossy(), "content": "3"}),
        ),
    ])]);
    let mut h = Harness::new(&stub, Some(5));
    let cancel = h.agent.cancel.clone();

    let outcome = h.turn("write three", &mut |_, _| {
        // The user answers the first prompt by cancelling the turn.
        cancel.cancel();
        Approval::Deny
    });

    assert_eq!(outcome.stop().as_str(), "cancelled");
    let ids: Vec<&str> = h
        .history
        .iter()
        .filter_map(|m| m.tool_call_id.as_deref())
        .collect();
    assert_eq!(ids, vec!["c1", "c2", "c3"], "every call is answered");
    let results = h.tool_results();
    assert!(results[0].contains("denied"), "{:?}", results[0]);
    for result in &results[1..] {
        assert!(
            result.contains("cancelled before this call could run"),
            "{result:?}"
        );
    }
    assert!(
        !dir.join("b.txt").exists() && !dir.join("c.txt").exists(),
        "the cancelled calls never ran"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The run budget is wall clock: when it expires the turn stops, says so, and
/// reports the failure instead of hanging on the model.
#[test]
fn a_run_budget_that_expires_ends_the_turn() {
    let stub = stub_delayed(vec![text_reply("too late")], Duration::from_millis(500));
    let mut h = Harness::new(&stub, Some(1));
    h.agent.run_budget = Some(Duration::from_millis(50));

    let outcome = h.turn("hi", &mut |_, _| Approval::Deny);

    assert_eq!(outcome.stop().as_str(), "error");
    match &outcome.outcome {
        aivora_backend::TurnOutcome::Failed(info) => {
            assert!(
                info.message.contains("run_budget timeout after 50ms"),
                "{}",
                info.message
            );
        }
        other => panic!("expected a failed turn, got {other:?}"),
    }
    let events = h.events.lock().unwrap();
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::Notice { text, .. } if text.contains("run_budget timeout after 50ms")
        )),
        "the budget is reported"
    );
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::TurnEnded { stop, .. } if stop == "error")));
}

/// A batch that unanimously asks to stop ends the turn: the model is not asked
/// again.
#[test]
fn a_batch_that_all_agrees_to_stop_ends_the_turn() {
    let dir = temp_dir("terminate");
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    std::fs::write(&a, "alpha").unwrap();
    std::fs::write(&b, "beta").unwrap();
    let stub = stub(vec![
        tool_reply_many(&[
            ("c1", "read_file", json!({"path": a.to_string_lossy()})),
            ("c2", "read_file", json!({"path": b.to_string_lossy()})),
        ]),
        text_reply("the model should never be asked this"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
    h.agent.after_tool_call = Some(Box::new(|outcome| outcome.terminate = Some(true)));

    let outcome = h.turn("read both", &mut |_, _| Approval::Once);

    assert_eq!(outcome.stop().as_str(), "end_turn");
    assert_eq!(outcome.stats.tools_run, 2);
    assert_eq!(
        stub.requests.lock().unwrap().len(),
        1,
        "no further model request after a terminating batch"
    );
    assert_eq!(h.tool_results().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// One call asking to stop is not enough: the rule is all-agree, so the turn
/// asks the model again.
#[test]
fn a_single_vote_to_stop_keeps_the_turn_going() {
    let dir = temp_dir("terminate-one");
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    std::fs::write(&a, "alpha").unwrap();
    std::fs::write(&b, "beta").unwrap();
    let stub = stub(vec![
        tool_reply_many(&[
            ("c1", "read_file", json!({"path": a.to_string_lossy()})),
            ("c2", "read_file", json!({"path": b.to_string_lossy()})),
        ]),
        text_reply("carried on"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
    h.agent.after_tool_call = Some(Box::new(|outcome| {
        if outcome.id == "c1" {
            outcome.terminate = Some(true);
        }
    }));

    let outcome = h.turn("read both", &mut |_, _| Approval::Once);

    assert_eq!(outcome.text, "carried on");
    assert_eq!(
        stub.requests.lock().unwrap().len(),
        2,
        "the model is asked again"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A message steered in while a tool batch runs is in the conversation before
/// the next model request, not after the turn.
#[test]
fn steering_lands_before_the_next_model_request() {
    let dir = temp_dir("steer-round");
    let a = dir.join("a.txt");
    std::fs::write(&a, "alpha").unwrap();
    let stub = stub(vec![
        tool_reply("c1", "read_file", json!({"path": a.to_string_lossy()})),
        text_reply("took it into account"),
    ]);
    let mut h = Harness::new(&stub, None);
    let queue = h.agent.steering.clone();
    h.agent.after_tool_call = Some(Box::new(move |_| {
        // The user types while the tool result is being reported.
        queue.push("also look at b.txt");
    }));

    let outcome = h.turn("read a", &mut |_, _| Approval::Once);

    assert_eq!(outcome.text, "took it into account");
    let history: Vec<(String, String)> = h
        .history
        .iter()
        .map(|m| (m.role.clone(), m.content.clone().unwrap_or_default()))
        .collect();
    let steered = history
        .iter()
        .position(|(role, text)| role == "user" && text == "also look at b.txt")
        .expect("the steering message is in the conversation");
    let tool_result = history
        .iter()
        .position(|(role, _)| role == "tool")
        .expect("the tool was answered");
    assert!(
        tool_result < steered,
        "steering comes after the result it followed: {history:?}"
    );
    let requests = stub.requests.lock().unwrap();
    let second = requests[1]["messages"]
        .as_array()
        .expect("messages are an array");
    assert!(
        second
            .iter()
            .any(|m| m["role"] == json!("user") && m["content"] == json!("also look at b.txt")),
        "the next request carries it: {}",
        serde_json::to_string(&second).unwrap()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Steering that arrives while the model is answering keeps the turn alive:
/// the model would have stopped, but there is something new to answer.
#[test]
fn steering_keeps_a_turn_alive_that_the_model_would_end() {
    let stub = stub(vec![
        text_reply("first answer"),
        text_reply("second answer"),
    ]);
    let mut h = Harness::new(&stub, None);
    h.agent.streaming = true;
    let queue = h.agent.steering.clone();

    let mut pushed = false;
    let outcome = h.turn_watching("hi", &mut |_, _| Approval::Once, &mut |event| {
        if !pushed && matches!(event, Event::MessageStarted { .. }) {
            queue.push("one more thing");
            pushed = true;
        }
    });

    assert_eq!(outcome.text, "second answer");
    assert_eq!(
        stub.requests.lock().unwrap().len(),
        2,
        "the turn asked the model again instead of ending"
    );
    assert!(h
        .history
        .iter()
        .any(|m| m.role == "user" && m.content.as_deref() == Some("one more thing")));
}

/// One message per round, in arrival order.
#[test]
fn queue_mode_one_at_a_time_hands_over_one_message_per_round() {
    let dir = temp_dir("steer-one");
    let a = dir.join("a.txt");
    std::fs::write(&a, "alpha").unwrap();
    let stub = stub(vec![
        tool_reply("c1", "read_file", json!({"path": a.to_string_lossy()})),
        text_reply("second"),
        text_reply("third"),
    ]);
    let mut h = Harness::new(&stub, None);
    let queue = h.agent.steering.clone();
    h.agent.after_tool_call = Some(Box::new(move |_| {
        queue.push("first steering");
        queue.push("second steering");
    }));

    let outcome = h.turn("read a", &mut |_, _| Approval::Once);

    assert_eq!(outcome.text, "third");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        3,
        "one message per round needs a round each"
    );
    let carried = |index: usize, text: &str| {
        requests[index]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == json!("user") && m["content"] == json!(text))
    };
    assert!(carried(1, "first steering"), "round two gets one message");
    assert!(!carried(1, "second steering"), "and not the other one yet");
    assert!(carried(2, "first steering"));
    assert!(carried(2, "second steering"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Everything queued goes in together.
#[test]
fn queue_mode_all_hands_over_every_message_at_once() {
    let dir = temp_dir("steer-all");
    let a = dir.join("a.txt");
    std::fs::write(&a, "alpha").unwrap();
    let stub = stub(vec![
        tool_reply("c1", "read_file", json!({"path": a.to_string_lossy()})),
        text_reply("answered both"),
    ]);
    let mut h = Harness::new(&stub, None);
    h.agent.queue_mode = aivora_agent::QueueMode::All;
    let queue = h.agent.steering.clone();
    h.agent.after_tool_call = Some(Box::new(move |_| {
        queue.push("first steering");
        queue.push("second steering");
    }));

    let outcome = h.turn("read a", &mut |_, _| Approval::Once);

    assert_eq!(outcome.text, "answered both");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "both messages fit in one round");
    let second = requests[1]["messages"].as_array().unwrap();
    for text in ["first steering", "second steering"] {
        assert!(
            second
                .iter()
                .any(|m| m["role"] == json!("user") && m["content"] == json!(text)),
            "{text} reached the request"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_final_is_flagged() {
    let stub = stub(vec![text_reply("")]);
    let mut h = Harness::new(&stub, Some(3));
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
    let mut h = Harness::new(&stub, Some(3));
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
    let mut h = Harness::new(&stub, Some(3));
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
    let mut h = Harness::new(&stub, Some(3));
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
        tool_reply(
            "c1",
            "write_file",
            json!({"path": target, "content": "data"}),
        ),
        text_reply("cannot write in this mode"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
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
            {"index": 0, "id": "call_a", "function": {"name": "read_file", "arguments": json!({"path": first.to_string_lossy()}).to_string()}}
        ]}}]}),
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 1, "id": "call_b", "function": {"name": "read_file", "arguments": json!({"path": second.to_string_lossy()}).to_string()}}
        ]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ]);
    let stub = stub(vec![body, text_reply("must not be reached")]);
    let mut h = Harness::new(&stub, Some(3));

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

    let mut h = Harness::with_base_url(&format!("http://127.0.0.1:{port}/v1"), Some(3));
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

/// `tool_execution = "sequential"` settles even a read-only batch: each call is
/// prepared and reported before the next one is asked about, so a reader
/// answering a prompt sees what the previous call did.
#[test]
fn a_sequential_mode_reports_each_read_before_the_next() {
    use aivora_agent::ToolExecutionMode;

    let dir = temp_dir("forced-sequential");
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    std::fs::write(&a, "alpha").unwrap();
    std::fs::write(&b, "beta").unwrap();
    let stub = stub(vec![
        tool_reply_many(&[
            ("c1", "read_file", json!({"path": a.to_string_lossy()})),
            ("c2", "read_file", json!({"path": b.to_string_lossy()})),
        ]),
        text_reply("both read"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
    h.agent.tool_execution = ToolExecutionMode::Sequential;

    h.turn("read both", &mut |_, _| Approval::Once);

    let events = h.events.lock().unwrap();
    let tags: Vec<&str> = events.iter().map(|e| e.type_tag()).collect();
    let first_result = tags.iter().position(|t| *t == "tool_result").unwrap();
    let second_call = tags
        .iter()
        .enumerate()
        .filter(|(_, t)| **t == "tool_call")
        .nth(1)
        .map(|(i, _)| i)
        .expect("two calls");
    assert!(
        first_result < second_call,
        "the first result is reported before the second call is asked about: {tags:?}"
    );
    drop(events);
    assert_eq!(h.tool_results().len(), 2, "both calls still ran");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A tool's own declaration and the gate's classification must agree on which
/// calls have no side effects: two sources of "read-only" that disagreed would
/// let one of them run a write beside a read.
#[test]
fn the_tool_declaration_agrees_with_the_gate_classification() {
    use aivora_gate::{classify_tool, ToolKind};
    use aivora_tools::{execution_mode, ExecutionMode, TOOL_NAMES};

    for name in TOOL_NAMES {
        let gate_says_read_only = matches!(
            classify_tool(name),
            ToolKind::Read | ToolKind::Search | ToolKind::List
        );
        let tool_says_parallel = execution_mode(name) == Some(ExecutionMode::Parallel);
        assert_eq!(
            gate_says_read_only, tool_says_parallel,
            "{name}: the gate and the tool disagree about running beside another call"
        );
    }
}

/// The same call three times in a row is a loop: its third result carries a
/// short note asking for a different approach, the fourth does not, and no call
/// is ever refused or has its real output replaced by the note.
#[test]
fn a_third_identical_call_gets_a_repeat_hint_and_the_fourth_does_not() {
    let dir = temp_dir("repeat-hint");
    let file = dir.join("note.txt");
    std::fs::write(&file, "banana").unwrap();
    let read = tool_reply("c1", "read_file", json!({"path": file.to_string_lossy()}));
    let stub = stub(vec![
        read.clone(),
        read.clone(),
        read.clone(),
        read,
        text_reply("done"),
    ]);
    let mut h = Harness::new(&stub, None);

    let outcome = h.turn("read it again", &mut |_, _| Approval::Once);

    assert_eq!(outcome.stats.tools_run, 4, "the repeated call still runs");
    assert_eq!(outcome.stats.tool_errors, 0, "a note is not an error");
    let results = h.tool_results();
    assert_eq!(results.len(), 4);
    assert!(!results[0].contains("repeat hint"), "1st: {}", results[0]);
    assert!(!results[1].contains("repeat hint"), "2nd: {}", results[1]);
    assert!(results[2].contains("repeat hint"), "3rd: {}", results[2]);
    assert!(
        results[2].contains("read_file") && results[2].contains("3rd"),
        "the note says what is repeating: {}",
        results[2]
    );
    assert!(!results[3].contains("repeat hint"), "4th: {}", results[3]);
    // The note follows the real output; it never stands in for it.
    assert!(results[2].starts_with("banana"), "{}", results[2]);
    assert!(results[3].starts_with("banana"), "{}", results[3]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A model that changes the arguments is working, not looping, so those calls
/// never collect the note however many rounds the turn runs.
#[test]
fn calls_with_different_arguments_never_earn_the_repeat_hint() {
    let dir = temp_dir("no-repeat-hint");
    let mut bodies = Vec::new();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        let path = dir.join(name);
        std::fs::write(&path, name).unwrap();
        bodies.push(tool_reply(
            "c1",
            "read_file",
            json!({"path": path.to_string_lossy()}),
        ));
    }
    bodies.push(text_reply("read four files"));
    let stub = stub(bodies);
    let mut h = Harness::new(&stub, None);

    let outcome = h.turn("read them all", &mut |_, _| Approval::Once);

    assert_eq!(outcome.stats.tools_run, 4);
    for result in h.tool_results() {
        assert!(!result.contains("repeat hint"), "{result}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A thinking-mode endpoint that requires its reasoning back gets it: the
/// assistant turn that carried the tool calls keeps `reasoning_content` in the
/// history, and the next request of the same turn sends it back unchanged, with
/// the tool calls it belongs to.
#[test]
fn reasoning_content_rides_back_on_the_next_tool_round() {
    let dir = temp_dir("reasoning");
    let path = dir.to_string_lossy().to_string();
    let thinking_tool_reply = sse(&[
        json!({"choices": [{"delta": {"reasoning_content": "look before writing"}}]}),
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": "c1", "function": {"name": "list_dir", "arguments": json!({"path": path}).to_string()}}
        ]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ]);
    let stub = stub(vec![thinking_tool_reply, text_reply("nothing to do")]);
    let mut h = Harness::new(&stub, Some(3));

    let outcome = h.turn("what is here", &mut |_, _| Approval::Once);
    assert_eq!(outcome.stats.tools_run, 1, "the call ran");

    let echoed = h
        .history
        .iter()
        .find(|message| message.role == "assistant" && message.tool_calls.is_some())
        .expect("the tool-call turn is in the history");
    assert_eq!(
        echoed.reasoning_content.as_deref(),
        Some("look before writing"),
        "the thinking text stays on the assistant turn"
    );
    assert_eq!(echoed.content.as_deref(), None, "and stays out of the text");

    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "one tool round, then the answer");
    let sent = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| {
            message["role"] == json!("assistant") && message.get("tool_calls").is_some()
        })
        .expect("the tool-call turn goes back to the provider");
    assert_eq!(
        sent["reasoning_content"],
        json!("look before writing"),
        "the provider asked for it back between tool rounds"
    );
    assert_eq!(sent["tool_calls"][0]["id"], json!("c1"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A reduced-surface run advertises exactly the core tools, and a call to a tool
/// it does not advertise is refused as an unknown tool — the same refusal a name
/// this build never had gets — with the result still paired to its call, so the
/// next request stays valid.
///
/// The full surface is checked beside it: the default must be what it always was.
#[test]
fn a_reduced_tool_set_advertises_its_subset_and_refuses_the_rest() {
    let dir = temp_dir("toolset");
    let path = dir.to_string_lossy().to_string();
    let stub = stub(vec![
        // A core tool, called normally.
        tool_reply("c1", "list_dir", json!({"path": path})),
        // A real tool of this build that the reduced set does not advertise.
        tool_reply(
            "c2",
            "hash_file",
            json!({"path": path, "algorithm": "sha256"}),
        ),
        text_reply("done"),
    ]);
    let mut h = Harness::new(&stub, Some(5));
    h.agent.tool_set = aivora_tools::ToolSet::Core;

    let outcome = h.turn("look around", &mut |_, _| Approval::Once);
    assert_eq!(outcome.stats.tools_run, 1, "only the core call ran");
    assert_eq!(h.history.iter().filter(|m| m.role == "tool").count(), 2);

    // The refusal reads like an unknown tool, says which one, and gives the names
    // this run did offer: a model that guessed once has to be able to stop
    // guessing without another round trip.
    let results = h.tool_results();
    let refusal = results
        .iter()
        .find(|r| r.starts_with("unknown tool: hash_file"))
        .unwrap_or_else(|| panic!("no refusal in {results:?}"));
    assert!(refusal.contains("read_file"), "{refusal}");
    assert!(refusal.contains("list_dir"), "{refusal}");
    assert!(refusal.contains("core"), "{refusal}");
    let events = h.events.lock().unwrap();
    assert!(
        events.iter().any(|event| matches!(
            event,
            Event::ToolResult { name, ok, .. } if name == "hash_file" && !ok
        )),
        "the refusal is reported as a failed result, not a dropped call"
    );
    drop(events);

    // What the provider was offered: the subset, and nothing outside it.
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 3, "two tool rounds, then the answer");
    let offered: Vec<String> = requests[0]["tools"]
        .as_array()
        .expect("a tool schema is sent")
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        offered,
        aivora_tools::ToolSet::Core
            .names()
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>(),
        "the advertised list is the core set"
    );
    assert!(!offered.contains(&"hash_file".to_string()));
    assert!(offered.contains(&"read_file".to_string()));
    assert!(offered.contains(&"shell".to_string()));

    let _ = std::fs::remove_dir_all(&dir);
}

/// The default is the whole surface: a run that says nothing about tool sets is
/// offered every tool this build has, which is what it did before the sets
/// existed.
#[test]
fn the_full_tool_set_is_the_default_and_offers_every_tool() {
    let stub = stub(vec![text_reply("ok")]);
    let mut h = Harness::new(&stub, Some(2));
    assert_eq!(h.agent.tool_set, aivora_tools::ToolSet::Full);

    let _ = h.turn("hi", &mut |_, _| Approval::Deny);
    let requests = stub.requests.lock().unwrap();
    let offered: Vec<&str> = requests[0]["tools"]
        .as_array()
        .expect("a tool schema is sent")
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    assert_eq!(offered.len(), aivora_tools::TOOL_NAMES.len());
    for name in aivora_tools::TOOL_NAMES {
        assert!(offered.contains(&name), "{name} must be offered");
    }
    // Everything the reduced set offers, plus the rest.
    for name in aivora_tools::ToolSet::Core.names() {
        assert!(offered.contains(name), "{name}");
    }
    assert!(offered.len() > aivora_tools::ToolSet::Core.names().len());
}

// ------------------------------------------------------------------ repeat loop

/// The hard stop, end to end: a model that insists on one call runs it four
/// times, has the next three refused without running, and ends the turn on the
/// eighth — with a stop reason a log and a surface can both name.
#[test]
fn twelve_identical_calls_run_four_times_and_end_the_turn() {
    let dir = temp_dir("repeat");
    let file = dir.join("note.txt");
    std::fs::write(&file, "the same line every time\n").unwrap();
    let path = file.to_string_lossy().to_string();
    let mut bodies: Vec<String> = (0..12)
        .map(|round| tool_reply(&format!("c{round}"), "read_file", json!({ "path": path })))
        .collect();
    bodies.push(text_reply("done"));
    let stub = stub(bodies);
    let mut h = Harness::new(&stub, None);

    let outcome = h.turn("read it twelve times", &mut |_, _| Approval::Once);

    assert_eq!(outcome.stop().as_str(), "repeat_loop");
    assert_eq!(
        outcome.stats.tools_run, 4,
        "the call really runs four times, no more"
    );
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 8, "eight rounds, and the eighth ends it");

    // The third result carries the hint, the next three carry the refusal, and
    // none of them pretends the call ran.
    let results = h.tool_results();
    assert!(results[2].contains("repeat hint"), "third: {}", results[2]);
    for (offset, result) in results.iter().enumerate().take(7).skip(4) {
        assert!(
            result.contains("repeat block"),
            "result {offset} is a refusal: {result}"
        );
    }

    // Every call is answered, in order, so the next request would still be
    // valid: no tool_call is left without its tool_result.
    let mut waiting: Vec<String> = Vec::new();
    for message in &h.history {
        if let Some(calls) = &message.tool_calls {
            assert!(
                waiting.is_empty(),
                "a call was left unanswered: {waiting:?}"
            );
            waiting = calls
                .as_array()
                .map(|calls| {
                    calls
                        .iter()
                        .filter_map(|call| call.get("id").and_then(|id| id.as_str()))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
        }
        if let Some(id) = &message.tool_call_id {
            let Some(at) = waiting.iter().position(|open| open == id) else {
                panic!("orphan tool result {id}");
            };
            waiting.remove(at);
        }
    }
    assert!(waiting.is_empty(), "every call is answered");
    assert_eq!(
        h.history
            .iter()
            .filter(|message| message.role == "tool")
            .count(),
        8,
        "one answer per attempt, refused ones included"
    );
    drop(requests);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same call with a different answer is the reason it was called again: a
/// check re-run after the file changes is not a loop, and a successful write
/// clears the streak outright.
#[test]
fn a_write_between_reads_clears_the_streak() {
    let dir = temp_dir("repeat-write");
    let file = dir.join("note.txt");
    std::fs::write(&file, "first\n").unwrap();
    let path = file.to_string_lossy().to_string();
    let mut bodies: Vec<String> = Vec::new();
    // Four reads of the same file, then a write, then three more: without the
    // reset the first read after the write would be the fifth attempt of one
    // streak, and it would be refused instead of run.
    for round in 0..4 {
        bodies.push(tool_reply(
            &format!("r{round}"),
            "read_file",
            json!({ "path": path }),
        ));
    }
    bodies.push(tool_reply(
        "w1",
        "write_file",
        json!({ "path": path, "content": "second\n" }),
    ));
    for round in 0..3 {
        bodies.push(tool_reply(
            &format!("s{round}"),
            "read_file",
            json!({ "path": path }),
        ));
    }
    bodies.push(text_reply("done"));
    let stub = stub(bodies);
    let mut h = Harness::new(&stub, None);

    let outcome = h.turn("read, write, read again", &mut |_, _| Approval::Once);

    assert_eq!(
        outcome.stop().as_str(),
        "end_turn",
        "the write cleared the streak, so no turn ended on a repeat"
    );
    assert_eq!(
        outcome.stats.tools_run, 8,
        "four reads, a write, and three reads that were not refused"
    );
    assert!(h
        .tool_results()
        .iter()
        .all(|result| !result.contains("repeat block")));
    let _ = std::fs::remove_dir_all(&dir);
}

// --------------------------------------------------------------- repeated reads

/// The same read of the same unchanged file is the answer the turn already has:
/// it is served from what was kept, with a note saying so, and the file is not
/// read a second time. Another call in between changes nothing — a model that
/// reads two files and comes back to the first one is the case this is for.
#[test]
fn a_second_identical_read_is_answered_from_the_cache() {
    let dir = temp_dir("dedup");
    let note = dir.join("note.txt");
    let other = dir.join("other.txt");
    std::fs::write(&note, "banana").unwrap();
    std::fs::write(&other, "papaya").unwrap();
    let read_note = tool_reply("c1", "read_file", json!({ "path": note.to_string_lossy() }));
    let stub = stub(vec![
        read_note.clone(),
        tool_reply(
            "c2",
            "read_file",
            json!({ "path": other.to_string_lossy() }),
        ),
        read_note,
        text_reply("read it twice"),
    ]);
    let mut h = Harness::new(&stub, None);

    let outcome = h.turn(
        "read the note, the other file, and the note again",
        &mut |_, _| Approval::Once,
    );

    assert_eq!(
        outcome.stats.tools_run, 3,
        "a served read is still an answered call"
    );
    let results = h.tool_results();
    assert_eq!(results.len(), 3);
    assert!(results[0].starts_with("banana"), "{}", results[0]);
    assert!(!results[0].contains("repeated read"), "{}", results[0]);
    assert!(results[1].starts_with("papaya"), "{}", results[1]);
    assert!(
        results[2].starts_with("banana"),
        "the answer is the one it already had: {}",
        results[2]
    );
    assert!(
        results[2].contains("repeated read"),
        "the note says the result is a repeat: {}",
        results[2]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A read is only worth reusing while the file is what it was: a write between
/// two reads of one path makes the second read a real one.
#[test]
fn a_write_between_two_reads_makes_the_second_read_fresh() {
    let dir = temp_dir("dedup-write");
    let file = dir.join("note.txt");
    std::fs::write(&file, "first").unwrap();
    let path = file.to_string_lossy().to_string();
    let stub = stub(vec![
        tool_reply("c1", "read_file", json!({ "path": path })),
        tool_reply(
            "c2",
            "write_file",
            json!({ "path": path, "content": "second" }),
        ),
        tool_reply("c3", "read_file", json!({ "path": path })),
        text_reply("done"),
    ]);
    let mut h = Harness::new(&stub, None);

    h.turn("read, write, read again", &mut |_, _| Approval::Once);

    let results = h.tool_results();
    assert_eq!(results.len(), 3, "a read, a write and a read");
    assert!(results[0].starts_with("first"), "{}", results[0]);
    assert!(
        results[2].starts_with("second"),
        "the write was noticed: {}",
        results[2]
    );
    assert!(
        !results[2].contains("repeated read"),
        "a changed file is read again, not served: {}",
        results[2]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- stall nudge

/// A turn that ends by asking a question nobody will answer gets one more turn,
/// and the answer the model gives then is the run's answer.
#[test]
fn a_turn_that_stops_with_a_question_is_nudged_once() {
    let stub = stub(vec![
        text_reply("Should I run the tests first?"),
        text_reply("Ran them: 12 passed."),
    ]);
    let mut h = Harness::new(&stub, None);

    let outcome = h.turn("tidy the header", &mut |_, _| Approval::Once);

    assert_eq!(outcome.text, "Ran them: 12 passed.");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "one turn, one nudge");
    drop(requests);
    assert!(
        h.history.iter().any(|message| message.role == "user"
            && message.content.as_deref() == Some(aivora_agent::stall::STALL_NUDGE)),
        "the nudge is a user message in the transcript"
    );
    let events = h.events.lock().unwrap();
    assert!(
        events.iter().any(|event| matches!(
            event,
            Event::Notice { text, .. } if text.contains("continuing the run (1/2)")
        )),
        "the run says why it is continuing"
    );
}

/// A model that keeps stopping short is nudged to the cap and no further: the
/// run ends with the answer it has instead of looping.
#[test]
fn the_nudge_stops_at_its_cap_and_keeps_the_answer_it_has() {
    let question = text_reply("Would you like me to continue?");
    let stub = stub(vec![question]);
    let mut h = Harness::new(&stub, None);

    let outcome = h.turn("tidy the header", &mut |_, _| Approval::Once);

    assert_eq!(outcome.stop().as_str(), "end_turn");
    assert_eq!(outcome.text, "Would you like me to continue?");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        1 + aivora_agent::stall::MAX_STALL_NUDGES,
        "the opening turn and the nudges it is allowed, and not one more"
    );
}

/// A turn that finished is left alone: a write the request did not ask to be
/// checked, and a plain answer, end the run where the model ended it.
#[test]
fn a_turn_that_finished_is_left_alone() {
    let dir = temp_dir("no-nudge");
    let file = dir.join("note.txt");
    let stub = stub(vec![
        tool_reply(
            "c1",
            "write_file",
            json!({ "path": file.to_string_lossy(), "content": "second" }),
        ),
        text_reply("Wrote the file."),
    ]);
    let mut h = Harness::new(&stub, None);

    let outcome = h.turn("change the file", &mut |_, _| Approval::Once);

    assert_eq!(outcome.text, "Wrote the file.");
    assert_eq!(
        stub.requests.lock().unwrap().len(),
        2,
        "a change and a stop was the whole request: no nudge"
    );
    let events = h.events.lock().unwrap();
    assert!(
        !events.iter().any(|event| matches!(
            event,
            Event::Notice { text, .. } if text.contains("continuing the run")
        )),
        "nothing said the run was continuing"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the turn before this one cost reaches the model as one more user message
/// at the end of this turn's context: after the reader's own words, never in the
/// system prompt, and never announced.
///
/// The two halves are one property. A note announced as a user message would be
/// drawn as a prompt bubble carrying words nobody typed, and a note written into
/// the system prompt would change the cached prefix of every request — the one
/// block a provider can charge for once — on every turn.
#[test]
fn the_note_of_a_finished_turn_reaches_the_model_without_a_bubble() {
    const NOTE: &str = "Numbers from the harness, not from the user: the turn before this one \
                        spent 12k input and 4k output tokens, and this session has spent 86k in \
                        all, ran 3 tool calls, and took 12s. Nothing here asks for an answer.";

    let stub = stub(vec![text_reply("done"), text_reply("again")]);
    let mut h = Harness::new(&stub, Some(3));
    let prefix = h.history[0].content.clone().unwrap_or_default();
    h.agent.set_turn_note(Some(NOTE.to_string()));
    h.turn("go", &mut |_, _| Approval::Deny);

    // The request the model was sent: the prefix exactly as it was, the reader's
    // own message, then the numbers at the end of the context.
    let sent = stub.requests.lock().unwrap()[0].clone();
    let messages = sent["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("a message list: {sent}"));
    let roles: Vec<&str> = messages
        .iter()
        .filter_map(|message| message["role"].as_str())
        .collect();
    assert_eq!(
        roles,
        vec!["system", "user", "user"],
        "the note is one message, after the question: {sent}"
    );
    assert_eq!(
        messages[0]["content"].as_str(),
        Some(prefix.as_str()),
        "the cached prefix is byte-identical: {sent}"
    );
    assert_eq!(messages[1]["content"].as_str(), Some("go"));
    assert!(
        messages[2]["content"]
            .as_str()
            .unwrap_or_default()
            .contains("Numbers from the harness"),
        "and the note is the last thing the model reads: {sent}"
    );

    // Nothing announced it to a surface: one user message was emitted, and it is
    // the one the reader typed.
    {
        let events = h.events.lock().unwrap();
        let said: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                Event::UserMessage { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            said,
            vec!["go"],
            "a note is not a prompt bubble: no second user message was emitted"
        );
    }
    // It is in the conversation, though, which is where the next turn reads it.
    assert!(
        h.history.iter().any(|message| message.role == "user"
            && message
                .content
                .as_deref()
                .is_some_and(|text| text.contains("Numbers from the harness"))),
        "the note joined the history"
    );
    // And it is read once: the surface hands over nothing a second time, so the
    // turn after this one finds the note in the conversation it already had and
    // no second copy of it.
    h.turn("again", &mut |_, _| Approval::Deny);
    let next = stub.requests.lock().unwrap()[1].clone();
    let copies = next["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter(|message| {
                    message["content"]
                        .as_str()
                        .is_some_and(|text| text.contains("Numbers from the harness"))
                })
                .count()
        })
        .unwrap_or_default();
    assert_eq!(copies, 1, "the note is not repeated: {next}");
}

/// A turn that was handed no note sends no note: the switch that turns the line
/// off leaves the conversation exactly as it was.
#[test]
fn a_turn_with_no_note_adds_no_message() {
    let stub = stub(vec![text_reply("done")]);
    let mut h = Harness::new(&stub, Some(3));
    h.agent.set_turn_note(None);
    h.turn("go", &mut |_, _| Approval::Deny);

    let sent = stub.requests.lock().unwrap()[0].clone();
    let roles: Vec<&str> = sent["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter_map(|message| message["role"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(roles, vec!["system", "user"], "{sent}");
}

// ---------------------------------------------------------------------
// Planning: the reminder, and the plan a planning turn offers
// ---------------------------------------------------------------------

/// Ids for the calls of one batch, so a multi-call reply pairs every result.
const IDS: [&str; 6] = ["c1", "c2", "c3", "c4", "c5", "c6"];

/// A directory holding `files` one-line notes, so a batch of reads has distinct
/// arguments and earns no repeat hint.
fn notes(tag: &str, files: usize) -> PathBuf {
    let dir = temp_dir(tag);
    for index in 0..files {
        std::fs::write(
            dir.join(format!("note{index}.txt")),
            format!("note {index}"),
        )
        .unwrap();
    }
    dir
}

/// One read per note, as the calls of a single assistant message.
fn read_each(dir: &std::path::Path, files: usize) -> Vec<(&'static str, &'static str, Value)> {
    (0..files)
        .map(|index| {
            (
                IDS[index],
                "read_file",
                json!({"path": dir.join(format!("note{index}.txt")).to_string_lossy()}),
            )
        })
        .collect()
}

/// The reminder sentences in the history: one entry per push.
fn reminders(history: &[Message]) -> Vec<String> {
    history
        .iter()
        .filter(|message| message.role == "user")
        .filter_map(|message| message.content.clone())
        .filter(|text| text == aivora_agent::plan::TODO_REMINDER)
        .collect()
}

/// The reminder is a planning turn's alone, it waits until the turn has spent
/// enough calls to have a plan in mind, and it comes once: a second one would
/// spend the window nagging a model that has already been told.
#[test]
fn the_todo_reminder_waits_for_the_threshold_and_is_pushed_once() {
    // Three reads is a turn still looking at the project, so nothing is said.
    let quiet = notes("reminder-quiet", 3);
    let quiet_stub = stub(vec![
        tool_reply_many(&read_each(&quiet, 3)),
        text_reply("I would change the parser in one place"),
    ]);
    let mut h = Harness::new(&quiet_stub, Some(4));
    h.agent.gate = Gate::default().with_mode(Mode::Plan);
    h.turn("plan the parser change", &mut |_, _| Approval::Deny);
    assert!(
        reminders(&h.history).is_empty(),
        "three calls is before the threshold"
    );
    let _ = std::fs::remove_dir_all(&quiet);

    // Six is past it, and the line closes the turn it is about, pushed without
    // being announced: it is an instruction to the model, not a prompt the reader
    // typed, and a bubble carrying it would read as a request nobody made.
    let loud = notes("reminder-loud", 6);
    let loud_stub = stub(vec![
        tool_reply_many(&read_each(&loud, 6)),
        text_reply("I would change the parser in one place"),
    ]);
    let mut h = Harness::new(&loud_stub, Some(4));
    h.agent.gate = Gate::default().with_mode(Mode::Plan);
    h.turn("plan the parser change", &mut |_, _| Approval::Deny);
    assert_eq!(
        reminders(&h.history).len(),
        1,
        "one reminder, however many calls the turn went on to spend"
    );
    // It arrives while the turn still has a model call left, not with the answer:
    // a reminder pushed as the turn closes is one a single-turn run never reads.
    let at = h
        .history
        .iter()
        .position(|message| message.content.as_deref() == Some(aivora_agent::plan::TODO_REMINDER))
        .expect("the reminder is in the conversation");
    let last_tool = h
        .history
        .iter()
        .rposition(|message| message.role == "tool")
        .expect("the turn ran tools");
    assert!(at > last_tool, "it comes after the calls it is about");
    assert!(
        h.history[at + 1..]
            .iter()
            .any(|message| message.role == "assistant"),
        "and the model reads it before it answers"
    );
    let announced = h.events.lock().unwrap().iter().any(|event| {
        matches!(event, Event::UserMessage { text } if text == aivora_agent::plan::TODO_REMINDER)
    });
    assert!(!announced, "the reminder draws no prompt bubble");
    let _ = std::fs::remove_dir_all(&loud);
}

/// A planning turn that wrote its steps down offers the reader both halves of it:
/// the words the model ended with, and the steps it recorded.
#[test]
fn a_plan_turn_that_recorded_todos_offers_the_plan_with_its_steps() {
    let stub = stub(vec![
        tool_reply(
            "c1",
            "update_todos",
            json!({"todos": [
                {"content": "read the parser", "status": "in_progress"},
                {"content": "add the branch", "status": "pending"},
            ]}),
        ),
        text_reply("First I read the parser, then I add the branch."),
    ]);
    let mut h = Harness::new(&stub, Some(3));
    h.agent.gate = Gate::default().with_mode(Mode::Plan);
    h.turn("plan the parser change", &mut |_, _| Approval::Deny);

    let events = h.events.lock().unwrap();
    let at = |tag: &str| {
        events
            .iter()
            .position(|event| event.type_tag() == tag)
            .unwrap_or_else(|| panic!("no {tag} in the stream"))
    };
    let offered = events
        .iter()
        .find(|event| matches!(event, Event::PlanReady { .. }))
        .expect("the plan was offered");
    let Event::PlanReady { plan, todos } = offered else {
        unreachable!("found by its own shape")
    };
    assert_eq!(plan, "First I read the parser, then I add the branch.");
    assert_eq!(todos.len(), 2);
    assert_eq!(todos[0].content, "read the parser");
    assert_eq!(todos[0].status, PlanStatus::InProgress);
    assert_eq!(todos[1].content, "add the branch");
    assert_eq!(todos[1].status, PlanStatus::Pending);
    // The offer reads under the words it was made with, inside the turn: a
    // surface draws it beside the answer, not after the turn has closed.
    assert!(
        at("assistant_message") < at("plan_ready"),
        "the words come first"
    );
    assert!(
        at("plan_ready") < at("turn_ended"),
        "and the turn closes after the offer"
    );
}

/// A planning turn that wrote nothing down offers nothing: there would be no
/// steps to approve, and an offer with none would put an approve button under
/// prose.
#[test]
fn a_plan_turn_that_recorded_nothing_offers_no_plan() {
    let dir = notes("plan-none", 2);
    let stub = stub(vec![
        tool_reply_many(&read_each(&dir, 2)),
        text_reply("Here is what I would do: change the parser."),
    ]);
    let mut h = Harness::new(&stub, Some(4));
    h.agent.gate = Gate::default().with_mode(Mode::Plan);
    h.turn("plan the parser change", &mut |_, _| Approval::Deny);
    assert!(
        !h.events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, Event::PlanReady { .. })),
        "no update_todos, no plan_ready"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The offer is a planning turn's, because `plan` is the posture a plan is
/// approved out of: a turn that keeps a checklist elsewhere is working, not
/// proposing, and nothing waits on its approval.
#[test]
fn a_turn_that_is_not_a_planning_turn_offers_no_plan() {
    let stub = stub(vec![
        tool_reply(
            "c1",
            "update_todos",
            json!({"todos": [{"content": "read the parser", "status": "in_progress"}]}),
        ),
        text_reply("reading the parser now"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
    h.agent.gate = Gate::default().with_mode(Mode::AcceptEdits);
    h.turn("change the parser", &mut |_, _| Approval::Deny);
    assert!(
        !h.events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, Event::PlanReady { .. })),
        "a checklist written while working is not a plan to approve"
    );
}

/// One posture setter for a surface to call between turns: it changes what the
/// gate decides, and it says the word the label is drawn from.
#[test]
fn set_mode_changes_what_the_gate_lets_through_and_says_the_word() {
    let dir = temp_dir("set-mode");
    let target = dir.join("out.txt").to_string_lossy().to_string();
    // The same write twice: refused under read-only, allowed under full-access.
    let stub = stub(vec![
        tool_reply(
            "c1",
            "write_file",
            json!({"path": target, "content": "data"}),
        ),
        text_reply("cannot write in this mode"),
        tool_reply(
            "c2",
            "write_file",
            json!({"path": target, "content": "data"}),
        ),
        text_reply("wrote it"),
    ]);
    let mut h = Harness::new(&stub, Some(3));
    h.agent.gate = Gate::default().with_mode(Mode::ReadOnly);
    let refused = h.turn("write it", &mut |_, _| Approval::Once);
    assert_eq!(refused.stats.tools_denied, 1);
    assert_eq!(h.agent.gate.log().last().unwrap().decision, Decision::Deny);
    assert!(!dir.join("out.txt").exists(), "read-only keeps the tree");

    let said = Arc::new(Mutex::new(Vec::new()));
    {
        let sink = said.clone();
        let mut emit = move |event: Event| sink.lock().unwrap().push(event);
        h.agent.set_mode(Mode::FullAccess, &mut emit);
    }
    assert_eq!(h.agent.gate.mode(), Mode::FullAccess);
    {
        let said = said.lock().unwrap();
        assert_eq!(said.len(), 1, "one change, one event");
        match &said[0] {
            Event::ModeChanged { mode } => assert_eq!(mode, "full-access"),
            other => panic!("expected mode_changed, got {}", other.type_tag()),
        }
    }

    let allowed = h.turn("write it", &mut |_, _| Approval::Once);
    assert_eq!(allowed.stats.tools_denied, 0);
    assert_eq!(h.agent.gate.log().last().unwrap().decision, Decision::Allow);
    assert_eq!(
        std::fs::read_to_string(dir.join("out.txt")).unwrap(),
        "data"
    );
    // A change between turns is not a turn of its own: no turn says anything
    // about the posture, which is why the surface needs the event.
    assert!(
        !h.events
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(event, Event::ModeChanged { .. })),
        "the posture is announced by the setter, not by a turn"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
