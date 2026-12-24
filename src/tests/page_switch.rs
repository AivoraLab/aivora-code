use super::*;

/// The page's own three write the store and get the list back: archiving
/// takes the row out of the default list, renaming changes the name the row is
/// drawn under, and marking it read takes the `●` off — each answered with
/// fresh rows instead of a notice.
#[tokio::test]
async fn the_page_archive_rename_and_read_reach_the_store_and_come_back_as_rows() {
    let dir = TempDir::new("page-writes");
    let store = Arc::new(Mutex::new(
        SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
    ));
    let cwd = dir.0.to_string_lossy().to_string();
    let store_handle = store.lock().unwrap();
    store_handle
        .create_session_with("one", &cwd, None, Some("quét dự án"))
        .expect("a named session");
    store_handle
        .create_session_with("two", &cwd, None, Some("viết báo cáo"))
        .expect("another named session");
    drop(store_handle);

    let setup = page_setup(&dir.0);
    let (event_tx, event_rx) = mpsc::channel();
    let stats = Arc::new(Mutex::new(TurnStats::default()));
    // The surface is driving a third session, so neither row below is the
    // current one and the page's own refusals are not in the way.
    let serve = |request: aivora_tui::UiRequest| {
        let switched = serve_page(request, &setup, &store, &event_tx, "current", false, &stats);
        assert!(switched.is_none(), "a store write switches nothing");
        rows_sent(&event_rx)
    };

    let rows = serve(aivora_tui::UiRequest::Archive {
        id: "one".into(),
        archived: true,
    });
    let one = rows
        .iter()
        .find(|row| row.id == "one")
        .expect("still listed");
    assert!(one.archived, "the row comes back filed away");

    let rows = serve(aivora_tui::UiRequest::Rename {
        id: "two".into(),
        name: "tên riêng".into(),
    });
    let two = rows.iter().find(|row| row.id == "two").expect("listed");
    assert_eq!(two.name(), "tên riêng", "the store's name wins from now on");

    // `read: false` is the one the surface asks for itself when a turn ends
    // while the page is open, and it must land like any other.
    let rows = serve(aivora_tui::UiRequest::Read {
        id: "two".into(),
        read: false,
    });
    let two = rows.iter().find(|row| row.id == "two").expect("listed");
    assert!(two.unread, "the reader was elsewhere when the turn ended");

    let rows = serve(aivora_tui::UiRequest::Read {
        id: "two".into(),
        read: true,
    });
    let two = rows.iter().find(|row| row.id == "two").expect("listed");
    assert!(!two.unread, "and it is read again once they are back");

    assert!(
        store
            .lock()
            .unwrap()
            .session_info("one")
            .expect("the store answers")
            .expect("a stored session")
            .archived_at
            .is_some(),
        "the archive is in the store, not only on the page"
    );
}

/// A store that refuses a page write is answered with a notice naming what
/// failed, and no rows: a name the page typed itself is never kept in place of
/// a write that did not happen.
#[tokio::test]
async fn a_refused_page_write_says_what_failed_and_sends_no_rows() {
    let dir = TempDir::new("page-refusal");
    let store = Arc::new(Mutex::new(
        SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
    ));
    let cwd = dir.0.to_string_lossy().to_string();
    store
        .lock()
        .unwrap()
        .create_session("one", &cwd)
        .expect("a session");
    let setup = page_setup(&dir.0);
    let (event_tx, event_rx) = mpsc::channel();
    let stats = Arc::new(Mutex::new(TurnStats::default()));

    // The store will not keep a blank name, and the page is told so.
    serve_page(
        aivora_tui::UiRequest::Rename {
            id: "one".into(),
            name: "   ".into(),
        },
        &setup,
        &store,
        &event_tx,
        "current",
        false,
        &stats,
    );

    match event_rx.try_recv().expect("the page hears back") {
        aivora_tui::UiEvent::PageNotice(text) => {
            assert!(text.starts_with("Không đổi tên được phiên one"), "{text}");
            assert!(text.contains("empty"), "the store's own words: {text}");
        }
        _ => panic!("a refusal is a notice, not rows"),
    }
    assert!(
        event_rx.try_recv().is_err(),
        "and no list follows a write that never happened"
    );
    assert_eq!(
        store
            .lock()
            .unwrap()
            .session_info("one")
            .expect("the store answers")
            .expect("a stored session")
            .title,
        None,
        "nothing was stored under a blank name"
    );
}

/// Switching to a session puts its conversation back on the page: the header
/// arrives first because it is what clears the transcript, and the stored
/// lines follow it in the kinds the preview column drew — the prompt, the
/// step, its result, the answer — so the reader who picked a session lands in
/// what that session actually said.
#[tokio::test]
async fn a_switch_replays_the_conversation_the_preview_column_drew() {
    let dir = TempDir::new("replay-switch");
    let store = Arc::new(Mutex::new(
        SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
    ));
    let cwd = dir.0.to_string_lossy().to_string();
    {
        let store_handle = store.lock().unwrap();
        store_handle
            .create_session("stored", &cwd)
            .expect("a session");
        store_handle
            .replace_messages("stored", &stored_conversation())
            .expect("a stored conversation");
    }
    let setup = page_setup(&dir.0);
    let (event_tx, event_rx) = mpsc::channel();
    let stats = Arc::new(Mutex::new(TurnStats::default()));

    let switched = serve_page(
        aivora_tui::UiRequest::Open("stored".into()),
        &setup,
        &store,
        &event_tx,
        "current",
        false,
        &stats,
    );
    assert!(
        switched.is_some(),
        "the page switched to the stored session"
    );

    match event_rx
        .try_recv()
        .expect("the surface hears about the session")
    {
        aivora_tui::UiEvent::Session(header) => assert_eq!(header.session, "stored"),
        _ => panic!("a switch announces the session before anything else"),
    }
    let replayed = match event_rx
        .try_recv()
        .expect("the conversation follows the header")
    {
        aivora_tui::UiEvent::SessionReplay(lines) => lines,
        _ => panic!("the stored conversation comes right after the header"),
    };
    let lines = session_preview(&store.lock().unwrap(), "stored")
        .expect("a preview")
        .expect("a stored session")
        .lines;
    assert_eq!(
        replayed, lines,
        "a reopened transcript is the preview column's lines, not a second telling"
    );
    assert_eq!(
        replayed
            .iter()
            .map(|line| line.kind)
            .collect::<Vec<aivora_tui::sessions::Kind>>(),
        vec![
            aivora_tui::sessions::Kind::User,
            aivora_tui::sessions::Kind::Tool,
            aivora_tui::sessions::Kind::ToolResult,
            aivora_tui::sessions::Kind::Agent,
        ],
        "the TUI turns these kinds back into a prompt, a step, its result and an answer"
    );
    rows_sent(&event_rx);
}

/// A switch to a session with nothing stored sends no replay: the header has
/// cleared a transcript that was empty of anything to clear, and a replay of
/// no lines would be a second clear for no reason.
#[tokio::test]
async fn a_switch_to_an_empty_session_sends_no_replay() {
    let dir = TempDir::new("replay-empty");
    let store = Arc::new(Mutex::new(
        SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
    ));
    let cwd = dir.0.to_string_lossy().to_string();
    store
        .lock()
        .unwrap()
        .create_session("fresh", &cwd)
        .expect("a session with no conversation yet");
    let setup = page_setup(&dir.0);
    let (event_tx, event_rx) = mpsc::channel();
    let stats = Arc::new(Mutex::new(TurnStats::default()));

    let switched = serve_page(
        aivora_tui::UiRequest::Open("fresh".into()),
        &setup,
        &store,
        &event_tx,
        "current",
        false,
        &stats,
    );
    assert!(switched.is_some(), "the page switched to the new session");

    match event_rx
        .try_recv()
        .expect("the surface hears about the session")
    {
        aivora_tui::UiEvent::Session(_) => {}
        _ => panic!("a switch announces the session before anything else"),
    }
    match event_rx.try_recv().expect("the list follows the header") {
        aivora_tui::UiEvent::Sessions(_) => {}
        aivora_tui::UiEvent::SessionReplay(lines) => {
            panic!("nothing is stored, so nothing is replayed: {lines:?}")
        }
        _ => panic!("a switch with no conversation to show lists next"),
    }
}

/// An old session has no stored branch, and the preview stands in with the
/// current branch of its working directory — but only while that directory is
/// still on this disk and still a repository, since a branch read from a folder
/// that is gone, or from one that never was a checkout, is a name nobody can
/// act on.
#[test]
fn an_old_session_shows_a_branch_only_while_its_folder_is_a_repository() {
    let repo = TempDir::new("old-branch-repo");
    let in_git = repo.git_init();
    let plain = TempDir::new("old-branch-plain");
    let dir = TempDir::new("old-branch-store");
    let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
    let deleted = dir.0.join("đã-xoá").to_string_lossy().to_string();
    store
        .create_session("old", &repo.0.to_string_lossy())
        .expect("a session in a repository");
    store
        .create_session("elsewhere", &plain.0.to_string_lossy())
        .expect("a session in a plain folder");
    store
        .create_session("gone", &deleted)
        .expect("a session whose folder was deleted");

    let branch = |id: &str| {
        session_preview(&store, id)
            .expect("a preview")
            .expect("a stored session")
            .facts
            .into_iter()
            .find(|(label, _)| label == "Branch")
            .map(|(_, value)| value)
    };

    if in_git {
        assert_eq!(
            branch("old"),
            working_branch(&repo.0.to_string_lossy()),
            "an old session stands in with the branch its folder is on now"
        );
        assert!(branch("old").is_some(), "a fresh repository is on a branch");
    }
    assert_eq!(
        branch("gone"),
        None,
        "a deleted folder has no branch to read"
    );
    if working_branch(&plain.0.to_string_lossy()).is_none() {
        assert_eq!(
            branch("elsewhere"),
            None,
            "a folder outside git has no branch to stand in with"
        );
    }
}

/// The rows the page was just sent, skipping whatever else came first.
fn rows_sent(
    event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>,
) -> Vec<aivora_tui::sessions::Row> {
    loop {
        match event_rx.try_recv().expect("the page is sent its rows") {
            aivora_tui::UiEvent::Sessions(rows) => return rows,
            _ => continue,
        }
    }
}
