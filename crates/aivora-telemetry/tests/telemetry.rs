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
/// Open `dir` as a workspace's state directory with no older database to adopt:
/// what a fresh workspace, or one whose state was already moved, looks like.
fn open(dir: &std::path::Path) -> TelemetrySink {
    TelemetrySink::open_in(dir, None).expect("the sink opens").0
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
fn the_sink_lives_in_the_state_directory_it_is_given() {
    let state = temp_dir("state");
    assert_eq!(
        TelemetrySink::events_path(&state),
        state.join("events.sqlite")
    );
    let sink = open(&state);
    assert_eq!(sink.path, TelemetrySink::events_path(&state));
    assert!(sink.path.is_file(), "the database was created");
    drop(sink);
    // Nothing was written beside the state directory: not in a workspace,
    // because no workspace was given, and not in the process's own directory.
    assert!(!state.join(".aivora").exists());
    let _ = std::fs::remove_dir_all(&state);
}

/// A directory that can still end up inside a repository — the one an older build
/// used, which the sink falls back to when a move fails — is kept out of git, and
/// a `.gitignore` the user has customized is never overwritten.
#[test]
fn the_fallback_location_keeps_its_never_commit_guard() {
    // A workspace whose older database cannot be adopted: the staging name the
    // copy would use is taken by a directory, so the copy fails and the sink
    // stays where the rows already are.
    let state = temp_dir("guard-state");
    let workspace = temp_dir("guard-workspace");
    let legacy = workspace.join(".aivora").join("events.sqlite");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let rows = open(legacy.parent().unwrap());
    rows.record(&Envelope::new(
        "s1",
        0,
        Event::UserMessage { text: "hi".into() },
    ))
    .unwrap();
    drop(rows);
    std::fs::create_dir_all(state.join("events.adopting")).unwrap();

    let (sink, adoption) = TelemetrySink::open_in(&state, Some(&legacy)).expect("the sink opens");
    assert_eq!(sink.path, legacy, "the rows are still where they were");
    assert!(
        matches!(adoption, aivora_telemetry::Adoption::Kept { .. }),
        "{adoption:?}"
    );
    assert_eq!(sink.recent(10).unwrap().len(), 1, "and still readable");
    drop(sink);
    assert!(legacy.is_file(), "nothing was deleted");
    assert!(
        !state.join("events.sqlite").exists(),
        "a failed copy must not look like a successful one"
    );

    let guard = workspace.join(".aivora").join(".gitignore");
    let content = std::fs::read_to_string(&guard).unwrap();
    assert!(
        content.lines().any(|line| line.trim() == "*"),
        "guard ignores everything: {content}"
    );
    // A user-customized guard is never overwritten on reopen.
    std::fs::write(&guard, "# mine\n").unwrap();
    let _sink = TelemetrySink::open_in(&state, Some(&legacy)).expect("the sink opens");
    assert_eq!(std::fs::read_to_string(&guard).unwrap(), "# mine\n");
    let _ = std::fs::remove_dir_all(&state);
    let _ = std::fs::remove_dir_all(&workspace);
}

#[test]
fn record_and_recent_queries() {
    let dir = temp_dir("recent");
    let sink = open(&dir);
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
    let sink = open(&dir);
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
    let sink = open(&dir);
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
    let sink = open(&dir);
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

    let sink = open(&dir);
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
    let sink = open(&dir);
    let event = Event::unknown(serde_json::json!({"type": "hologram", "depth": 2}));
    sink.record(&Envelope::new("s1", 0, event)).unwrap();
    let lines = sink.recent_by_session("s1", 10).unwrap();
    assert_eq!(lines.len(), 1);
    let back: Envelope = serde_json::from_str(&lines[0]).unwrap();
    assert!(back.event.is_unknown());
    assert_eq!(back.event.type_tag(), "hologram");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------
// Adopting the database an older build kept inside the workspace.

/// A session recorded by an older build — one that kept its events inside the
/// workspace — is moved into the state directory whole, and the workspace's copy
/// is gone afterwards. Nothing is lost: every row is still queryable, from the new
/// place.
#[test]
fn an_older_in_workspace_database_is_moved_without_losing_a_row() {
    let state = temp_dir("adopt-state");
    let workspace = temp_dir("adopt-workspace");
    // What the older build left behind, written through the same schema.
    let legacy = workspace.join(".aivora").join("events.sqlite");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let old = open(legacy.parent().unwrap());
    for seq in 0..3u64 {
        old.record(&Envelope::new(
            "old-session",
            seq,
            Event::UserMessage {
                text: format!("message {seq}"),
            },
        ))
        .unwrap();
    }
    old.record(&Envelope::new("old-session", 3, usage_event(1000, 200, 50)))
        .unwrap();
    drop(old);
    assert!(
        std::fs::read_to_string(workspace.join(".aivora").join(".gitignore"))
            .unwrap()
            .lines()
            .any(|line| line.trim() == "*"),
        "the guard the older build wrote is there"
    );

    // When it is opened from the state directory.
    let (sink, adoption) = TelemetrySink::open_in(&state, Some(&legacy)).expect("the sink opens");

    // Then every row came with it, and the workspace's copy is gone.
    assert_eq!(sink.path, TelemetrySink::events_path(&state));
    let aivora_telemetry::Adoption::Moved { events, .. } = &adoption else {
        panic!("the database was moved: {adoption:?}");
    };
    assert_eq!(*events, 4, "four recorded events");
    assert_eq!(
        sink.recent(10).unwrap().len(),
        4,
        "all of them are readable"
    );
    let usage = sink
        .usage_for_session("old-session")
        .unwrap()
        .expect("the usage event came too");
    assert_eq!(usage.input_tokens, 1000);
    assert!(!legacy.exists(), "the workspace's copy is gone");

    // And the notice says so, naming the file that moved.
    let notice = adoption.notice().expect("a move is reported");
    assert!(notice.contains("moved 4 recorded event(s)"), "{notice}");
    assert!(notice.contains(".aivora"), "{notice}");

    // Opening again adopts nothing: there is one database now.
    drop(sink);
    let (sink, adoption) = TelemetrySink::open_in(&state, Some(&legacy)).expect("the sink opens");
    assert_eq!(adoption, aivora_telemetry::Adoption::None);
    assert_eq!(sink.recent(10).unwrap().len(), 4);
    let _ = std::fs::remove_dir_all(&state);
    let _ = std::fs::remove_dir_all(&workspace);
}

/// When both databases exist, the state directory's own is the one used and the
/// workspace's leftover is left exactly as it is: it may hold rows the other one
/// does not, and deleting it is the one loss a move must never cause.
#[test]
fn a_leftover_beside_a_moved_database_is_not_touched() {
    let state = temp_dir("both-state");
    let workspace = temp_dir("both-workspace");
    let legacy = workspace.join(".aivora").join("events.sqlite");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let old = open(legacy.parent().unwrap());
    old.record(&Envelope::new(
        "left-behind",
        0,
        Event::UserMessage { text: "hi".into() },
    ))
    .unwrap();
    drop(old);

    let moved = open(&state);
    moved
        .record(&Envelope::new(
            "current",
            0,
            Event::UserMessage { text: "now".into() },
        ))
        .unwrap();
    drop(moved);

    let (sink, adoption) = TelemetrySink::open_in(&state, Some(&legacy)).expect("the sink opens");
    assert_eq!(sink.path, TelemetrySink::events_path(&state));
    assert_eq!(adoption, aivora_telemetry::Adoption::None);
    assert_eq!(sink.recent(10).unwrap().len(), 1, "the current one is used");
    assert!(legacy.is_file(), "the leftover was not deleted");
    let _ = std::fs::remove_dir_all(&state);
    let _ = std::fs::remove_dir_all(&workspace);
}

/// A workspace with nothing to adopt opens in the state directory and reports no
/// move, so a first run is not announced as a migration.
#[test]
fn a_fresh_workspace_has_nothing_to_adopt() {
    let state = temp_dir("fresh-state");
    let workspace = temp_dir("fresh-workspace");
    let absent = workspace.join(".aivora").join("events.sqlite");
    let (sink, adoption) = TelemetrySink::open_in(&state, Some(&absent)).expect("the sink opens");
    assert_eq!(sink.path, TelemetrySink::events_path(&state));
    assert_eq!(adoption, aivora_telemetry::Adoption::None);
    assert_eq!(adoption.notice(), None);
    let _ = std::fs::remove_dir_all(&state);
    let _ = std::fs::remove_dir_all(&workspace);
}
