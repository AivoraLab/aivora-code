//! Independent behavior tests for durable sessions: titles, listing,
//! prefix resolution, leases, crash marker, export/import, markdown.
//! Time travel (aging a lease heartbeat) is done by editing the SQLite
//! file directly, the way a second process / the passage of time would.

use aivora_runtime::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn temp_store(tag: &str) -> (SessionStore, PathBuf) {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-runtime-test-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let store = SessionStore::open(&dir.join("sessions.db")).unwrap();
    (store, dir)
}
fn msg(role: &str, content: &str) -> String {
    serde_json::json!({"role": role, "content": content}).to_string()
}
fn age_lease(dir: &Path, session: &str, secs_ago: i64) {
    let conn = rusqlite::Connection::open(dir.join("sessions.db")).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    conn.execute(
        "UPDATE sessions SET lease_heartbeat = ?1 WHERE id = ?2",
        rusqlite::params![now - secs_ago, session],
    )
    .unwrap();
}

#[test]
fn create_title_from_first_user_prompt() {
    let (store, dir) = temp_store("title");
    store
        .create_session_with("s1", "/proj", Some("model-a"), None)
        .unwrap();
    let info = store.session_info("s1").unwrap().unwrap();
    assert_eq!(info.title, None);
    assert_eq!(info.display_title(), "s1", "falls back to id");
    assert_eq!(info.model.as_deref(), Some("model-a"));
    assert_eq!(info.message_count, 0);
    assert_eq!(info.last_turn_state, TurnState::Completed);

    store
        .replace_messages(
            "s1",
            &[
                msg("system", "sys"),
                msg("user", "fix the   login\nbug please"),
            ],
        )
        .unwrap();
    let info = store.session_info("s1").unwrap().unwrap();
    // The first line names the session, so the second line is not joined on.
    assert_eq!(info.title.as_deref(), Some("fix the login"));
    assert_eq!(info.message_count, 2);
    assert_eq!(store.load_messages("s1").unwrap().len(), 2);

    // Long prompts truncate to TITLE_MAX_CHARS with an ellipsis.
    store.create_session("s2", "/proj").unwrap();
    store
        .replace_messages("s2", &[msg("user", &"x".repeat(200))])
        .unwrap();
    let title = store.session_info("s2").unwrap().unwrap().title.unwrap();
    assert_eq!(title.chars().count(), TITLE_MAX_CHARS);
    assert!(title.ends_with('…'));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pins a title taken from the first line alone: a prompt typed over three
/// lines names the session with its first line, so the sessions list shows a
/// short readable label instead of the whole paragraph run together. The
/// stored message keeps all three lines, so nothing the user wrote is lost.
#[test]
fn a_three_line_first_prompt_names_the_session_with_its_first_line_only() {
    let (store, dir) = temp_store("title-first-line");
    store.create_session("s1", "/proj").unwrap();
    let prompt = "add a retry to the upload\nkeep the old timeout\nand write a test";
    store
        .replace_messages("s1", &[msg("user", prompt)])
        .unwrap();
    let info = store.session_info("s1").unwrap().unwrap();
    assert_eq!(info.title.as_deref(), Some("add a retry to the upload"));
    let title = info.title.as_deref().unwrap();
    for rest in ["keep the old timeout", "and write a test", "upload keep"] {
        assert!(
            !title.contains(rest),
            "the rest of the message must stay out of the title: {title:?}"
        );
    }
    assert_eq!(
        store.load_messages("s1").unwrap(),
        vec![msg("user", prompt)],
        "only the title is one line; the stored prompt is untouched"
    );

    // A prompt with no text at all leaves the row untitled, so the page can
    // keep printing `Untitled session` instead of a title this crate made up.
    store.create_session("s2", "/proj").unwrap();
    store
        .replace_messages("s2", &[msg("user", "   \n\t\n "), msg("user", "  ")])
        .unwrap();
    assert_eq!(store.session_info("s2").unwrap().unwrap().title, None);

    // Clipping happens to the chosen line, so a long first line is still cut
    // to TITLE_MAX_CHARS and never reaches into the lines below it.
    store.create_session("s3", "/proj").unwrap();
    let long_prompt = format!("{}\nthe second line", "y".repeat(200));
    store
        .replace_messages("s3", &[msg("user", &long_prompt)])
        .unwrap();
    let title = store.session_info("s3").unwrap().unwrap().title.unwrap();
    assert_eq!(title.chars().count(), TITLE_MAX_CHARS);
    assert!(title.ends_with('…'));
    assert!(!title.contains("second"), "{title:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explicit_rename_survives_later_history_saves() {
    let (store, dir) = temp_store("rename");
    store
        .create_session_with("abc1", "/proj", None, Some("Named session"))
        .unwrap();
    assert_eq!(
        store
            .session_info("abc1")
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Named session")
    );
    store
        .replace_messages("abc1", &[msg("user", "a different prompt")])
        .unwrap();
    assert_eq!(
        store
            .session_info("abc1")
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Named session"),
        "derived title must not clobber an explicit one"
    );
    // Rename by unique prefix; empty name rejected.
    let renamed = store.rename_session("abc", "Renamed").unwrap();
    assert_eq!(renamed.title.as_deref(), Some("Renamed"));
    assert!(store.rename_session("abc1", "   ").is_err());
    assert!(store.rename_session("nope", "x").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn list_filter_limit_and_latest() {
    let (store, dir) = temp_store("list");
    for (id, cwd) in [("s1", "/a"), ("s2", "/a"), ("s3", "/b")] {
        store.create_session(id, cwd).unwrap();
    }
    assert_eq!(store.list_sessions(None, 0).unwrap().len(), 3);
    assert_eq!(store.list_sessions(Some("/a"), 0).unwrap().len(), 2);
    assert_eq!(store.list_sessions(Some("/a"), 1).unwrap().len(), 1);
    assert!(store.list_sessions(Some("/nowhere"), 0).unwrap().is_empty());
    let latest = store.latest_session_in("/a").unwrap().unwrap();
    assert!(["s1", "s2"].contains(&latest.id.as_str()));
    assert!(store.latest_session_in("/nowhere").unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prefix_resolution_unique_ambiguous_unknown_exact_wins() {
    let (store, dir) = temp_store("prefix");
    store.create_session("abc", "/p").unwrap();
    store.create_session("abcd", "/p").unwrap();
    store.create_session("xyz", "/p").unwrap();
    assert_eq!(store.resolve_prefix("xy").unwrap().id, "xyz");
    // Exact match wins even though it also prefixes another id.
    assert_eq!(store.resolve_prefix("abc").unwrap().id, "abc");
    let err = store.resolve_prefix("ab").unwrap_err().to_string();
    assert!(err.contains("ambiguous"), "{err}");
    assert!(store.resolve_prefix("qqq").is_err());
    assert!(store.resolve_prefix("  ").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn events_append_seq_and_turn_state_tracking() {
    let (store, dir) = temp_store("events");
    store.create_session("s1", "/p").unwrap();
    assert_eq!(store.next_seq("s1").unwrap(), 0);
    store
        .append_event("s1", 0, r#"{"v":1,"session":"s1","seq":0,"event":{"type":"user_message","text":"hello there"}}"#)
        .unwrap();
    assert_eq!(
        store.session_info("s1").unwrap().unwrap().title.as_deref(),
        Some("hello there")
    );
    store
        .append_event("s1", 1, r#"{"event":{"type":"turn_started","turn":1}}"#)
        .unwrap();
    // Running with no fresh lease reads as interrupted (driver gone).
    assert_eq!(
        store.session_info("s1").unwrap().unwrap().last_turn_state,
        TurnState::Interrupted
    );
    store
        .append_event(
            "s1",
            2,
            r#"{"event":{"type":"turn_ended","turn":1,"stop":"end_turn"}}"#,
        )
        .unwrap();
    assert_eq!(
        store.session_info("s1").unwrap().unwrap().last_turn_state,
        TurnState::Completed
    );
    store
        .append_event(
            "s1",
            3,
            r#"{"event":{"type":"turn_ended","turn":2,"stop":"cancelled"}}"#,
        )
        .unwrap();
    assert_eq!(
        store.session_info("s1").unwrap().unwrap().last_turn_state,
        TurnState::Interrupted
    );
    assert_eq!(store.next_seq("s1").unwrap(), 4);
    let events = store.load_events("s1").unwrap();
    assert_eq!(events.len(), 4);
    assert_eq!(events[0].0, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lease_acquire_held_heartbeat_release() {
    let (store, dir) = temp_store("lease");
    store.create_session("s1", "/p").unwrap();
    // The holder is a process that really is running — this one. A made-up number
    // would be a lease whose holder is gone, which is reclaimed at once now (see
    // `a_dead_holder_loses_its_lease_at_once`) and is a different case from this.
    let holder = std::process::id();
    assert!(matches!(
        store.acquire_lease("s1", holder).unwrap(),
        LeaseOutcome::Acquired
    ));
    // Same pid re-acquiring is a refresh, not a conflict.
    assert!(matches!(
        store.acquire_lease("s1", holder).unwrap(),
        LeaseOutcome::Acquired
    ));
    match store.acquire_lease("s1", 222).unwrap() {
        LeaseOutcome::HeldBy(info) => assert_eq!(info.pid, holder as i64),
        other => panic!("expected HeldBy, got {other:?}"),
    }
    assert!(store.heartbeat_lease("s1", holder).unwrap());
    assert!(!store.heartbeat_lease("s1", 222).unwrap());
    assert!(
        !store.release_lease("s1", 222).unwrap(),
        "only the holder releases"
    );
    assert!(store.release_lease("s1", holder).unwrap());
    assert!(store.lease_info("s1").unwrap().is_none());
    assert!(matches!(
        store.acquire_lease("s1", 222).unwrap(),
        LeaseOutcome::Acquired
    ));
    assert!(store.acquire_lease("missing", 1).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The pid of a process that has certainly exited: this test binary, run with a
/// filter that matches no test, and waited for before its id is used. Waiting is
/// what makes it a process that has ended rather than one that is about to.
fn exited_pid() -> u32 {
    let exe = std::env::current_exe().expect("this test binary");
    let mut child = std::process::Command::new(exe)
        .args(["--exact", "no_test_is_named_like_this", "--quiet"])
        .spawn()
        .expect("a process that runs and exits");
    let pid = child.id();
    let status = child.wait().expect("it exits");
    assert!(
        status.success(),
        "the child ran no test and left: {status:?}"
    );
    pid
}

/// The bug: a lease whose holder died without releasing it kept the session locked
/// for the whole staleness window, so a resume waited a minute on a process that no
/// longer existed. A pid the operating system says has ended is reclaimed at once.
#[test]
fn a_dead_holder_loses_its_lease_at_once() {
    let (store, dir) = temp_store("dead-holder");
    store.create_session("s1", "/p").unwrap();
    assert!(matches!(
        store.acquire_lease("s1", exited_pid()).unwrap(),
        LeaseOutcome::Acquired
    ));
    let held = store
        .lease_info("s1")
        .unwrap()
        .expect("the lease is recorded");
    assert!(
        !held.is_stale(),
        "the heartbeat is fresh, so this is not the stale path being tested"
    );

    let mine = std::process::id();
    assert!(matches!(
        store.acquire_lease("s1", mine).unwrap(),
        LeaseOutcome::Acquired
    ));
    assert_eq!(
        store.lease_info("s1").unwrap().unwrap().pid,
        mine as i64,
        "the lease moved to the process that is running"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The other half, and the reason the check has to be definite: a holder that is
/// still running keeps its lease and the caller is refused as before. Both pids are
/// real processes, so the answer does not depend on what else is running here.
#[test]
fn a_live_holder_keeps_its_lease() {
    let (store, dir) = temp_store("live-holder");
    store.create_session("s1", "/p").unwrap();
    let mine = std::process::id();
    assert!(matches!(
        store.acquire_lease("s1", mine).unwrap(),
        LeaseOutcome::Acquired
    ));
    match store.acquire_lease("s1", exited_pid()).unwrap() {
        LeaseOutcome::HeldBy(holder) => assert_eq!(holder.pid, mine as i64),
        other => panic!("a live holder must keep its lease: {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stale_lease_is_reclaimable() {
    let (store, dir) = temp_store("stale");
    store.create_session("s1", "/p").unwrap();
    assert!(matches!(
        store.acquire_lease("s1", 111).unwrap(),
        LeaseOutcome::Acquired
    ));
    age_lease(&dir, "s1", LEASE_STALE_SECS + 30);
    assert!(store.lease_info("s1").unwrap().unwrap().is_stale());
    assert!(matches!(
        store.acquire_lease("s1", 222).unwrap(),
        LeaseOutcome::Acquired
    ));
    assert_eq!(store.lease_info("s1").unwrap().unwrap().pid, 222);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn interrupted_marker_on_reopen() {
    let (store, dir) = temp_store("crash");
    store.create_session("s1", "/p").unwrap();
    store.begin_turn("s1").unwrap();
    drop(store);
    // Process died mid-turn, no lease: reopen reports interrupted.
    let store = SessionStore::open(&dir.join("sessions.db")).unwrap();
    let resumed = store.resume_session("s1").unwrap();
    assert_eq!(resumed.info.last_turn_state, TurnState::Interrupted);

    // With a fresh lease the turn is genuinely still running.
    store.create_session("s2", "/p").unwrap();
    store.acquire_lease("s2", 4242).unwrap();
    store.begin_turn("s2").unwrap();
    drop(store);
    let store = SessionStore::open(&dir.join("sessions.db")).unwrap();
    assert_eq!(
        store.session_info("s2").unwrap().unwrap().last_turn_state,
        TurnState::Running
    );
    // Once that lease goes stale, reopen flips it to interrupted.
    age_lease(&dir, "s2", LEASE_STALE_SECS + 30);
    drop(store);
    let store = SessionStore::open(&dir.join("sessions.db")).unwrap();
    assert_eq!(
        store.resume_session("s2").unwrap().info.last_turn_state,
        TurnState::Interrupted
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_import_roundtrip_grants_never_travel() {
    let (store, dir) = temp_store("export");
    store
        .create_session_with("s9", "/proj", Some("model-a"), Some("Named"))
        .unwrap();
    store
        .set_permission_grants("s9", Some(r#"{"bash":true}"#))
        .unwrap();
    let messages = vec![msg("user", "hello"), msg("assistant", "hi there")];
    store.replace_messages("s9", &messages).unwrap();
    store
        .append_event(
            "s9",
            0,
            r#"{"event":{"type":"user_message","text":"hello"}}"#,
        )
        .unwrap();

    let path = dir.join("s9.aivora.jsonl");
    store.export_session_jsonl("s9", &path, false).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        !text.contains("bash\":true"),
        "grants must not be exported: {text}"
    );
    assert!(
        store.export_session_jsonl("s9", &path, false).is_err(),
        "no silent overwrite"
    );
    store.export_session_jsonl("s9", &path, true).unwrap();

    let imported = store.import_session_jsonl(&path, "/elsewhere").unwrap();
    assert_ne!(imported.id, "s9");
    assert_eq!(imported.cwd, "/elsewhere", "import adopts the given cwd");
    assert_eq!(imported.title.as_deref(), Some("Named"));
    assert_eq!(imported.model.as_deref(), Some("model-a"));
    assert_eq!(imported.permission_grants, None, "grants never import");
    assert_eq!(imported.last_turn_state, TurnState::Completed);
    assert_eq!(store.load_messages(&imported.id).unwrap(), messages);
    assert_eq!(store.load_events(&imported.id).unwrap().len(), 1);

    // Caller-chosen id, and collisions are errors.
    let again = store
        .import_session_jsonl_with_id(&path, "/x", "copy1")
        .unwrap();
    assert_eq!(again.id, "copy1");
    assert!(store
        .import_session_jsonl_with_id(&path, "/x", "copy1")
        .is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_rejects_bad_files_and_preserves_raw_payloads() {
    let (store, dir) = temp_store("import-bad");
    let bad = dir.join("bad.jsonl");
    std::fs::write(&bad, "{\"kind\":\"something-else\"}\n").unwrap();
    assert!(store.import_session_jsonl(&bad, "/x").is_err());
    std::fs::write(
        &bad,
        "{\"kind\":\"aivora-session\",\"version\":99,\"session\":{}}\n",
    )
    .unwrap();
    assert!(
        store.import_session_jsonl(&bad, "/x").is_err(),
        "future version"
    );
    std::fs::write(&bad, "").unwrap();
    assert!(
        store.import_session_jsonl(&bad, "/x").is_err(),
        "empty file"
    );

    // A stored message that is not JSON survives export/import verbatim.
    store.create_session("raw1", "/p").unwrap();
    store
        .replace_messages("raw1", &["not json at all".to_string()])
        .unwrap();
    let path = dir.join("raw.aivora.jsonl");
    store.export_session_jsonl("raw1", &path, false).unwrap();
    let imported = store.import_session_jsonl(&path, "/x").unwrap();
    assert_eq!(
        store.load_messages(&imported.id).unwrap(),
        vec!["not json at all"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn markdown_export_clips_tool_results() {
    let (store, dir) = temp_store("markdown");
    store
        .create_session_with("s1", "/proj", Some("model-a"), Some("My session"))
        .unwrap();
    let tool_output = (1..=35)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    store
        .replace_messages(
            "s1",
            &[
                msg("user", "run it"),
                serde_json::json!({"role": "tool", "content": tool_output}).to_string(),
                msg("assistant", "done"),
            ],
        )
        .unwrap();
    let path = dir.join("s1.md");
    store.export_session_markdown("s1", &path, false).unwrap();
    let md = std::fs::read_to_string(&path).unwrap();
    assert!(md.contains("# My session"), "{md}");
    assert!(md.contains("## User") && md.contains("## Tool result") && md.contains("## Assistant"));
    assert!(md.contains("line 20"), "first 20 tool lines kept");
    assert!(!md.contains("line 35"), "tool result clipped");
    assert!(md.contains("15 more lines"), "clip announced: {md}");
    assert!(store.export_session_markdown("s1", &path, false).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn model_and_grants_roundtrip_and_resume() {
    let (store, dir) = temp_store("resume");
    store.create_session("s1", "/p").unwrap();
    store.set_model("s1", Some("model-b")).unwrap();
    store
        .set_permission_grants("s1", Some(r#"{"file_edits":true}"#))
        .unwrap();
    store.replace_messages("s1", &[msg("user", "hi")]).unwrap();
    let resumed = store.resume_session("s").unwrap();
    assert_eq!(resumed.info.model.as_deref(), Some("model-b"));
    assert_eq!(
        resumed.info.permission_grants.as_deref(),
        Some(r#"{"file_edits":true}"#)
    );
    assert_eq!(resumed.messages.len(), 1);
    store.set_permission_grants("s1", None).unwrap();
    assert_eq!(
        store.session_info("s1").unwrap().unwrap().permission_grants,
        None
    );
    assert_eq!(TurnState::Running.as_str(), "running");
    assert_eq!(TurnState::Interrupted.as_str(), "interrupted");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Opening one fresh store from several threads at once: every opener runs the
/// same migration, and the local build did this for real — the lease heartbeat
/// thread opens its own handle moments after the surface opens the first one.
/// A deferred migration let two of them read the same empty `PRAGMA table_info`
/// and then both add the same column, which SQLite refuses as `duplicate column
/// name` on whichever lost; one immediate transaction makes the second waiter
/// find the columns already there.
#[test]
fn a_store_opened_from_many_threads_at_once_migrates_once() {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-runtime-test-race-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sessions.db");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let path = path.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            SessionStore::open(&path)
        }));
    }
    let mut stores = Vec::new();
    for handle in handles {
        let store = handle
            .join()
            .expect("a thread that only opens a store does not panic")
            .expect("every opener migrates or waits for the one that did");
        stores.push(store);
    }
    // The store is usable from the handle that waited, not only the winner.
    stores[0].create_session("s1", "/p").unwrap();
    assert_eq!(stores[0].session_info("s1").unwrap().unwrap().cwd, "/p");
    assert_eq!(stores[7].session_info("s1").unwrap().unwrap().cwd, "/p");
    let _ = std::fs::remove_dir_all(&dir);
}
