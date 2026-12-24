use super::*;

/// The list says what a session is doing and whose lease it is under: our
/// own lease is the session being driven here, another pid's is not.
#[test]
fn the_list_marks_work_and_another_process_s_lease() {
    let dir = TempDir::new("sessions");
    let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
    store
        .create_session_with("mine", &dir.0.to_string_lossy(), Some("m1"), None)
        .expect("the current session");
    store
        .create_session_with("theirs", &dir.0.to_string_lossy(), None, None)
        .expect("a second session");
    store.begin_turn("mine").expect("a turn starts");
    store
        .end_turn("mine", TurnState::Interrupted)
        .expect("and is interrupted");
    store.begin_turn("theirs").expect("a turn starts");
    let other = std::process::id() + 1;
    store.acquire_lease("theirs", other).expect("their lease");

    let rows = session_rows(&store).expect("the rows");

    let mine = rows.iter().find(|row| row.id == "mine").expect("listed");
    assert_eq!(mine.state, aivora_tui::sessions::State::Failed);
    assert_eq!(mine.model, "m1");
    assert_eq!(mine.messages, 0);
    assert_eq!(mine.open_elsewhere, None, "our own lease is not elsewhere");

    let theirs = rows.iter().find(|row| row.id == "theirs").expect("listed");
    assert_eq!(theirs.state, aivora_tui::sessions::State::Working);
    assert_eq!(theirs.model, "");
    assert_eq!(theirs.open_elsewhere, Some(other));
    assert_eq!(theirs.glyph(), '◐', "another process wins over the work");
}

/// A row is named by the store's title, else by the first line of the
/// session's first prompt, else `Untitled session`: the id is never a name.
///
/// The store titles a session from its first user message as it stores it, so
/// the middle step is now a guard for a row the store could not title. The
/// test reaches it the only way that is left: by asking for a list to be named
/// as if the store had sent those rows untitled, which is what an older or
/// half-written database looks like.
///
/// A prompt typed over two lines names a session by its first line, in the
/// store and in this file's own fallback alike: one line keeps the list from
/// turning a paragraph into a run-on name, and the whole prompt is still in
/// the transcript either way.
#[test]
fn a_row_is_named_by_its_title_else_its_first_prompt_else_untitled() {
    let dir = TempDir::new("names");
    let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
    let cwd = dir.0.to_string_lossy().to_string();
    store
        .create_session_with("renamed", &cwd, None, Some("quét dự án"))
        .expect("a renamed session");
    store
        .create_session("prompted", &cwd)
        .expect("a session with messages");
    // The first message is only blanks, so the store takes the next one that
    // says anything as the session's title; the binary's own read of the same
    // conversation is what names a row that reaches it without a title.
    let stored: Vec<String> = [
        Message::user("   "),
        Message::user("  viết   báo cáo\nvề sau đó"),
    ]
    .iter()
    .map(|message| serde_json::to_string(message).expect("a message serialises"))
    .collect();
    store
        .replace_messages("prompted", &stored)
        .expect("stored messages");
    store
        .create_session("silent", &cwd)
        .expect("a session with nothing stored");

    let rows = session_rows(&store).expect("the rows");
    let name = |id: &str| {
        rows.iter()
            .find(|row| row.id == id)
            .expect("listed")
            .name()
            .to_string()
    };

    assert_eq!(
        name("renamed"),
        "quét dự án",
        "a rename outranks the prompt"
    );
    assert_eq!(
        name("prompted"),
        "viết báo cáo",
        "the store's title, taken from the first line of the message that says anything"
    );
    assert_eq!(name("silent"), aivora_tui::sessions::UNTITLED);
    assert!(
        rows.iter().all(|row| row.name() != row.id),
        "no row is listed under its id"
    );

    // The middle step of the chain, reached with the titles cleared: the
    // first line of the first prompt, flattened to one line.
    let mut untitled = rows;
    for row in untitled.iter_mut() {
        if row.id == "prompted" {
            row.title = String::new();
        }
    }
    name_titleless(&store, &mut untitled);
    assert_eq!(
        untitled
            .iter()
            .find(|row| row.id == "prompted")
            .expect("listed")
            .name(),
        "viết báo cáo",
        "with no stored title, the first line of the first prompt names it"
    );
}

/// A prompt names a row in one line, clipped on a character boundary so a
/// Vietnamese word is never split in half.
#[test]
fn a_long_prompt_is_clipped_on_a_character_boundary() {
    let long = "viết báo cáo ".repeat(40);
    let name = name_line(&long).expect("a name");

    assert_eq!(name.chars().count(), NAME_WIDTH);
    assert!(name.ends_with('…'), "a clipped name says so");
    assert!(name.starts_with("viết báo cáo"), "and keeps its beginning");

    assert_eq!(name_line("\n   \n\t\n"), None, "blanks are no name");
    assert_eq!(
        name_line("  xin  chào  \nthứ hai").as_deref(),
        Some("xin chào"),
        "only the first line, whitespace collapsed"
    );
}

/// Only the newest untitled rows are opened for a name, and a named row is
/// never opened: one list must not read every conversation on the disk.
#[test]
fn the_store_is_read_for_the_newest_untitled_rows_only() {
    let mut rows: Vec<aivora_tui::sessions::Row> = (0..NAME_LOOKUPS + 5)
        .map(|i| aivora_tui::sessions::Row {
            id: format!("s{i}"),
            updated: i as i64,
            ..Default::default()
        })
        .collect();
    let newest = NAME_LOOKUPS + 4;
    rows[newest].title = "đã có tên".to_string();

    let lookups = name_lookups(&rows);

    assert_eq!(lookups.len(), NAME_LOOKUPS, "the work is capped");
    assert_eq!(
        rows[lookups[0]].id,
        format!("s{}", newest - 1),
        "the newest untitled row comes first"
    );
    assert_eq!(
        rows[lookups[NAME_LOOKUPS - 1]].id,
        format!("s{}", newest - NAME_LOOKUPS),
        "and the cap keeps the tail of the newest ones"
    );
    assert!(!lookups.contains(&newest), "a titled row is never read");
}

/// Every row carries a name, however many sessions the list holds: the store
/// titles each one from its first user message as it stores it, so no row is
/// ever blank, none is ever listed under its `s…` id, and the background pass
/// has nothing left to read.
#[test]
fn every_row_is_named_from_its_own_first_message() {
    let dir = TempDir::new("many-untitled");
    let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
    let cwd = dir.0.to_string_lossy().to_string();
    let total = NAME_LOOKUPS + 5;
    for i in 0..total {
        let id = format!("s{i}");
        store.create_session(&id, &cwd).expect("a session");
        // A blank opening prompt is what the store makes no title of, so
        // these rows reach the list untitled and only the second message
        // can name them — which is the read the cap limits.
        let stored: Vec<String> = [
            Message::user("   "),
            Message::user(&format!("phiên số {i}")),
        ]
        .iter()
        .map(|message| serde_json::to_string(message).expect("a message serialises"))
        .collect();
        store
            .replace_messages(&id, &stored)
            .expect("stored messages");
    }

    let rows = session_rows(&store).expect("the rows");

    assert_eq!(rows.len(), total, "every session is listed");
    for row in &rows {
        // The page falls back to `Untitled session` for a blank title as
        // well, but a row is what the binary sends: the name has to be in
        // it already, so no later surface has to know that rule.
        assert!(
            !row.title.trim().is_empty(),
            "{} is sent with a blank title",
            row.id
        );
        let name = row.name();
        assert!(!name.trim().is_empty(), "{} is listed with no name", row.id);
        assert_ne!(name, row.id, "{} is listed under its id", row.id);
        assert!(
            !looks_like_an_id(name),
            "{name} ({}) reads as a session id",
            row.id
        );
    }

    assert!(
        rows.iter().all(|row| row.name().starts_with("phiên số")),
        "every row is named from the message it stores, past any read cap"
    );

    // Nothing is left for the background pass: the store titled every row on
    // the way in, so `name_titleless` has no id to hand over.
    let mut rows = session_rows(&store).expect("the rows again");
    let pending = name_titleless(&store, &mut rows);
    assert!(
        pending.is_empty(),
        "the store already named all {total} rows, so {} were offered",
        pending.len()
    );
    assert!(
        rows.iter()
            .all(|row| row.name() != aivora_tui::sessions::UNTITLED),
        "and none of them keeps the placeholder"
    );
}

/// Whether a name is a session id in disguise.
///
/// The store writes `s` and the epoch milliseconds, then optionally a `-`
/// and a counter, and no person names a conversation that way.
fn looks_like_an_id(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('s') else {
        return false;
    };
    let digits = rest.split('-').next().unwrap_or_default();
    digits.len() >= 4 && digits.chars().all(|digit| digit.is_ascii_digit())
}

/// A session whose stored folder is not on this disk any more is marked
/// gone — an empty folder too — and nothing is deleted for it.
#[test]
fn a_session_whose_folder_is_gone_is_marked_gone() {
    let dir = TempDir::new("gone");
    let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
    let here = dir.0.to_string_lossy().to_string();
    let deleted = dir.0.join("thư-mục-đã-xoá").to_string_lossy().to_string();
    store.create_session("here", &here).expect("a session here");
    store
        .create_session("gone", &deleted)
        .expect("a session in a deleted folder");
    store
        .create_session("blank", "")
        .expect("a session with no folder");

    let rows = session_rows(&store).expect("the rows");
    let gone = |id: &str| rows.iter().find(|row| row.id == id).expect("listed").gone;

    assert!(!gone("here"));
    assert!(gone("gone"), "its folder is not a directory any more");
    assert!(gone("blank"), "an empty folder is on no disk either");
    assert_eq!(rows.len(), 3, "a gone session is kept, only hidden");
}
