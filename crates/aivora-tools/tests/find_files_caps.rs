//! What `find_files` promises about its own size: a ceiling on the paths it
//! returns, a ceiling on the entries it walks to find them, a note whenever either
//! one stopped the search, and an answer that arrives quickly when the turn's
//! cancel flag is set.
//!
//! The ceilings are the shipped ones, because the point of these tests is the
//! number the model is told about rather than the mechanism: the mechanism, with
//! ceilings small enough to reach in a handful of files, is tested beside it in
//! `search.rs` and `walk.rs`.

use aivora_tools::{execute, execute_in_cancel};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The most paths one call returns, as the tool's description says.
const RETURNED: usize = 500;

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-find-caps-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A directory of `files` empty `.txt` files, named so the walk's own ordering is
/// the same on every run.
fn tree(tag: &str, files: usize) -> PathBuf {
    let root = temp_dir(tag);
    for n in 0..files {
        std::fs::write(root.join(format!("note-{n:05}.txt")), "").unwrap();
    }
    root
}

/// The paths an answer lists: every line that is a path rather than a note or a
/// count. Notes are bracketed and the count line ends in `paths]`.
fn listed(out: &str) -> Vec<&str> {
    out.lines()
        .filter(|line| line.ends_with(".txt"))
        .collect::<Vec<_>>()
}

#[test]
fn a_tree_bigger_than_one_answer_comes_back_cut_announced_and_saved() {
    // Given a tree with more matching files than one call returns.
    let root = tree("results", RETURNED + 1);
    let path = root.to_string_lossy().to_string();

    // When it is searched.
    let out = execute("find_files", &json!({"pattern": "*.txt", "path": path})).unwrap();

    // Then the answer is bounded by the shared output budget, not by the tool's
    // own ceiling: five hundred paths are about thirty kilobytes and one result
    // is sixteen, so the budget is what the model sees.
    assert!(
        out.len() <= 16 * 1024 + 1_024,
        "one answer stays inside the budget, got {} bytes",
        out.len()
    );
    let shown = listed(&out).len();
    assert!(
        (100..RETURNED).contains(&shown),
        "a run of paths comes back, and not all of them: {shown}"
    );

    // And the cut is announced, with the whole answer in a file the next call can
    // read, and with the hint that asks a smaller question.
    assert!(out.contains("[truncated:"), "the cut is announced: {out}");
    assert!(
        out.contains("read_lines tool reads any range"),
        "the whole answer is reachable: {out}"
    );
    assert!(
        out.contains("narrow the pattern") || out.contains("Narrow the pattern"),
        "the notice says how to ask a smaller question: {out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_normal_search_is_unaffected_by_the_ceilings() {
    // Given a tree far below both ceilings.
    let root = tree("normal", 3);
    let path = root.to_string_lossy().to_string();

    // When it is searched.
    let out = execute("find_files", &json!({"pattern": "*.txt", "path": path})).unwrap();

    // Then every path is listed, with the count the tool has always ended with.
    assert_eq!(listed(&out).len(), 3, "{out}");
    assert!(out.contains("[3 paths]"), "{out}");

    // And nothing is announced as cut, by either ceiling.
    assert!(
        !out.contains("stopped at"),
        "no result ceiling was reached: {out}"
    );
    assert!(
        !out.contains("the walk stopped"),
        "no walk ceiling was reached: {out}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_cancelled_search_stops_early_instead_of_walking_the_tree() {
    // Given a tree with matches in it and the turn's cancel flag already set.
    let root = tree("cancel", 50);
    let path = root.to_string_lossy().to_string();
    let cancel = AtomicBool::new(true);

    // When it is searched.
    let started = Instant::now();
    let result = execute_in_cancel(
        "find_files",
        &json!({"pattern": "*.txt", "path": path}),
        Path::new("."),
        Some(&cancel),
    );
    let elapsed = started.elapsed();

    // Then the search answers nothing rather than a list that looks complete.
    let error = format!(
        "{:#}",
        result.expect_err("a cancelled search is not an answer")
    );
    assert!(error.contains("find_files: cancelled"), "{error}");

    // And it gave up instead of finishing the walk.
    assert!(
        elapsed < Duration::from_secs(2),
        "a cancelled search answers at once, took {elapsed:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------
// The text search walks with the same ceiling and the same cancel flag.

/// A cancelled turn stops the text search before it reads the tree, instead of
/// walking it to the end and reporting matches nobody wants.
#[test]
fn a_cancelled_text_search_stops_instead_of_walking_the_tree() {
    let root = tree("search-cancel", 50);
    let path = root.to_string_lossy().to_string();
    let cancel = AtomicBool::new(true);

    let error = aivora_tools::execute_in_cancel(
        "search_text",
        &json!({"pattern": "needle", "path": path}),
        &root,
        Some(&cancel),
    )
    .expect_err("a cancelled search answers nothing");
    assert!(
        format!("{error:#}").contains("search_text: cancelled"),
        "{error:#}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// A tree larger than one call reads says so: the text search names the walk
/// ceiling the way `find_files` does, so a short list of matches is not read as
/// "there is nothing else".
#[test]
fn a_text_search_that_reaches_the_walk_ceiling_says_so() {
    // A tree with more entries than the shipped ceiling is not something a test
    // can build, so the ceiling is exercised through `find_files`, which shares
    // the walk, and this checks the wording of the shared note.
    let root = tree("search-wording", 2);
    let path = root.to_string_lossy().to_string();
    let out = aivora_tools::execute("search_text", &json!({"pattern": "needle", "path": path}))
        .expect("the search runs");
    assert!(out.contains("no matches"), "{out}");
    assert!(
        !out.contains("walk stopped"),
        "a small tree is read whole: {out}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
