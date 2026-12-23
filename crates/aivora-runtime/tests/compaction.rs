//! Compaction through the backend: `/compact` on a real session writes the
//! summary into the stored transcript, so a resume continues from it.

use aivora_agent::Agent;
use aivora_backend::{AgentBackend, TurnOutcome};
use aivora_protocol::PromptRequest;
use aivora_provider::{Message, OpenAiCompatibleProvider};
use aivora_runtime::{InProcessBackend, Recorder, SessionStore};
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SESSION: &str = "s-compact";

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-runtime-compact-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Read one whole HTTP request off `stream`: head, then as much body as the
/// `content-length` promised.
///
/// The whole body matters now that a summary request carries the turn's tool
/// schema: that is tens of kilobytes, and a stub that reads one 8 KiB chunk and
/// answers would answer while the client is still writing, which the client sees
/// as a broken pipe rather than as a reply.
fn read_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(head_end) = text.find(
                    "

",
                ) {
                    let len = text[..head_end]
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buf.len() >= head_end + 4 + len {
                        break;
                    }
                }
            }
        }
    }
    buf
}

/// A stub answering one SSE text reply per request.
fn stub_reply(text: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let body = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "choices": [{"delta": {"content": text}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110}
        })
    );
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _request = read_request(&mut stream);
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });
    format!("http://127.0.0.1:{port}/v1")
}

/// A listener that reads and never answers, so a turn stays in flight.
fn stalled_endpoint() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut sink = [0u8; 2048];
            let _ = stream.read(&mut sink);
            std::thread::sleep(Duration::from_millis(500));
        }
    });
    format!("http://127.0.0.1:{port}/v1")
}

fn backend(dir: &Path, base_url: &str, history: Vec<Message>) -> InProcessBackend {
    let store = Arc::new(Mutex::new(
        SessionStore::open(&dir.join("sessions.db")).unwrap(),
    ));
    let provider = OpenAiCompatibleProvider::new(base_url, "sk-test", "m");
    let mut agent = Agent::new(provider, None);
    // A known window is what makes a compaction part of the contract at all.
    agent.context_window = Some(131_072);
    let recorder = Recorder::new(SESSION.to_string(), 0, store.clone(), None);
    InProcessBackend::new(
        SESSION.to_string(),
        dir.to_path_buf(),
        store,
        agent,
        history,
        recorder,
        Vec::new(),
        Arc::new(Mutex::new(Vec::new())),
    )
}

fn seeded_history() -> Vec<Message> {
    let mut history = vec![
        Message::system("you are a test agent"),
        Message::user("first task"),
        Message::assistant("did it"),
        Message::user("second task"),
        Message::assistant("did that too"),
        Message::user("the task I am on now"),
    ];
    history.push(Message::assistant("a placeholder answer"));
    history
}

#[test]
fn compact_now_stores_the_summary_a_resume_then_sees() {
    let dir = temp_dir("store");
    let base_url = stub_reply("we listed files, read two of them, and fixed the config");
    let backend = backend(&dir, &base_url, seeded_history());

    assert_eq!(backend.context_window(), Some(131_072));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let line = rt
        .block_on(backend.compact_now())
        .expect("the compaction runs");
    assert!(line.contains("compaction (manual)"), "{line}");
    assert!(line.contains("4 earlier message(s)"), "{line}");

    // A resume reads the stored transcript, so the summary has to be in it.
    let store = backend.store();
    let store = store.lock().unwrap();
    let stored = store.load_messages(SESSION).expect("the transcript loads");
    assert!(
        stored
            .iter()
            .any(|line| line.contains("[Summary of earlier conversation]")),
        "the summary is stored: {stored:?}"
    );
    assert!(
        stored
            .iter()
            .any(|line| line.contains("we listed files, read two of them")),
        "and it is the model's own brief"
    );
    assert!(
        stored[0].contains("you are a test agent"),
        "the system prompt is still first"
    );
    assert!(
        !stored.iter().any(|line| line.contains("first task")),
        "what was summarised is gone from the transcript"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn compact_is_refused_while_a_turn_is_running() {
    let dir = temp_dir("busy");
    let base_url = stalled_endpoint();
    let backend = backend(&dir, &base_url, seeded_history());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let refusal = rt.block_on(async {
        let handle = backend
            .prompt(PromptRequest {
                session: SESSION.to_string(),
                content: "hello".to_string(),
            })
            .await
            .expect("the turn starts");
        for _ in 0..200 {
            if backend.is_busy(SESSION) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(backend.is_busy(SESSION));
        let refusal = backend.compact_now().await;
        backend.cancel(SESSION);
        let outcome = handle.outcome().await;
        // The stalled endpoint either honours the cancel or dies on its own; a
        // compact, though, must have been refused while it was still running.
        assert!(
            matches!(outcome, TurnOutcome::Cancelled | TurnOutcome::Failed(_)),
            "{outcome:?}"
        );
        refusal
    });
    let error = refusal.expect_err("the agent belongs to the running turn");
    assert!(error.contains("a turn is running"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn follow_up_needs_a_running_turn_and_then_reaches_its_own_queue() {
    let dir = temp_dir("follow");
    let base_url = stalled_endpoint();
    let agent = Agent::new(
        OpenAiCompatibleProvider::new(&base_url, "sk-test", "m"),
        None,
    );
    let queue = agent.follow_up.clone();
    let store = Arc::new(Mutex::new(
        SessionStore::open(&dir.join("sessions.db")).unwrap(),
    ));
    let recorder = Recorder::new(SESSION.to_string(), 0, store.clone(), None);
    let backend = InProcessBackend::new(
        SESSION.to_string(),
        dir.to_path_buf(),
        store,
        agent,
        Vec::new(),
        recorder,
        Vec::new(),
        Arc::new(Mutex::new(Vec::new())),
    );

    match backend.follow_up(SESSION, "too early".to_string()) {
        Err(aivora_backend::BackendError::Idle(session)) => assert_eq!(session, SESSION),
        other => panic!("expected Idle for a session with no turn, got {other:?}"),
    }
    match backend.follow_up("someone-else", "hello".to_string()) {
        Err(aivora_backend::BackendError::NoSession(session)) => {
            assert_eq!(session, "someone-else")
        }
        other => panic!("expected NoSession, got {other:?}"),
    }
    assert!(queue.is_empty(), "a refused message is not queued");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let handle = backend
            .prompt(PromptRequest {
                session: SESSION.to_string(),
                content: "hi".to_string(),
            })
            .await
            .expect("the turn starts");
        for _ in 0..200 {
            if backend.is_busy(SESSION) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        backend
            .follow_up(SESSION, "and then the changelog".to_string())
            .expect("a follow-up is accepted while a turn runs");
        assert!(!queue.is_empty(), "it reached the queue of that turn");
        backend.cancel(SESSION);
        let _ = handle.outcome().await;
    });
    let _ = std::fs::remove_dir_all(&dir);
}
