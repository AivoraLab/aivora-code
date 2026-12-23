//! The three sizes `read_file` answers in.
//!
//! Below 16 KiB it is the file. Between 16 KiB and 256 KiB it is the head of the
//! file, cut at the read budget, with the whole of it spilled beside the answer.
//! At 256 KiB and above it is a preview: where the file is, how big it is, the
//! first and last few lines, and how to read the rest — and no copy in the state
//! directory, because the original is already there.
//!
//! These tests keep their own state home, so "no spill file" is a fact about this
//! run rather than a hope about the developer's directory. `AIVORA_HOME` is a
//! process-wide variable and the tests run in threads, so each of them holds the
//! lock while it has the variable set.

use aivora_tools::execute;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

/// The read budget a file between the two sizes is cut at.
const READ_BUDGET: usize = 16 * 1024;

static STATE: Mutex<()> = Mutex::new(());

struct StateHome {
    _lock: MutexGuard<'static, ()>,
    before: Option<std::ffi::OsString>,
}

impl StateHome {
    fn at(dir: &Path) -> Self {
        let guard = Self::hold();
        std::env::set_var("AIVORA_HOME", dir);
        guard
    }

    fn hold() -> Self {
        let lock = STATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self {
            _lock: lock,
            before: std::env::var_os("AIVORA_HOME"),
        }
    }
}

impl Drop for StateHome {
    fn drop(&mut self) {
        match &self.before {
            Some(value) => std::env::set_var("AIVORA_HOME", value),
            None => std::env::remove_var("AIVORA_HOME"),
        }
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-read-budget-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn p(dir: &Path, name: &str) -> String {
    dir.join(name).to_string_lossy().to_string()
}

fn run(name: &str, args: serde_json::Value) -> String {
    execute(name, &args).unwrap_or_else(|error| panic!("{name} failed: {error:#}"))
}

#[test]
fn a_small_file_comes_back_whole() {
    let home = temp_dir("home-small");
    let _state = StateHome::at(&home);
    let dir = temp_dir("small");
    let body: String = (1..=200)
        .map(|i| format!("line {i} of a small file\n"))
        .collect();
    std::fs::write(dir.join("small.txt"), &body).unwrap();

    let out = run("read_file", json!({ "path": p(&dir, "small.txt") }));

    assert_eq!(out, body, "nothing was cut and nothing was added");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_file_between_the_sizes_is_cut_at_the_read_budget() {
    let home = temp_dir("home-middle");
    let _state = StateHome::at(&home);
    let dir = temp_dir("middle");
    // About 50 KiB: over the read budget, well under the preview threshold.
    let body: String = (1..=1000)
        .map(|i| format!("line {i:04} of a file that is neither small nor huge\n"))
        .collect();
    assert!((48_000..60_000).contains(&body.len()), "{}", body.len());
    std::fs::write(dir.join("middle.txt"), &body).unwrap();

    let out = run("read_file", json!({ "path": p(&dir, "middle.txt") }));

    assert!(
        out.len() <= READ_BUDGET + 1_024,
        "one answer stays inside the read budget, got {} bytes",
        out.len()
    );
    assert!(out.starts_with("line 0001 of a file"), "{:.120}", out);
    assert!(
        out.contains("[truncated:"),
        "the cut is announced, the way it always was"
    );
    assert!(out.contains("of 1000 lines"), "{:.300}", out);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_megabyte_file_is_a_preview_of_its_two_ends_and_spills_nothing() {
    let home = temp_dir("home-huge");
    let _state = StateHome::at(&home);
    let dir = temp_dir("huge");
    // A megabyte of numbered lines, with a marker at each end.
    let mut body = String::with_capacity(1024 * 1024 + 64);
    body.push_str("HEAD-MARKER the first thing in the file\n");
    while body.len() < 1024 * 1024 {
        body.push_str(&format!("line {n} of a megabyte of text\n", n = body.len()));
    }
    body.push_str("TAIL-MARKER the last thing in the file\n");
    assert!(body.len() >= 256 * 1024);
    std::fs::write(dir.join("huge.log"), &body).unwrap();

    let out = run("read_file", json!({ "path": p(&dir, "huge.log") }));

    assert!(
        out.len() <= 4_096,
        "a preview is at most 4 KiB, got {} bytes",
        out.len()
    );
    // The header names the file, its size and how many lines it has.
    assert!(
        out.starts_with(&format!("{} ({} bytes, ", p(&dir, "huge.log"), body.len())),
        "the header names the file and its size: {:.200}",
        out
    );
    assert!(
        out.contains(" lines)\n"),
        "and how many lines: {:.200}",
        out
    );
    // Both ends of the file, and the count of what is between them.
    assert!(out.contains("HEAD-MARKER"), "the start is shown");
    assert!(out.contains("TAIL-MARKER"), "the end is shown");
    assert!(
        out.contains("lines between the first"),
        "the gap is counted: {:.400}",
        out
    );
    // And how to read the rest.
    assert!(
        out.contains("read_lines"),
        "it names the tool: {:.600}",
        out
    );
    assert!(out.contains("search_text"), "{:.600}", out);
    assert!(
        out.contains("Read a line range with the read_lines tool"),
        "in a sentence, not a code: {:.600}",
        out
    );

    // The original is on disk, so nothing was copied into the state directory.
    assert!(
        !home.join("spill").exists(),
        "a preview writes no spill file: {:?}",
        std::fs::read_dir(home.join("spill")).map(|entries| entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .collect::<Vec<_>>())
    );
    assert!(
        !out.contains("[truncated:") && !out.contains("saved to"),
        "and it does not claim to have spilled anything"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&home);
}

/// The case the newline accounting is for: long lines, a full preview of them, and
/// a budget that only holds if every line carries its newline in the count. Getting
/// that wrong by one byte a line used to push the whole preview past 4 KiB, and the
/// hard cut then took the sentence that says how to read the rest.
#[test]
fn a_preview_of_long_lines_keeps_the_whole_instruction() {
    let home = temp_dir("home-long");
    let _state = StateHome::at(&home);
    let dir = temp_dir("long");
    // About 1 MiB of lines just under 150 bytes, numbered so the first and the
    // last can be recognised.
    let mut body = String::from("FIRST-LONG-LINE ");
    body.push_str(&"a".repeat(130));
    body.push('\n');
    while body.len() < 1024 * 1024 {
        let n = body.len();
        body.push_str(&format!("line {n} "));
        body.push_str(&"b".repeat(140 - format!("line {n} ").len()));
        body.push('\n');
    }
    body.push_str("LAST-LONG-LINE ");
    body.push_str(&"c".repeat(130));
    body.push('\n');
    std::fs::write(dir.join("long.log"), &body).unwrap();

    let out = run("read_file", json!({ "path": p(&dir, "long.log") }));

    assert!(
        out.len() <= 4_096,
        "the preview stays inside 4 KiB whatever the line length, got {} bytes",
        out.len()
    );
    assert!(out.contains("FIRST-LONG-LINE"), "the start is shown");
    assert!(out.contains("LAST-LONG-LINE"), "the end is shown");
    // The whole instruction survives at the end, which is what the old arithmetic
    // cut off.
    assert!(
        out.trim_end()
            .ends_with("numbers), or find a pattern with search_text."),
        "the last bytes are the instruction, not a cut line: {:?}",
        &out[out.len().saturating_sub(120)..]
    );
    assert!(
        out.contains("Read a line range with the read_lines tool"),
        "it names read_lines: {:?}",
        &out[out.len().saturating_sub(300)..]
    );
    assert!(
        out.contains("search_text"),
        "and search_text: {:?}",
        &out[out.len().saturating_sub(300)..]
    );
    assert_eq!(
        out.matches("Preview: the first").count(),
        1,
        "one instruction, whole"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_minified_megabyte_file_is_still_a_preview() {
    let home = temp_dir("home-minified");
    let _state = StateHome::at(&home);
    let dir = temp_dir("minified");
    // One line, a megabyte long: the shape a bundled file has, and the one that
    // would otherwise spend the whole preview on a single sentence of it.
    let mut body = String::from("MINIFIED-START ");
    body.push_str(&"x".repeat(1024 * 1024));
    std::fs::write(dir.join("bundle.js"), &body).unwrap();

    let out = run("read_file", json!({ "path": p(&dir, "bundle.js") }));

    assert!(
        out.len() <= 4_096,
        "one long line cannot fill the preview, got {} bytes",
        out.len()
    );
    assert!(
        out.contains(&format!("({} bytes, 1 lines)", body.len())),
        "the header counts one line: {:.200}",
        out
    );
    assert!(
        out.contains("MINIFIED-START"),
        "the start of the line is shown: {:.200}",
        out
    );
    assert!(out.contains("read_lines"), "{:.600}", out);
    assert!(
        !home.join("spill").exists(),
        "a preview writes no spill file"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&home);
}
