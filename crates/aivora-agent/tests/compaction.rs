//! Compaction and follow-up behaviour, end to end against a scripted provider.
//!
//! These are the two pieces that decide whether a long session survives: a
//! follow-up message becomes its own turn after the running one, and a context
//! that outgrows the window is replaced by a summary instead of failing.

use aivora_agent::{Agent, Approval, CompactionSettings};
use aivora_protocol::Event;
use aivora_provider::{Message, OpenAiCompatibleProvider};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Stub {
    base_url: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

/// One scripted answer per request, `(status, body)`. The last entry repeats.
fn stub_scripted(answers: Vec<(u16, String)>) -> Stub {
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
            let (status, body) = &answers[i.min(answers.len() - 1)];
            let head = format!(
                "HTTP/1.1 {status} {}\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                if *status == 200 { "OK" } else { "ERROR" },
                if *status == 200 {
                    "text/event-stream"
                } else {
                    "application/json"
                },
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
                if let Some(header_end) = text.find("\r\n\r\n") {
                    let length = text
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if buf.len() >= header_end + 4 + length {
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
    for chunk in chunks {
        out.push_str(&format!("data: {chunk}\n\n"));
    }
    out.push_str("data: [DONE]\n\n");
    out
}

fn text_reply(text: &str) -> String {
    sse(&[json!({
        "choices": [{"delta": {"content": text}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })])
}

/// A provider refusal that reads as "the prompt did not fit".
fn overflow_reply() -> String {
    json!({
        "error": {
            "message": "This model's maximum context length is 4096 tokens. However, your messages resulted in 9000 tokens.",
            "type": "invalid_request_error",
            "code": "context_length_exceeded"
        }
    })
    .to_string()
}

struct Harness {
    agent: Agent,
    history: Vec<Message>,
    events: Arc<Mutex<Vec<Event>>>,
}

impl Harness {
    fn new(stub: &Stub) -> Self {
        let provider = OpenAiCompatibleProvider::new(&stub.base_url, "sk-test", "test-model");
        let mut agent = Agent::new(provider, None);
        agent.streaming = false;
        agent.session_id = Some("test-session".to_string());
        Self {
            agent,
            history: vec![Message::system("you are a test agent")],
            events: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn turn(&mut self, input: &str) -> anyhow::Result<aivora_agent::TurnReport> {
        let events = self.events.clone();
        let mut emit = move |e: Event| events.lock().unwrap().push(e);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(self.agent.run_turn_detailed(
                &mut self.history,
                input,
                &mut emit,
                &mut |_, _| Approval::Deny,
            ))
    }

    fn turn_watching(
        &mut self,
        input: &str,
        watch: &mut (dyn FnMut(&Event) + Send),
    ) -> anyhow::Result<aivora_agent::TurnReport> {
        let events = self.events.clone();
        let mut emit = move |e: Event| {
            watch(&e);
            events.lock().unwrap().push(e);
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(self.agent.run_turn_detailed(
                &mut self.history,
                input,
                &mut emit,
                &mut |_, _| Approval::Deny,
            ))
    }

    fn compact(&mut self) -> anyhow::Result<aivora_agent::CompactionReport> {
        let events = self.events.clone();
        let mut emit = move |e: Event| events.lock().unwrap().push(e);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(self.agent.compact_now(&mut self.history, &mut emit))
    }

    /// Fill the history with earlier turns, `chars` of user text each, so the
    /// token estimate reaches a test-sized window.
    fn prefill(&mut self, turns: usize, chars: usize) {
        for index in 0..turns {
            self.history.push(Message::user(&format!(
                "earlier task {index}: {}",
                "x".repeat(chars)
            )));
            self.history
                .push(Message::assistant(&format!("done {index}")));
        }
    }

    fn notices(&self) -> Vec<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                Event::Notice { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn turn_numbers(&self) -> Vec<u64> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                Event::TurnStarted { turn } => Some(*turn),
                _ => None,
            })
            .collect()
    }
}

/// A follow-up message is not folded into the turn in flight: it starts the
/// next turn, after the first has ended, and carries its own `turn_started`.
#[test]
fn a_follow_up_starts_its_own_turn_after_the_first_ends() {
    let stub = stub_scripted(vec![
        (200, text_reply("first answer")),
        (200, text_reply("second answer")),
    ]);
    let mut harness = Harness::new(&stub);
    harness.agent.follow_up.push("and then the changelog");

    let report = harness.turn("hello").expect("the turn succeeds");

    assert_eq!(harness.turn_numbers(), vec![1, 2], "two turns, in order");
    assert_eq!(report.text, "second answer", "the report is the last turn");
    let contents: Vec<Option<String>> = harness
        .history
        .iter()
        .map(|message| message.content.clone())
        .collect();
    assert!(contents.contains(&Some("and then the changelog".to_string())));
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "one request per turn");
    assert!(
        requests[1].to_string().contains("first answer"),
        "the second turn sees what the first answered"
    );
    assert!(
        requests[1].to_string().contains("and then the changelog"),
        "and the follow-up itself"
    );
}

/// The user stopping a turn is not a reason to start more work: queued
/// follow-ups are dropped, with a notice rather than silence.
#[test]
fn a_cancelled_turn_drops_queued_follow_ups_and_says_so() {
    let stub = stub_scripted(vec![(200, text_reply("never seen"))]);
    let mut harness = Harness::new(&stub);
    harness.agent.follow_up.push("never runs");
    let token = harness.agent.cancel.clone();
    let mut cancelled = false;
    let report = harness
        .turn_watching("hello", &mut |event: &Event| {
            if matches!(event, Event::UserMessage { .. }) && !cancelled {
                cancelled = true;
                token.cancel();
            }
        })
        .expect("a cancelled turn still settles");
    assert_eq!(report.stop(), aivora_protocol::StopReason::Cancelled);
    assert_eq!(harness.turn_numbers(), vec![1], "no follow-up turn ran");
    assert!(
        harness
            .notices()
            .iter()
            .any(|notice| notice.contains("dropped 1 queued follow-up")),
        "the drop is reported: {:?}",
        harness.notices()
    );
    assert!(harness.agent.follow_up.is_empty());
}

/// `/compact`: the older turns become one summary directly after the system
/// prompt, the running turn survives, and a notice says what happened.
#[test]
fn compact_now_replaces_older_turns_with_one_summary() {
    let stub = stub_scripted(vec![(
        200,
        text_reply("we listed files and read two of them"),
    )]);
    let mut harness = Harness::new(&stub);
    harness.prefill(3, 200);
    harness.history.push(Message::user("the task I am on now"));

    let report = harness.compact().expect("compaction runs");

    assert_eq!(report.removed, 6, "three earlier turns went");
    assert!(report.describe().contains("compaction (manual)"));
    assert_eq!(harness.history[0].role, "system");
    assert_eq!(
        harness.history[1].content.as_deref(),
        Some("[Summary of earlier conversation]\nwe listed files and read two of them")
    );
    assert_eq!(
        harness.history.len(),
        3,
        "system, summary, and the running turn"
    );
    assert_eq!(
        harness.history[2].content.as_deref(),
        Some("the task I am on now")
    );
    assert!(
        !harness
            .notices()
            .iter()
            .any(|notice| notice.contains("context is near its limit")),
        "a manual compaction does not claim to be a threshold one"
    );
}

/// The summary request carries the conversation and asks for a brief; the
/// answer is what lands in the history.
#[test]
fn the_summary_request_is_the_one_the_model_answers() {
    let stub = stub_scripted(vec![(200, text_reply("a brief"))]);
    let mut harness = Harness::new(&stub);
    harness.prefill(2, 100);
    harness.history.push(Message::user("now"));
    harness.compact().expect("compaction runs");

    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 1, "one request, for the summary");
    let body = requests[0].to_string();
    assert!(body.to_lowercase().contains("summarize"), "{body}");
    assert!(body.contains("earlier task 0"), "the conversation went in");
    assert!(
        body.contains("\"tools\""),
        "the tool schema is part of the prompt the provider caches, so it goes out unchanged"
    );
    assert!(body.contains("max_tokens"), "and its answer is bounded");
}

/// The summary request is the turn's own request with a shorter tail: the model,
/// the tool schema and every message it copies are byte-identical to the request
/// the provider refused, so the provider's prompt cache serves that head instead
/// of charging for the conversation a second time.
#[test]
fn the_summary_request_repeats_the_refused_requests_head() {
    let stub = stub_scripted(vec![
        (400, overflow_reply()),
        (200, text_reply("the older work, summarised")),
        (200, text_reply("the answer")),
    ]);
    let mut harness = Harness::new(&stub);
    harness.prefill(3, 400);

    harness.turn("now").expect("the retry succeeds");

    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 3, "refused request, summary, retry");
    let refused = &requests[0];
    let summary = &requests[1];
    assert_eq!(
        summary["model"], refused["model"],
        "the same model answers the summary"
    );
    assert_eq!(
        summary["tools"], refused["tools"],
        "the tool schema is unchanged, or the cache would miss on it"
    );
    let refused_messages = refused["messages"].as_array().unwrap();
    let summary_messages = summary["messages"].as_array().unwrap();
    assert!(
        summary_messages.len() > 2,
        "the head was copied, not rebuilt as prose"
    );
    // Everything but the last message of the summary request is the refused
    // request's message at the same index, unchanged.
    for (index, message) in summary_messages[..summary_messages.len() - 1]
        .iter()
        .enumerate()
    {
        assert_eq!(message, &refused_messages[index], "message {index} differs");
    }
    let brief = summary_messages.last().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(brief.contains("Summarize"), "{brief}");
}

/// Two recoveries happen when the retry brings new material — the model answers
/// with a tool call, the round lands, and the next request is refused again. Then
/// the bound is what stops the loop.
#[test]
fn the_overflow_retry_stops_at_its_bound() {
    const ROUNDS: usize = 6;
    let dir = std::env::temp_dir().join(format!("aivora-bound-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut answers: Vec<(u16, String)> = (0..ROUNDS)
        .map(|round| {
            let file = dir.join(format!("file{round}.txt"));
            std::fs::write(&file, "x".repeat(1_400)).unwrap();
            (
                200,
                tool_reply(
                    &format!("c{round}"),
                    "read_file",
                    json!({ "path": file.to_string_lossy() }),
                ),
            )
        })
        .collect();
    // Refused, summarised, one more round, refused again, and the bound.
    answers.push((400, overflow_reply()));
    answers.push((200, text_reply("what the first half read")));
    answers.push((
        200,
        tool_reply(
            "c-late",
            "read_file",
            json!({ "path": dir.join("file0.txt").to_string_lossy() }),
        ),
    ));
    answers.push((400, overflow_reply()));
    answers.push((200, text_reply("what the second half read")));
    answers.push((400, overflow_reply()));
    let stub = stub_scripted(answers);
    let mut harness = Harness::new(&stub);
    harness.agent.compaction = CompactionSettings {
        enabled: true,
        reserve_tokens: 1000,
        keep_recent_tokens: 1_000,
    };

    let error = harness
        .turn("read it all")
        .expect_err("the bound ends the turn");
    let text = format!("{error:#}");
    assert!(text.contains("maximum context length"), "{text}");
    assert!(
        harness
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(
                event,
                Event::Notice { text, .. } if text.contains("compacting and retrying")
            ))
            .count()
            >= 1,
        "the recovery is announced: {:?}",
        harness.notices()
    );
    assert_eq!(aivora_agent::compaction::MAX_OVERFLOW_RETRIES, 2);
    // The turn ended on an error, so the last call is answered by the repair: the
    // pairing a later request depends on is intact either way.
    assert!(
        every_call_is_answered(&harness.history),
        "no call is left without its result"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An empty summary is refused instead of replacing the conversation with
/// nothing.
#[test]
fn an_empty_summary_leaves_the_history_alone() {
    let stub = stub_scripted(vec![(200, text_reply("   "))]);
    let mut harness = Harness::new(&stub);
    harness.prefill(2, 100);
    harness.history.push(Message::user("now"));
    let before = harness.history.len();

    let error = harness
        .compact()
        .expect_err("an empty summary is a failure");
    assert!(format!("{error:#}").contains("no text"), "{error:#}");
    assert_eq!(harness.history.len(), before, "nothing was replaced");
}

/// A history holding only the system prompt and the running turn has nothing
/// safe to replace, and says so rather than inventing a cut.
#[test]
fn nothing_to_compact_is_reported_plainly() {
    let stub = stub_scripted(vec![(200, text_reply("unused"))]);
    let mut harness = Harness::new(&stub);
    harness.history.push(Message::user("the only turn"));

    let error = harness.compact().expect_err("there is nothing to compact");
    assert!(
        format!("{error:#}").contains("nothing to compact"),
        "{error:#}"
    );
    assert_eq!(stub.requests.lock().unwrap().len(), 0, "no model call");
}

/// Reaching the window's reserve compacts *before* the request, so the model
/// never sees a prompt the endpoint would refuse.
#[test]
fn a_threshold_compaction_runs_before_the_request() {
    let stub = stub_scripted(vec![
        (200, text_reply("the earlier work, summarised")),
        (200, text_reply("the answer")),
    ]);
    let mut harness = Harness::new(&stub);
    harness.agent.context_window = Some(6000);
    harness.agent.compaction = CompactionSettings {
        enabled: true,
        reserve_tokens: 1000,
        keep_recent_tokens: 100,
    };
    harness.prefill(20, 2000);

    let report = harness.turn("now").expect("the turn succeeds");

    assert_eq!(report.text, "the answer");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 2, "summary first, then the real request");
    assert!(
        requests[0].to_string().to_lowercase().contains("summarize"),
        "the first request is the summary one"
    );
    assert!(
        requests[1]
            .to_string()
            .contains("Summary of earlier conversation"),
        "the real request carries the summary, not the old turns"
    );
    assert!(
        !requests[1].to_string().contains("earlier task 0"),
        "and no longer carries what was summarised"
    );
    assert!(harness
        .notices()
        .iter()
        .any(|notice| notice.contains("compaction (threshold)")));
}

/// A provider that refuses the request as too long is not the end: the turn
/// compacts, asks again, and the answer arrives.
#[test]
fn a_overflow_refusal_compacts_then_retries_within_its_bound() {
    let stub = stub_scripted(vec![
        (400, overflow_reply()),
        (200, text_reply("summary of the older work")),
        (200, text_reply("the answer after compacting")),
    ]);
    let mut harness = Harness::new(&stub);
    harness.prefill(3, 400);

    let report = harness.turn("now").expect("the retry succeeds");

    assert_eq!(report.text, "the answer after compacting");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        3,
        "refused request, summary, one retry — no third attempt"
    );
    assert!(requests[1].to_string().to_lowercase().contains("summarize"));
    assert!(requests[2]
        .to_string()
        .contains("Summary of earlier conversation"));
    assert!(harness
        .notices()
        .iter()
        .any(|notice| notice.contains("compacting and retrying")));
}

/// A refusal that is not about context size is passed straight up: compacting
/// would not fix a rate limit, and it would cost the user their context.
#[test]
fn a_rate_limit_refusal_does_not_compact() {
    let stub = stub_scripted(vec![(
        400,
        json!({"error": {"message": "Rate limit reached: too many tokens per minute"}}).to_string(),
    )]);
    let mut harness = Harness::new(&stub);
    harness.prefill(2, 200);

    let error = harness.turn("now").expect_err("the turn fails");
    assert!(format!("{error:#}").to_lowercase().contains("rate limit"));
    assert_eq!(
        stub.requests.lock().unwrap().len(),
        1,
        "no summary request: nothing was compacted"
    );
}

/// A turn that fails on the provider still leaves a history the next request
/// can be built from: every assistant tool call has an answer.
#[test]
fn a_provider_failure_leaves_no_orphan_tool_call() {
    let stub = stub_scripted(vec![
        (
            200,
            sse(&[
                json!({"choices": [{"delta": {"tool_calls": [
                    {"index": 0, "id": "c1", "function": {"name": "ls", "arguments": "{\"path\":\".\"}"}}
                ]}}]}),
                json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
            ]),
        ),
        (
            500,
            json!({"error": {"message": "upstream exploded"}}).to_string(),
        ),
    ]);
    let mut harness = Harness::new(&stub);
    harness.agent.gate = aivora_gate::Gate::default().with_mode(aivora_gate::Mode::FullAccess);

    let error = harness.turn("list the files").expect_err("the turn fails");
    assert!(format!("{error:#}").contains("upstream"), "{error:#}");

    let calls: Vec<String> = harness
        .history
        .iter()
        .filter(|message| message.role == "assistant")
        .filter_map(|message| message.tool_calls.as_ref())
        .flat_map(|calls| {
            calls
                .as_array()
                .map(|calls| {
                    calls
                        .iter()
                        .filter_map(|call| call.get("id").and_then(|id| id.as_str()))
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
        .collect();
    let answered: Vec<String> = harness
        .history
        .iter()
        .filter_map(|message| message.tool_call_id.clone())
        .collect();
    assert_eq!(calls, vec!["c1".to_string()]);
    assert_eq!(answered, calls, "every call has its result");
}

/// After the retry the provider still refuses: the turn ends with the real
/// reason, and the history is still a valid pairing.
#[test]
fn an_overflow_after_the_retry_ends_the_turn() {
    let stub = stub_scripted(vec![
        (400, overflow_reply()),
        (200, text_reply("still not enough room")),
        (400, overflow_reply()),
    ]);
    let mut harness = Harness::new(&stub);
    harness.prefill(3, 400);

    let error = harness.turn("now").expect_err("two overflows end the turn");
    let text = format!("{error:#}");
    assert!(text.contains("maximum context length"), "{text}");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(requests.len(), 3, "no endless retry loop");
    assert!(
        !harness
            .history
            .iter()
            .any(|message| message.role == "assistant" && message.tool_calls.is_some()),
        "nothing was left hanging"
    );
}

/// One turn cannot compact for ever: the collect of compactions is bounded, so
/// a conversation that cannot be made to fit fails instead of looping.
#[test]
fn the_compaction_budget_is_bounded() {
    assert_eq!(aivora_agent::compaction::MAX_COMPACTIONS_PER_RUN, 8);
}

/// A listener that waits before answering, so a run budget can expire while a
/// request is in flight.
fn stub_delayed(answers: Vec<(u16, String)>, delay: Duration) -> Stub {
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
            let (status, body) = &answers[i.min(answers.len() - 1)];
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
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

/// A message steered into a turn lands in the history as a user message, but it
/// is not where the turn started: a compaction in that round must keep both the
/// turn's own request and the steered note.
#[test]
fn a_compaction_mid_turn_keeps_the_request_it_started_with() {
    let stub = stub_scripted(vec![
        (200, text_reply("the earlier work, summarised")),
        (200, text_reply("the answer")),
    ]);
    let mut harness = Harness::new(&stub);
    harness.agent.context_window = Some(6000);
    harness.agent.compaction = CompactionSettings {
        enabled: true,
        reserve_tokens: 1000,
        keep_recent_tokens: 100,
    };
    harness.prefill(20, 2000);
    harness.agent.steering.push("a note typed while it ran");

    let report = harness
        .turn("the request that started this turn")
        .expect("the turn succeeds");

    assert_eq!(report.text, "the answer");
    let requests = stub.requests.lock().unwrap();
    let after_compaction = requests
        .iter()
        .find(|body| body.to_string().contains("Summary of earlier conversation"))
        .expect("a request carried the summary");
    let body = after_compaction.to_string();
    assert!(
        body.contains("the request that started this turn"),
        "the turn keeps the request it started with: {body}"
    );
    assert!(
        body.contains("a note typed while it ran"),
        "and the steered note rides along: {body}"
    );
}

/// A provider failure ends the turn, so a queued follow-up will never run: it is
/// dropped with a notice instead of surfacing later, out of nowhere.
#[test]
fn a_provider_error_drops_queued_follow_ups_and_says_so() {
    let stub = stub_scripted(vec![(
        400,
        json!({"error": {"message": "invalid api key"}}).to_string(),
    )]);
    let mut harness = Harness::new(&stub);
    harness.agent.follow_up.push("never runs");

    let error = harness.turn("hello").expect_err("the turn fails");

    assert!(format!("{error:#}").contains("invalid api key"));
    assert!(
        harness
            .notices()
            .iter()
            .any(|notice| notice.contains("dropped 1 queued follow-up")),
        "the drop is reported: {:?}",
        harness.notices()
    );
    assert!(harness.agent.follow_up.is_empty());
}

/// Running out of budget ends the turn the same way: the queue goes, with a
/// notice, rather than waiting for a turn that already ended.
#[test]
fn a_budget_timeout_drops_queued_follow_ups_and_says_so() {
    let stub = stub_delayed(
        vec![(200, text_reply("too late"))],
        Duration::from_millis(400),
    );
    let mut harness = Harness::new(&stub);
    harness.agent.run_budget = Some(Duration::from_millis(50));
    harness.agent.follow_up.push("never runs");

    let report = harness
        .turn("hello")
        .expect("a timed-out turn still settles");

    assert!(matches!(
        report.outcome,
        aivora_backend::TurnOutcome::Failed(_)
    ));
    assert!(
        harness
            .notices()
            .iter()
            .any(|notice| notice.contains("dropped 1 queued follow-up")),
        "the drop is reported: {:?}",
        harness.notices()
    );
    assert!(harness.agent.follow_up.is_empty());
}

/// When an overflow cannot be compacted, the error says both halves: what the
/// provider refused and that there was nothing safe to cut. "nothing to compact"
/// alone reads as if the request had never been sent.
#[test]
fn an_overflow_with_nothing_to_compact_explains_both_halves() {
    let stub = stub_scripted(vec![(400, overflow_reply())]);
    let mut harness = Harness::new(&stub);
    // One request, no earlier turn: there is nothing safe to replace.
    let error = harness
        .turn("the only request")
        .expect_err("the turn fails");

    let text = format!("{error:#}");
    assert!(text.contains("too long"), "it names the refusal: {text}");
    assert!(
        text.contains("could not be compacted"),
        "and says the context could not be shrunk: {text}"
    );
}

// ----------------------------------------------------------------- one long turn
//
// One `--print` request that calls tools twenty-four times is the shape the old
// compaction gave up on: every message in the history belongs either to the
// system prompt or to the turn that is running, so the cut had no legal place,
// `NothingToCompact` was reported once, and the turn was locked out of
// compacting for the rest of its life. What is asserted below is not a byte
// count but the shape: the request stops growing, old output is pulled down in
// place, no call is orphaned, and an overflow is still recovered from.

/// An answer that calls one tool, over the wire.
fn tool_reply(id: &str, name: &str, arguments: Value) -> String {
    sse(&[
        json!({"choices": [{"delta": {"tool_calls": [
            {"index": 0, "id": id, "function": {"name": name, "arguments": arguments.to_string()}}
        ]}}]}),
        json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
    ])
}

/// A plain answer from a provider that reports no usage at all, so every
/// decision below is made on the local estimate.
fn text_reply_without_usage(text: &str) -> String {
    sse(&[json!({"choices": [{"delta": {"content": text}, "finish_reason": "stop"}]})])
}

/// Every `tool` message answers a call the assistant made just before it, and
/// every call is answered: the one shape a strict provider accepts.
fn every_call_is_answered(history: &[Message]) -> bool {
    let mut waiting: Vec<String> = Vec::new();
    for message in history {
        if let Some(calls) = &message.tool_calls {
            if !waiting.is_empty() {
                return false;
            }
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
            let Some(index) = waiting.iter().position(|open| open == id) else {
                return false;
            };
            waiting.remove(index);
        }
    }
    waiting.is_empty()
}

/// A directory of `count` files of about 20 KB each, and their paths. Fresh per
/// test, cleaned up by the caller.
fn twenty_kilobyte_files(count: usize, tag: &str) -> (std::path::PathBuf, Vec<String>) {
    let dir = std::env::temp_dir().join(format!("aivora-long-turn-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut paths = Vec::new();
    for index in 0..count {
        let path = dir.join(format!("file{index}.txt"));
        let mut body = String::with_capacity(20_500);
        for line in 0..400 {
            body.push_str(&format!(
                "file {index} line {line} of a fixture: {}\n",
                "x".repeat(20)
            ));
        }
        std::fs::write(&path, body).unwrap();
        paths.push(path.to_string_lossy().to_string());
    }
    (dir, paths)
}

/// The characters one recorded request body carries, as the provider saw it.
fn body_chars(body: &Value) -> usize {
    body.to_string().chars().count()
}

/// One answer per round, each calling `read_file` on its own fixture.
fn reading_rounds(paths: &[String]) -> Vec<(u16, String)> {
    paths
        .iter()
        .enumerate()
        .map(|(round, path)| {
            (
                200,
                tool_reply(
                    &format!("call{round}"),
                    "read_file",
                    json!({ "path": path }),
                ),
            )
        })
        .collect()
}

/// Twenty-four rounds of 20 KB output inside a single user turn, from a provider
/// that reports no usage. The request must stay bounded, the older output must be
/// pulled down in place, and the call/result pairs must survive all of it.
#[test]
fn a_single_turn_of_twenty_four_rounds_stays_bounded_without_usage() {
    const ROUNDS: usize = 24;
    let (dir, paths) = twenty_kilobyte_files(ROUNDS, "bounded");
    let mut answers = reading_rounds(&paths);
    answers.push((200, text_reply_without_usage("read everything")));
    let stub = stub_scripted(answers);

    let mut harness = Harness::new(&stub);
    // A window a few rounds wide: 32 000 tokens, of which the reserve takes the
    // quarter the code allows it — 8 000 — so trimming starts at 24 000
    // estimated tokens, about 96 KB of text.
    harness.agent.context_window = Some(32_000);
    harness.agent.compaction = CompactionSettings {
        enabled: true,
        reserve_tokens: 16_384,
        keep_recent_tokens: 1_000,
    };

    let report = harness
        .turn("read the whole directory")
        .expect("the turn ends");

    assert_eq!(report.text, "read everything");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        ROUNDS + 1,
        "one request per round and one for the answer, with no summary request"
    );

    // The request stops growing. Twenty-four rounds at 20 KB each is 480 KB of
    // text; nothing the model was sent comes close.
    let biggest = requests.iter().map(body_chars).max().unwrap();
    assert!(
        biggest < 200_000,
        "the request stayed bounded: {biggest} characters"
    );

    // And the older output was pulled down in place rather than summarised: the
    // newest request carries the marker, the first one cannot.
    assert!(
        requests.last().unwrap().to_string().contains("[shortened]"),
        "older tool output was shortened in place"
    );
    assert!(
        !requests[0].to_string().contains("[shortened]"),
        "the first request had nothing old to shorten"
    );
    assert!(
        !harness
            .notices()
            .iter()
            .any(|notice| notice.contains("compaction (threshold)")),
        "the cheap pass was enough: {:?}",
        harness.notices()
    );

    // No message was removed, so no call lost its result.
    assert!(
        every_call_is_answered(&harness.history),
        "every tool call still has its result"
    );
    assert_eq!(
        harness
            .history
            .iter()
            .filter(|message| message.role == "tool")
            .count(),
        ROUNDS,
        "shortening keeps the message count"
    );
    drop(requests);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same single-turn shape, but the provider refuses the request as too long.
/// The recovery has to cut inside the turn — there is nothing before it — and the
/// request the turn is answering has to survive that cut.
#[test]
fn an_overflow_inside_a_single_turn_recovers_by_cutting_the_turn() {
    const ROUNDS: usize = 6;
    let (dir, paths) = twenty_kilobyte_files(ROUNDS, "overflow");
    let mut answers = reading_rounds(&paths);
    answers.push((400, overflow_reply()));
    answers.push((200, text_reply_without_usage("what the turn had read")));
    answers.push((200, text_reply_without_usage("recovered after compacting")));
    let stub = stub_scripted(answers);

    let mut harness = Harness::new(&stub);
    // No window configured, so nothing compacts before the request: the refusal
    // is the only thing that starts the recovery, which is the path under test.
    harness.agent.context_window = None;
    harness.agent.compaction = CompactionSettings {
        enabled: true,
        reserve_tokens: 16_384,
        keep_recent_tokens: 20_000,
    };

    let report = harness
        .turn("read the whole directory")
        .expect("the recovery answers");

    assert_eq!(report.text, "recovered after compacting");
    let requests = stub.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        ROUNDS + 3,
        "six rounds, the refusal, the summary, the answer"
    );
    assert!(
        requests[ROUNDS + 1]
            .to_string()
            .to_lowercase()
            .contains("summarize"),
        "the request after the refusal is the summary one"
    );

    // The cut landed inside the turn, and the turn is still answering the same
    // request: the summary and the request sit in front of what is left.
    let after = requests.last().unwrap().to_string();
    assert!(
        after.contains("Summary of earlier conversation"),
        "the retry carries the summary: {after}"
    );
    assert!(
        after.contains("read the whole directory"),
        "and the request it is answering: {after}"
    );

    assert!(
        harness
            .notices()
            .iter()
            .any(|notice| notice.contains("compacting and retrying")),
        "the recovery is reported: {:?}",
        harness.notices()
    );
    assert!(
        every_call_is_answered(&harness.history),
        "the cut left no call without its result"
    );
    assert_eq!(
        harness
            .history
            .iter()
            .filter(|message| message
                .content
                .as_deref()
                .is_some_and(|content| content.starts_with("[Summary of earlier conversation]")))
            .count(),
        1,
        "exactly one summary"
    );
    drop(requests);
    let _ = std::fs::remove_dir_all(&dir);
}
