use super::*;

/// The preview prints the facts the store holds and nothing it does not:
/// no token count, and the model only when one was recorded.
#[test]
fn the_preview_lists_only_the_facts_the_store_holds() {
    let dir = TempDir::new("facts");
    let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
    let cwd = dir.0.to_string_lossy().to_string();
    store.create_session("plain", &cwd).expect("a session");
    store
        .create_session_with("modelled", &cwd, Some("m1"), None)
        .expect("a session with a model");

    let labels = |id: &str| {
        session_preview(&store, id, Lang::En)
            .expect("a preview")
            .expect("a stored session")
            .facts
            .into_iter()
            .map(|(label, _)| label)
            // The system temp folder may itself sit inside a repository, in
            // which case the preview prints the stand-in `Branch` this test
            // is not about, so it is left out of the comparison.
            .filter(|label| label != "Branch")
            .collect::<Vec<String>>()
    };

    assert_eq!(labels("plain"), vec!["First", "Folder", "Id"]);
    assert_eq!(labels("modelled"), vec!["First", "Folder", "Model", "Id"]);
    assert!(
        session_preview(&store, "nobody", Lang::En)
            .expect("no error")
            .is_none(),
        "an unknown id has no preview"
    );
}

/// Every row carries the store's own bits: unread from `read_at`, archived
/// from `archived_at`, the session that started it, the branch, and the token
/// pair — and a session that never reported tokens keeps an empty pair rather
/// than `0 in · 0 out`.
#[test]
fn a_row_carries_the_read_archive_branch_token_and_parent_bits() {
    let dir = TempDir::new("row-bits");
    let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
    let cwd = dir.0.to_string_lossy().to_string();
    store.create_session("parent", &cwd).expect("a session");
    store.create_session("child", &cwd).expect("a session");
    store
        .set_parent("child", Some("parent"))
        .expect("a recorded starter");
    store
        .set_branch("child", Some("aivora-tui"))
        .expect("a recorded branch");
    store
        .add_tokens("child", 1_234, 56)
        .expect("reported tokens");
    store.set_archived("child", true).expect("filed away");

    let rows = session_rows(&store).expect("the rows");
    let child = rows.iter().find(|row| row.id == "child").expect("listed");
    assert!(
        child.unread,
        "a session no reader has opened since its turn ended is unread"
    );
    assert!(child.archived, "the store filed it away");
    assert_eq!(child.parent.as_deref(), Some("parent"));
    assert_eq!(child.branch, "aivora-tui");
    assert_eq!(child.tokens, Some((1_234, 56)));
    assert_eq!(child.glyph(), '●', "an unread session asks for a look");

    // Read again, and the mark comes off.
    store.set_read("child", true).expect("read");
    let rows = session_rows(&store).expect("the rows again");
    let child = rows.iter().find(|row| row.id == "child").expect("listed");
    assert!(!child.unread);
    assert_eq!(child.glyph(), '○', "nothing to report once it is read");

    let parent = rows.iter().find(|row| row.id == "parent").expect("listed");
    assert!(
        !parent.archived,
        "only the session filed away is filed away"
    );
    assert_eq!(parent.parent, None, "a starter is never guessed");
    assert_eq!(parent.branch, "", "a folder outside git has no branch");
    assert_eq!(
        parent.tokens, None,
        "nothing reported is not the same as zero"
    );
}

/// A finished turn writes what only it knows: the tokens its provider
/// reported, added to the session's totals rather than replacing them, and the
/// branch its directory is on now. A turn whose provider said nothing adds
/// nothing, so the session stays unrecorded instead of looking free.
#[test]
fn a_finished_turn_stores_its_tokens_and_the_branch_it_ran_on() {
    let dir = TempDir::new("turn-end");
    let in_git = dir.git_init();
    let store = Arc::new(Mutex::new(
        SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
    ));
    let cwd = dir.0.to_string_lossy().to_string();
    store
        .lock()
        .unwrap()
        .create_session("turn", &cwd)
        .expect("a session");
    let (event_tx, event_rx) = mpsc::channel();
    let stats = Arc::new(Mutex::new(TurnStats::default()));

    // A turn that reported no usage is not a turn that used nothing.
    record_turn_end(&tell_page(&event_tx), &store, "turn", &stats);
    let stored = |id: &str| {
        store
            .lock()
            .unwrap()
            .session_info(id)
            .expect("the store answers")
            .expect("a stored session")
    };
    assert_eq!(stored("turn").tokens_in, None);
    assert_eq!(stored("turn").tokens_out, None);

    {
        let mut stats = stats.lock().unwrap();
        stats.input_tokens = 900;
        stats.output_tokens = 40;
        stats.usage_reported = true;
    }
    record_turn_end(&tell_page(&event_tx), &store, "turn", &stats);
    record_turn_end(&tell_page(&event_tx), &store, "turn", &stats);

    let info = stored("turn");
    assert_eq!(
        (info.tokens_in, info.tokens_out),
        (Some(1_800), Some(80)),
        "each turn adds to the session's totals"
    );
    if in_git {
        assert_eq!(
            info.branch,
            working_branch(&cwd),
            "the branch the session's folder is on now is recorded"
        );
        assert!(
            info.branch.is_some(),
            "a fresh repository has a branch checked out"
        );
    }
    assert!(
        event_rx.try_recv().is_err(),
        "recording a turn end says nothing to the page"
    );
}

/// A turn that ends without a page behind it records the same real numbers:
/// the REPL and a one-shot `--print` run end here, so a session driven
/// without the TUI adds up its tokens and keeps its branch too, and a turn
/// whose provider reported nothing still stores nothing.
#[test]
fn a_turn_ended_without_a_page_stores_the_numbers_it_reported() {
    let dir = TempDir::new("unwatched-turn-end");
    let in_git = dir.git_init();
    let store = Arc::new(Mutex::new(
        SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
    ));
    let cwd = dir.0.to_string_lossy().to_string();
    store
        .lock()
        .unwrap()
        .create_session("repl", &cwd)
        .expect("a session");
    let stored = |id: &str| {
        store
            .lock()
            .unwrap()
            .session_info(id)
            .expect("the store answers")
            .expect("a stored session")
    };
    let stats = Arc::new(Mutex::new(TurnStats::default()));

    // No usage on the stream is not the same answer as a reported zero.
    record_unwatched_turn_end(&store, "repl", &stats);
    assert_eq!(stored("repl").tokens_in, None);
    assert_eq!(stored("repl").tokens_out, None);

    {
        let mut stats = stats.lock().unwrap();
        stats.input_tokens = 700;
        stats.output_tokens = 30;
        stats.usage_reported = true;
    }
    record_unwatched_turn_end(&store, "repl", &stats);
    record_unwatched_turn_end(&store, "repl", &stats);

    let info = stored("repl");
    assert_eq!(
        (info.tokens_in, info.tokens_out),
        (Some(1_400), Some(60)),
        "a surface with no page adds to the same totals the page shows"
    );
    if in_git {
        assert_eq!(
            info.branch,
            working_branch(&cwd),
            "and records the branch its folder is on, with no page to tell"
        );
    }
}
