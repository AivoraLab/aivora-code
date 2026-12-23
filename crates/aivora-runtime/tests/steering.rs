//! Steering through the backend, end to end: a message is accepted only while
//! a turn runs, and lands in the queue that turn drains. No model answers here
//! — the point is the plumbing between the surface and the turn.

use aivora_agent::Agent;
use aivora_backend::{AgentBackend, BackendError, TurnOutcome};
use aivora_protocol::PromptRequest;
use aivora_provider::OpenAiCompatibleProvider;
use aivora_runtime::{InProcessBackend, Recorder, SessionStore};
use std::io::Read;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-runtime-steer-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn steering_needs_a_running_turn_and_then_reaches_it() {
    // A listener that reads the request and never answers: the turn stays in
    // flight, which is exactly the window steering exists for.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut sink = [0u8; 2048];
            let _ = stream.read(&mut sink);
            std::thread::sleep(Duration::from_millis(500));
        }
    });

    let dir = temp_dir("steer");
    let store = Arc::new(Mutex::new(
        SessionStore::open(&dir.join("sessions.db")).unwrap(),
    ));
    let provider =
        OpenAiCompatibleProvider::new(&format!("http://127.0.0.1:{port}/v1"), "sk-test", "m");
    let agent = Agent::new(provider, None);
    let queue = agent.steering.clone();
    let recorder = Recorder::new("s-steer".to_string(), 0, store.clone(), None);
    let backend = InProcessBackend::new(
        "s-steer".to_string(),
        dir.clone(),
        store,
        agent,
        Vec::new(),
        recorder,
        Vec::new(),
        Arc::new(Mutex::new(Vec::new())),
    );

    // Idle: refused, and said so, rather than queued behind the user's back.
    match backend.steer("s-steer", "too early".to_string()) {
        Err(BackendError::Idle(session)) => assert_eq!(session, "s-steer"),
        other => panic!("expected Idle for a session with no turn, got {other:?}"),
    }
    assert!(queue.is_empty(), "a refused message is not queued");

    // Steering for another session is refused too.
    match backend.steer("someone-else", "hello".to_string()) {
        Err(BackendError::NoSession(session)) => assert_eq!(session, "someone-else"),
        other => panic!("expected NoSession, got {other:?}"),
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let outcome = rt.block_on(async {
        let handle = backend
            .prompt(PromptRequest {
                session: "s-steer".to_string(),
                content: "hi".to_string(),
            })
            .await
            .expect("the turn starts");
        for _ in 0..200 {
            if backend.is_busy("s-steer") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(backend.is_busy("s-steer"), "the turn is running");

        backend
            .steer("s-steer", "also check b.txt".to_string())
            .expect("steering is accepted while a turn runs");
        assert!(
            !queue.is_empty(),
            "the message reached the queue of the running turn"
        );

        backend.cancel("s-steer");
        handle.outcome().await
    });
    assert!(
        matches!(outcome, TurnOutcome::Cancelled | TurnOutcome::Failed(_)),
        "{outcome:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
