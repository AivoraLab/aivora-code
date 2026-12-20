//! The sessions-page state the TUI needs from the store: archive and read
//! stamps, the recorded git branch, provider token totals and the parent
//! link. Two things matter beyond the round-trips: a database written by a
//! build that predates these columns still opens and lists its sessions, and
//! "never recorded" stays `None` instead of decaying into a zero the page
//! would render as a real measurement.
//!
//! Time travel is not needed here; the only ordering the tests rely on is
//! that a stamp is a plausible unix second, not an exact one.

use aivora_runtime::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-runtime-sessions-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn temp_store(tag: &str) -> (SessionStore, PathBuf) {
    let dir = temp_dir(tag);
    let store = SessionStore::open(&dir.join("sessions.db")).unwrap();
    (store, dir)
}

/// A unix second earlier than "now" by less than a minute, which is the
/// window a stamp written by the call under test has to fall into.
fn recent(secs: i64) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    (now - secs).abs() <= 5
}

fn column_names(db: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut stmt = conn.prepare("PRAGMA table_info(sessions)").unwrap();
    let rows = stmt.query_map([], |row| row.get::<_, String>(1)).unwrap();
    rows.map(|r| r.unwrap()).collect()
}

/// The `sessions` table exactly as the first build of this store created it,
/// taken from this file's own history: no title, no model, no lease, and none
/// of the sessions-page columns. Opening such a file is the real upgrade path
/// a user hits when they run a new binary on a store from an old one.
const PRE_CHANGE_SCHEMA: &str = "CREATE TABLE sessions (
        id TEXT PRIMARY KEY, cwd TEXT NOT NULL, created_at INTEGER NOT NULL);
     CREATE TABLE events (
        session TEXT NOT NULL, seq INTEGER NOT NULL, json TEXT NOT NULL,
        PRIMARY KEY (session, seq));
     CREATE TABLE messages (
        session TEXT NOT NULL, idx INTEGER NOT NULL, json TEXT NOT NULL,
        PRIMARY KEY (session, idx));";

/// Pins the additive migration: an old file gains the columns on open,
/// keeps its session, and reports every new field as absent rather than
/// inventing an archive stamp, a branch, a token count or a parent.
#[test]
fn a_database_written_before_the_sessions_page_columns_existed_still_opens_and_lists() {
    let dir = temp_dir("migrate");
    let db = dir.join("sessions.db");
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(PRE_CHANGE_SCHEMA).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, cwd, created_at) VALUES (?1, ?2, ?3)",
            rusqlite::params!["old1", "/proj/old", 1_700_000_000i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (session, idx, json) VALUES (?1, 0, ?2)",
            rusqlite::params![
                "old1",
                serde_json::json!({"role": "user", "content": "an old prompt"}).to_string()
            ],
        )
        .unwrap();
        let names = column_names(&db);
        assert!(
            !names.iter().any(|n| n == "archived_at"),
            "the fixture must predate the new columns: {names:?}"
        );
    }

    let store = SessionStore::open(&db).unwrap();
    let names = column_names(&db);
    for column in [
        "archived_at",
        "read_at",
        "branch",
        "tokens_in",
        "tokens_out",
        "parent_id",
    ] {
        assert!(
            names.iter().any(|n| n == column),
            "migration must add {column}: {names:?}"
        );
    }

    let listed = store.list_sessions(None, 0).unwrap();
    assert_eq!(listed.len(), 1);
    let info = &listed[0];
    assert_eq!(info.id, "old1");
    assert_eq!(info.cwd, "/proj/old");
    assert_eq!(info.created_at, 1_700_000_000);
    assert_eq!(info.title.as_deref(), Some("an old prompt"));
    assert_eq!(info.archived_at, None);
    assert_eq!(info.read_at, None);
    assert_eq!(info.branch, None);
    assert_eq!(info.tokens_in, None, "never recorded is not zero");
    assert_eq!(info.tokens_out, None);
    assert_eq!(info.parent_id, None);

    // The old row is still writable through the new setters, and the
    // backfill of the older columns (updated_at, message_count) ran too.
    assert_eq!(info.updated_at, info.created_at);
    assert_eq!(info.message_count, 1);
    let archived = store.set_archived("old1", true).unwrap();
    assert!(archived.archived_at.is_some());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pins the open-time title backfill against a multi-line prompt: an old
/// database whose row was stored without a title gets the first non-empty line
/// of that prompt as its title, so a question typed over several lines reads
/// as one short label instead of the whole paragraph joined into one line. A
/// leading blank line is skipped rather than leaving the row untitled.
#[test]
fn backfilling_a_title_from_an_old_store_uses_the_first_non_empty_line_only() {
    let dir = temp_dir("backfill-first-line");
    let db = dir.join("sessions.db");
    let prompt = "\n   \nrename the store crate\nkeep the public api\nand add a test\n";
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(PRE_CHANGE_SCHEMA).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, cwd, created_at) VALUES (?1, ?2, ?3)",
            rusqlite::params!["old2", "/proj/old", 1_700_000_000i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (session, idx, json) VALUES (?1, 0, ?2)",
            rusqlite::params![
                "old2",
                serde_json::json!({"role": "user", "content": prompt}).to_string()
            ],
        )
        .unwrap();
    }

    let store = SessionStore::open(&db).unwrap();
    let info = store.session_info("old2").unwrap().unwrap();
    assert_eq!(info.title.as_deref(), Some("rename the store crate"));
    let title = info.title.as_deref().unwrap();
    for rest in ["keep the public api", "and add a test"] {
        assert!(
            !title.contains(rest),
            "the backfilled title must not join later lines: {title:?}"
        );
    }
    assert_eq!(
        store.load_messages("old2").unwrap(),
        vec![serde_json::json!({"role": "user", "content": prompt}).to_string()],
        "the stored prompt is untouched by the title backfill"
    );

    // The backfill is a one-time fix, not a rewrite: a second open leaves the
    // title as it is, and an explicit rename still wins over the derived one.
    drop(store);
    let store = SessionStore::open(&db).unwrap();
    assert_eq!(
        store
            .session_info("old2")
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("rename the store crate")
    );
    let renamed = store.rename_session("old2", "Renamed by hand").unwrap();
    assert_eq!(renamed.title.as_deref(), Some("Renamed by hand"));
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pins the archive and read flags as timestamps that persist across a
/// reopen, and as `None` again once cleared, which is what the page's
/// default filter and `●` marker read.
#[test]
fn archive_and_read_stamps_round_trip_and_survive_reopening() {
    let (store, dir) = temp_store("archive");
    store.create_session("s1", "/proj").unwrap();
    store.create_session("s2", "/proj").unwrap();

    let info = store.session_info("s1").unwrap().unwrap();
    assert_eq!(info.archived_at, None, "a new session is live");
    assert_eq!(info.read_at, None, "a new session starts unread");

    let archived = store.set_archived("s1", true).unwrap();
    assert_eq!(archived.id, "s1");
    assert!(
        recent(archived.archived_at.unwrap()),
        "archive stamp is now-ish: {:?}",
        archived.archived_at
    );
    let read = store.set_read("s1", true).unwrap();
    assert!(recent(read.read_at.unwrap()));

    drop(store);
    let store = SessionStore::open(&dir.join("sessions.db")).unwrap();
    let info = store.session_info("s1").unwrap().unwrap();
    assert_eq!(info.archived_at, archived.archived_at, "archive persists");
    assert_eq!(info.read_at, read.read_at, "read persists");
    assert_eq!(
        store.session_info("s2").unwrap().unwrap().archived_at,
        None,
        "one session's archive does not touch its neighbour"
    );

    // Clearing both is what the `a` and `u` toggles do on a second press.
    let live = store.set_archived("s1", false).unwrap();
    assert_eq!(live.archived_at, None);
    let unread = store.set_read("s1", false).unwrap();
    assert_eq!(unread.read_at, None);
    drop(store);
    let store = SessionStore::open(&dir.join("sessions.db")).unwrap();
    let info = store.session_info("s1").unwrap().unwrap();
    assert_eq!(info.archived_at, None);
    assert_eq!(info.read_at, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pins the token columns as summed provider reports: absent until the
/// first report, added to across turns, never reset by archiving, and
/// able to hold a reported zero as zero. The page needs both signals.
#[test]
fn token_totals_add_up_and_stay_absent_until_a_provider_reports_one() {
    let (store, dir) = temp_store("tokens");
    store.create_session("s1", "/proj").unwrap();
    store.create_session("s2", "/proj").unwrap();

    let info = store.session_info("s1").unwrap().unwrap();
    assert_eq!(info.tokens_in, None);
    assert_eq!(info.tokens_out, None);

    store.add_tokens("s1", 120, 30).unwrap();
    let info = store.session_info("s1").unwrap().unwrap();
    assert_eq!(info.tokens_in, Some(120));
    assert_eq!(info.tokens_out, Some(30));

    // A second turn adds to the running total instead of replacing it.
    store.add_tokens("s1", 80, 20).unwrap();
    let info = store.session_info("s1").unwrap().unwrap();
    assert_eq!(info.tokens_in, Some(200));
    assert_eq!(info.tokens_out, Some(50));

    // A provider that really reports zero tokens is recorded as zero, and
    // stays distinguishable from the session nothing was recorded for.
    store.add_tokens("s2", 0, 0).unwrap();
    assert_eq!(
        store.session_info("s2").unwrap().unwrap().tokens_in,
        Some(0)
    );
    assert_eq!(
        store.session_info("s1").unwrap().unwrap().tokens_in,
        Some(200),
        "adding to one session leaves the other alone"
    );

    // Archiving is metadata only: totals survive it and a reopen.
    store.set_archived("s1", true).unwrap();
    drop(store);
    let store = SessionStore::open(&dir.join("sessions.db")).unwrap();
    let info = store.session_info("s1").unwrap().unwrap();
    assert_eq!(info.tokens_in, Some(200));
    assert_eq!(info.tokens_out, Some(50));
    assert!(info.archived_at.is_some(), "the stamp is still set");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pins `Branch`: a recorded name survives a reopen, and clearing it with
/// `None` or a blank string leaves nothing for the page to print.
#[test]
fn branch_round_trips_and_a_blank_one_is_stored_as_absent() {
    let (store, dir) = temp_store("branch");
    store.create_session("s1", "/proj").unwrap();
    assert_eq!(store.session_info("s1").unwrap().unwrap().branch, None);

    store.set_branch("s1", Some("  aivora-tui ")).unwrap();
    let info = store.session_info("s1").unwrap().unwrap();
    assert_eq!(info.branch.as_deref(), Some("aivora-tui"), "trimmed");

    drop(store);
    let store = SessionStore::open(&dir.join("sessions.db")).unwrap();
    assert_eq!(
        store.session_info("s1").unwrap().unwrap().branch.as_deref(),
        Some("aivora-tui"),
        "a reopen keeps the recorded branch"
    );

    store.set_branch("s1", Some("   ")).unwrap();
    assert_eq!(
        store.session_info("s1").unwrap().unwrap().branch,
        None,
        "a blank branch is absence, not an empty line"
    );
    store.set_branch("s1", Some("main")).unwrap();
    store.set_branch("s1", None).unwrap();
    assert_eq!(store.session_info("s1").unwrap().unwrap().branch, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pins `set_parent` as a validated edge: the parent is stored by its full
/// id, survives a reopen, clears with `None`, and refuses a parent that
/// does not exist, that is the session itself, or that would close a loop
/// the page's child tree could not draw.
#[test]
fn parent_link_round_trips_and_refuses_an_unknown_or_circular_parent() {
    let (store, dir) = temp_store("parent");
    store.create_session("parent1", "/proj").unwrap();
    store.create_session("child1", "/proj").unwrap();
    store.create_session("child2", "/proj").unwrap();

    store.set_parent("child1", Some("parent1")).unwrap();
    assert_eq!(
        store
            .session_info("child1")
            .unwrap()
            .unwrap()
            .parent_id
            .as_deref(),
        Some("parent1")
    );
    assert_eq!(
        store.session_info("parent1").unwrap().unwrap().parent_id,
        None,
        "the parent itself gains no link"
    );

    drop(store);
    let store = SessionStore::open(&dir.join("sessions.db")).unwrap();
    assert_eq!(
        store
            .session_info("child1")
            .unwrap()
            .unwrap()
            .parent_id
            .as_deref(),
        Some("parent1"),
        "the link survives a reopen"
    );

    // A grandchild is fine; the reverse edge is not, because it would make
    // the page's tree walk meet itself.
    store.set_parent("child2", Some("child1")).unwrap();
    let err = store.set_parent("parent1", Some("child2")).unwrap_err();
    assert!(err.to_string().contains("ancestor"), "{err}");
    assert!(store.set_parent("parent1", Some("parent1")).is_err());
    assert_eq!(
        store.session_info("parent1").unwrap().unwrap().parent_id,
        None,
        "a refused edge leaves the stored row untouched"
    );

    // Unknown ids are refused on both ends, so no dangling link is stored.
    assert!(store.set_parent("child1", Some("nope")).is_err());
    assert!(store.set_parent("nope", Some("parent1")).is_err());
    assert_eq!(
        store
            .session_info("child1")
            .unwrap()
            .unwrap()
            .parent_id
            .as_deref(),
        Some("parent1")
    );

    store.set_parent("child1", None).unwrap();
    assert_eq!(
        store.session_info("child1").unwrap().unwrap().parent_id,
        None
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pins the failure mode shared by the new setters: an unknown id is an
/// error in the style of `rename_session`, not a silent no-op, because a
/// silent no-op would leave the page showing state it did not store.
#[test]
fn every_setter_refuses_an_unknown_session() {
    let (store, dir) = temp_store("unknown");
    store.create_session("s1", "/proj").unwrap();
    assert!(store.set_archived("missing", true).is_err());
    assert!(store.set_read("missing", true).is_err());
    assert!(store.set_branch("missing", Some("main")).is_err());
    assert!(store.add_tokens("missing", 1, 1).is_err());
    assert!(store.set_parent("missing", None).is_err());

    // A unique prefix is accepted, matching the other id-taking methods.
    store.set_branch("s", Some("main")).unwrap();
    assert_eq!(
        store.session_info("s1").unwrap().unwrap().branch.as_deref(),
        Some("main")
    );
    let _ = std::fs::remove_dir_all(&dir);
}
