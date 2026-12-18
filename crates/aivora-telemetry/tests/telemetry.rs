//! Independent behavior tests for the project-local telemetry sink.

use aivora_protocol::{Envelope, Event, Usage};
use aivora_telemetry::TelemetrySink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-telemetry-test-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
fn usage_event(input: u64, output: u64, cached: u64) -> Event {
    Event::Usage {
        usage: Usage {
            input_tokens: input,
            output_tokens: output,
            cached_tokens: cached,
        },
    }
}

#[test]
fn open_creates_never_commit_guard_without_overwriting() {
    let dir = temp_dir("guard");
    assert_eq!(
        TelemetrySink::events_path(&dir),
        dir.join(".aivora").join("events.sqlite")
    );
    let sink = TelemetrySink::open(&dir).unwrap();
    assert_eq!(sink.path, TelemetrySink::events_path(&dir));
    let guard = dir.join(".aivora").join(".gitignore");
    let content = std::fs::read_to_string(&guard).unwrap();
    assert!(
        content.lines().any(|l| l.trim() == "*"),
        "guard ignores everything: {content}"
    );
    drop(sink);
    // A user-customized guard is never overwritten on reopen.
    std::fs::write(&guard, "# mine\n").unwrap();
    let _sink = TelemetrySink::open(&dir).unwrap();
    assert_eq!(std::fs::read_to_string(&guard).unwrap(), "# mine\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn record_and_recent_queries() {
    let dir = temp_dir("recent");
    let sink = TelemetrySink::open(&dir).unwrap();
    sink.record(&Envelope::new(
        "s1",
        0,
        Event::UserMessage { text: "hi".into() },
    ))
    .unwrap();
    sink.record(&Envelope::new(
        "s1",
        1,
        Event::ToolCall {
            id: "c1".into(),
            name: "read".into(),
            arguments: serde_json::json!({"path": "a.rs"}),
        },
    ))
    .unwrap();
    sink.record(&Envelope::new(
        "s2",
        0,
        Event::ToolResult {
            id: "c2".into(),
            name: "bash".into(),
            ok: true,
            output: "done".into(),
        },
    ))
    .unwrap();

    let all = sink.recent(0).unwrap();
    assert_eq!(all.len(), 3);
    // Oldest first within the window; lines are envelopes.
    let first: Envelope = serde_json::from_str(&all[0]).unwrap();
    assert_eq!(first.session, "s1");
    assert_eq!(sink.recent(2).unwrap().len(), 2, "limit keeps the newest");
    assert_eq!(sink.recent_by_session("s1", 10).unwrap().len(), 2);
    assert_eq!(sink.recent_by_session("nope", 10).unwrap().len(), 0);
    assert_eq!(sink.recent_by_tool("read", 10).unwrap().len(), 1);
    assert_eq!(sink.recent_by_tool("bash", 10).unwrap().len(), 1);
    assert_eq!(
        sink.recent_events(Some("s1"), Some("read"), 10)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        sink.recent_events(Some("s2"), Some("read"), 10)
            .unwrap()
            .len(),
        0
    );

    // A second record for the same (session, seq) is a conflict, not a
    // silent overwrite: a stored event must never change behind a reader.
    let conflict = sink.record(&Envelope::new(
        "s1",
        0,
        Event::UserMessage {
            text: "edited".into(),
        },
    ));
    assert!(
        conflict.is_err(),
        "duplicate (session, seq) must be refused: {conflict:?}"
    );
    let s1 = sink.recent_by_session("s1", 10).unwrap();
    assert_eq!(s1.len(), 2, "the refused record added nothing");
    let oldest: Envelope = serde_json::from_str(&s1[0]).unwrap();
    assert!(
        matches!(&oldest.event, Event::UserMessage { text } if text == "hi"),
        "the original event survives: {:?}",
        oldest.event
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Tool-call *state* events carry a tool name too; filtering recent
/// events by tool should find them, not just announcements/results.
#[test]
fn recent_by_tool_includes_tool_call_state_events() {
    let dir = temp_dir("tool-state");
    let sink = TelemetrySink::open(&dir).unwrap();
    sink.record(&Envelope::new(
        "s1",
        0,
        Event::ToolCallState {
            id: "c1".into(),
            name: "bash".into(),
            kind: aivora_protocol::ToolKind::Execute,
            status: aivora_protocol::ToolStatus::InProgress,
        },
    ))
    .unwrap();
    assert_eq!(sink.recent_by_tool("bash", 10).unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn usage_summary_and_per_session() {
    let dir = temp_dir("usage");
    let sink = TelemetrySink::open(&dir).unwrap();
    sink.record(&Envelope::new("s1", 0, usage_event(100, 40, 10)))
        .unwrap();
    sink.record(&Envelope::new("s1", 1, usage_event(50, 10, 5)))
        .unwrap();
    sink.record(&Envelope::new("s2", 0, usage_event(10, 2, 0)))
        .unwrap();
    sink.record(&Envelope::new("s3", 0, Event::notice("no usage here")))
        .unwrap();

    let summary = sink.usage_summary().unwrap();
    assert_eq!(summary.len(), 2, "only sessions with usage events");
    assert_eq!(summary[0].session, "s1", "heaviest first");
    assert_eq!(summary[0].input_tokens, 150);
    assert_eq!(summary[0].output_tokens, 50);
    assert_eq!(summary[0].cached_tokens, 15);
    assert_eq!(summary[0].usage_events, 2);
    assert_eq!(summary[1].session, "s2");

    let s2 = sink.usage_for_session("s2").unwrap().unwrap();
    assert_eq!(
        (s2.input_tokens, s2.output_tokens, s2.usage_events),
        (10, 2, 1)
    );
    assert!(sink.usage_for_session("s3").unwrap().is_none());
    assert!(sink.usage_for_session("missing").unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn legacy_rows_without_projections_are_backfilled_on_open() {
    let dir = temp_dir("legacy");
    let sink = TelemetrySink::open(&dir).unwrap();
    drop(sink);
    // A row as an older build left it: JSON only, projection columns NULL.
    let legacy = Envelope::new("old", 0, usage_event(7, 3, 1));
    let conn = rusqlite::Connection::open(TelemetrySink::events_path(&dir)).unwrap();
    conn.execute(
        "INSERT INTO events (session, seq, json) VALUES ('old', 0, ?1)",
        rusqlite::params![legacy.to_json()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO events (session, seq, json) VALUES ('old', 1, 'not json')",
        [],
    )
    .unwrap();
    drop(conn);

    let sink = TelemetrySink::open(&dir).unwrap();
    let usage = sink.usage_for_session("old").unwrap().unwrap();
    assert_eq!(
        (usage.input_tokens, usage.output_tokens, usage.cached_tokens),
        (7, 3, 1)
    );
    assert_eq!(sink.recent_by_session("old", 10).unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unknown_events_are_recorded_and_retrievable() {
    let dir = temp_dir("unknown");
    let sink = TelemetrySink::open(&dir).unwrap();
    let event = Event::unknown(serde_json::json!({"type": "hologram", "depth": 2}));
    sink.record(&Envelope::new("s1", 0, event)).unwrap();
    let lines = sink.recent_by_session("s1", 10).unwrap();
    assert_eq!(lines.len(), 1);
    let back: Envelope = serde_json::from_str(&lines[0]).unwrap();
    assert!(back.event.is_unknown());
    assert_eq!(back.event.type_tag(), "hologram");
    let _ = std::fs::remove_dir_all(&dir);
}
