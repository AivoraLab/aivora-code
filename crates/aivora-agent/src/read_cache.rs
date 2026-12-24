//! Serving a repeated read from what the turn already has.
//!
//! A model that reads the same file twice with the same arguments learns
//! nothing the second time: the bytes are the ones it already has in the
//! transcript. Handing them back costs one tool result instead of a disk read
//! and a second copy of the file in the context window, and the note appended to
//! it says what happened, so a model that was re-reading to check for a change
//! finds out that there has not been one.
//!
//! A cache is only worth having if it cannot be wrong, so it is dropped the
//! moment anything could have changed the file:
//!
//! * a write, edit, delete or move forgets the paths it names;
//! * a write whose paths cannot be read out of its arguments forgets
//!   everything — a guess is worse than a miss;
//! * a shell command forgets everything outright. A command can change any file
//!   in the tree, and reading the command line to find out which one is a
//!   promise this module cannot keep;
//! * an entry is also checked against the file's own size and modification time
//!   before it is served, so a change made from outside the turn is noticed.
//!
//! What is kept is bounded twice over — [`MAX_ENTRIES`] entries and
//! [`MAX_BYTES`] in total, with an entry too large to be worth its place simply
//! not kept. A session that reads a whole repository must not turn into a
//! second copy of it in memory.

use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use aivora_gate::{classify_tool, ToolKind};
use serde_json::Value;

/// How many reads one session keeps. The useful case is a handful of files a
/// turn returns to; a bound this size holds the whole of a small crate's entry
/// points without becoming a memory leak in a long session.
pub const MAX_ENTRIES: usize = 24;

/// How many bytes of file content are kept in total.
pub const MAX_BYTES: usize = 512 * 1024;

/// The largest single result worth keeping. A file bigger than this is one the
/// turn is unlikely to read twice, and keeping it would evict everything else.
pub const MAX_ENTRY_BYTES: usize = 128 * 1024;

/// Writes whose arguments do not say which files they touch. Their effect is in
/// the patch body, so the only safe answer is to forget everything.
const OPAQUE_WRITES: [&str; 2] = ["patch", "apply_patch"];

/// Argument keys that name a path a call reads or changes. `left`/`right` and
/// `from`/`to` are the comparisons and the moves; the rest are the spellings
/// this build's own tools use.
const PATH_KEYS: [&str; 10] = [
    "path",
    "paths",
    "left",
    "right",
    "from",
    "to",
    "target",
    "destination",
    "source",
    "files",
];

/// What one call does to the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalidation {
    /// Nothing: a read, a search, a listing.
    None,
    /// These files may have changed. Everything else may be kept.
    Paths(Vec<PathBuf>),
    /// Anything may have changed. Used when a call can change a file without
    /// naming it.
    All,
}

/// The identity of one read: the tool, its arguments exactly as the model sent
/// them, and the file they resolve to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadKey {
    /// The tool name as called. Two spellings of one tool are two entries, which
    /// can only make the cache miss, never serve the wrong answer.
    name: String,
    /// The whole argument object, serialized: `offset` and `limit` are part of a
    /// read, and a read of the same file at another offset is another answer.
    arguments: String,
    /// Resolved against the session's working directory, so `./a.rs`, `a.rs` and
    /// the absolute path are one file.
    path: PathBuf,
}

/// What the file looked like when it was read.
///
/// Size and modification time together are what a file system offers without a
/// content hash: a change that keeps both is a change this cache cannot see, and
/// paying to hash every file on every lookup would cost more than the read it
/// saves.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn stamp_of(path: &Path) -> Option<Stamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(Stamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// One file whose contents a turn already has.
#[derive(Debug, Clone)]
struct Entry {
    key: ReadKey,
    stamp: Stamp,
    output: String,
}

/// The reads of one session, oldest first.
#[derive(Debug, Default)]
pub struct ReadCache {
    entries: Vec<Entry>,
    bytes: usize,
}

impl ReadCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// The answer this file already gave, when the file has not changed since.
    ///
    /// A hit is moved to the back, so the entries dropped first are the ones
    /// nothing has asked for in a while. A miss that finds a changed or
    /// vanished file drops the entry rather than keeping a stale one around.
    pub fn get(&mut self, key: &ReadKey) -> Option<String> {
        let index = self.entries.iter().position(|entry| entry.key == *key)?;
        let current = stamp_of(&self.entries[index].key.path);
        if current.as_ref() != Some(&self.entries[index].stamp) {
            self.remove(index);
            return None;
        }
        let entry = self.entries.remove(index);
        let output = entry.output.clone();
        self.entries.push(entry);
        Some(output)
    }

    /// Keep `output` as the answer for `key`, within the bounds.
    pub fn insert(&mut self, key: ReadKey, output: &str) {
        if let Some(index) = self.entries.iter().position(|entry| entry.key == key) {
            self.remove(index);
        }
        if output.len() > MAX_ENTRY_BYTES {
            return;
        }
        let Some(stamp) = stamp_of(&key.path) else {
            return;
        };
        self.bytes += output.len();
        self.entries.push(Entry {
            key,
            stamp,
            output: output.to_string(),
        });
        while self.entries.len() > MAX_ENTRIES || self.bytes > MAX_BYTES {
            self.remove(0);
        }
    }

    /// Forget what is held about `path`, whatever tool read it.
    pub fn forget_path(&mut self, path: &Path) {
        let target = path_key(path);
        let mut index = 0;
        while index < self.entries.len() {
            if path_key(&self.entries[index].key.path) == target {
                self.remove(index);
            } else {
                index += 1;
            }
        }
    }

    /// Forget everything. Reports how many entries went, for a caller that wants
    /// to say so.
    pub fn clear(&mut self) -> usize {
        let dropped = self.entries.len();
        self.entries.clear();
        self.bytes = 0;
        dropped
    }

    /// How many reads are held.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many bytes of answer are held.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    fn remove(&mut self, index: usize) {
        let entry = self.entries.remove(index);
        self.bytes -= entry.output.len();
    }
}

/// The note appended to a read answered from the cache.
///
/// One line, because the output above it is what the model came for, and it says
/// the three things that matter: this is the same read, the file has not
/// changed, and the result is the one it already has.
pub fn note(name: &str) -> String {
    format!(
        "repeated read: `{name}` was already called with these arguments on this file, and the \
         file has not changed since. The output above is that earlier result, served again \
         without reading the file. Use it instead of calling this again; a different path, or a \
         different range of the same file, is a read this did not answer."
    )
}

/// The key this call would be cached under, or `None` when it is not a read of
/// one file.
///
/// A read of a whole tree (`search_text`, `find_files`), a listing, a job read or
/// a shell command has no single file whose stamp could be checked, so no key is
/// made for it and it runs every time.
pub fn key_for(name: &str, arguments: &Value, cwd: &Path) -> Option<ReadKey> {
    if classify_tool(name) != ToolKind::Read {
        return None;
    }
    let raw = arguments.get("path")?.as_str()?;
    if raw.trim().is_empty() {
        return None;
    }
    // The path is kept resolved rather than as it was written, so `./a.rs` and
    // the absolute path are one key instead of two entries for one file. The
    // rest of the arguments stay as they were sent: `offset` and `limit` are
    // part of a read, and another offset is another answer.
    let mut rest = arguments.clone();
    if let Some(object) = rest.as_object_mut() {
        object.remove("path");
    }
    Some(ReadKey {
        name: name.to_string(),
        arguments: canonical(&rest),
        path: resolve(cwd, raw),
    })
}

/// What `name`/`arguments` may have changed on disk.
pub fn invalidation_for(name: &str, arguments: &Value, cwd: &Path) -> Invalidation {
    match classify_tool(name) {
        // A command can write anywhere in the tree, and its command line cannot
        // be read for which file it meant: the whole cache goes.
        ToolKind::Bash => Invalidation::All,
        ToolKind::Write | ToolKind::Delete | ToolKind::Move => {
            let lowered = name.to_lowercase();
            if OPAQUE_WRITES.contains(&lowered.as_str()) {
                return Invalidation::All;
            }
            let paths = named_paths(arguments, cwd);
            if paths.is_empty() {
                Invalidation::All
            } else {
                Invalidation::Paths(paths)
            }
        }
        _ => Invalidation::None,
    }
}

/// Every path `arguments` names, resolved against `cwd`.
fn named_paths(arguments: &Value, cwd: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let Some(object) = arguments.as_object() else {
        return paths;
    };
    for key in PATH_KEYS {
        let Some(value) = object.get(key) else {
            continue;
        };
        match value {
            Value::String(raw) if !raw.trim().is_empty() => paths.push(resolve(cwd, raw)),
            Value::Array(items) => {
                for item in items {
                    let raw = match item {
                        Value::String(raw) => Some(raw.as_str()),
                        Value::Object(fields) => fields.get("path").and_then(Value::as_str),
                        _ => None,
                    };
                    if let Some(raw) = raw {
                        if !raw.trim().is_empty() {
                            paths.push(resolve(cwd, raw));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    paths
}

/// The arguments as one string, with object keys in the map's own order, which
/// is sorted: `{"limit":2,"path":"a"}` and `{"path":"a","limit":2}` are one key.
fn canonical(arguments: &Value) -> String {
    arguments.to_string()
}

/// `raw` against the session's directory, with `.` and `..` folded away so two
/// spellings of one file are one key.
fn resolve(cwd: &Path, raw: &str) -> PathBuf {
    let given = Path::new(raw);
    let joined = if given.is_absolute() {
        given.to_path_buf()
    } else {
        cwd.join(given)
    };
    let mut folded = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                folded.pop();
            }
            other => folded.push(other.as_os_str()),
        }
    }
    folded
}

/// Two paths that name one file must compare equal here. Windows compares them
/// without regard to case, so the key does too; elsewhere the spelling is the
/// path.
fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aivora-read-cache-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn key(name: &str, path: &Path) -> ReadKey {
        key_for(
            name,
            &json!({ "path": path.to_string_lossy() }),
            Path::new(""),
        )
        .expect("a read of one file is cacheable")
    }

    #[test]
    fn a_second_identical_read_is_served_from_the_cache() {
        let dir = temp_dir("hit");
        let file = dir.join("note.txt");
        std::fs::write(&file, "banana").unwrap();
        let cwd = dir.clone();

        let probe = key_for(
            "read_file",
            &json!({ "path": file.to_string_lossy() }),
            &cwd,
        )
        .expect("a key");
        let mut cache = ReadCache::new();
        assert!(cache.get(&probe).is_none(), "nothing is held yet");
        cache.insert(probe.clone(), "banana");

        assert_eq!(cache.get(&probe).as_deref(), Some("banana"));
        assert_eq!(cache.len(), 1);
        // The same file by another spelling is the same entry, not a second one.
        let relative = key_for("read_file", &json!({ "path": "./note.txt" }), &cwd);
        assert_eq!(
            cache.get(&relative.expect("a key")).as_deref(),
            Some("banana")
        );
        assert_eq!(cache.len(), 1, "one file is one entry");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_changed_since_it_was_read_is_read_again() {
        let dir = temp_dir("changed");
        let file = dir.join("note.txt");
        std::fs::write(&file, "banana").unwrap();
        let probe = key("read_file", &file);
        let mut cache = ReadCache::new();
        cache.insert(probe.clone(), "banana");

        // Longer content is a different stamp whatever the clock resolution is.
        std::fs::write(&file, "a banana and a pear").unwrap();
        assert!(
            cache.get(&probe).is_none(),
            "the cache must not answer for content it never saw"
        );
        assert_eq!(cache.len(), 0, "the stale entry is dropped, not kept");

        // A file that has gone away is not answered either.
        cache.insert(probe.clone(), "banana");
        std::fs::remove_file(&file).unwrap();
        assert!(cache.get(&probe).is_none());
        assert_eq!(cache.len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_forgets_the_file_it_names_and_keeps_the_rest() {
        let dir = temp_dir("write");
        let written = dir.join("written.txt");
        let other = dir.join("other.txt");
        std::fs::write(&written, "one").unwrap();
        std::fs::write(&other, "two").unwrap();
        let cwd = dir.clone();
        let mut cache = ReadCache::new();
        cache.insert(key("read_file", &written), "one");
        cache.insert(key("read_file", &other), "two");

        let invalidation = invalidation_for(
            "write_file",
            &json!({ "path": written.to_string_lossy(), "content": "three" }),
            &cwd,
        );
        let Invalidation::Paths(paths) = invalidation else {
            panic!("a write that names its file is not a blanket invalidation");
        };
        for path in &paths {
            cache.forget_path(path);
        }

        assert!(cache.get(&key("read_file", &written)).is_none());
        assert_eq!(
            cache.get(&key("read_file", &other)).as_deref(),
            Some("two"),
            "a write to one file says nothing about another"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_spelling_of_the_written_path_forgets_the_entry() {
        let dir = temp_dir("spellings");
        let file = dir.join("note.txt");
        std::fs::write(&file, "hello").unwrap();
        let cwd = dir.clone();
        let mut cache = ReadCache::new();
        cache.insert(
            key_for("read_file", &json!({ "path": "./note.txt" }), &cwd).expect("a key"),
            "hello",
        );

        let invalidation = invalidation_for(
            "write_file",
            &json!({ "path": file.to_string_lossy(), "content": "bye" }),
            &cwd,
        );
        let Invalidation::Paths(paths) = invalidation else {
            panic!("a write that names its file is not a blanket invalidation");
        };
        for path in &paths {
            cache.forget_path(path);
        }
        assert!(cache.is_empty(), "the absolute path found the relative key");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shell_command_forgets_everything() {
        assert_eq!(
            invalidation_for("shell", &json!({ "command": "cargo fmt" }), Path::new("")),
            Invalidation::All,
            "a command can change any file, so no entry survives it"
        );
        assert_eq!(
            invalidation_for("bash", &json!({ "command": "ls" }), Path::new("")),
            Invalidation::All
        );
    }

    #[test]
    fn a_write_that_names_no_path_forgets_everything() {
        assert_eq!(
            invalidation_for(
                "apply_patch",
                &json!({ "patch": "*** Begin Patch" }),
                Path::new("")
            ),
            Invalidation::All,
            "a patch names its files inside its body"
        );
        assert_eq!(
            invalidation_for("write_file", &json!({}), Path::new("")),
            Invalidation::All
        );
    }

    #[test]
    fn only_a_read_of_one_file_is_cached() {
        let cwd = Path::new("/tmp");
        assert!(
            key_for("shell", &json!({ "command": "cat a" }), cwd).is_none(),
            "a command is not a read"
        );
        assert!(
            key_for("search_text", &json!({ "query": "banana" }), cwd).is_none(),
            "a search has no one file whose stamp could be checked"
        );
        assert!(
            key_for("read_file", &json!({}), cwd).is_none(),
            "a read with no path names nothing"
        );
        assert!(
            key_for("read_file", &json!({ "path": "a.txt" }), cwd).is_some(),
            "a read of one file is cacheable"
        );
    }

    #[test]
    fn the_cache_stays_inside_its_bounds() {
        let dir = temp_dir("bounds");
        let mut cache = ReadCache::new();
        for index in 0..MAX_ENTRIES + 8 {
            let file = dir.join(format!("file-{index}.txt"));
            std::fs::write(&file, format!("content {index}")).unwrap();
            cache.insert(key("read_file", &file), &format!("content {index}"));
        }
        assert_eq!(
            cache.len(),
            MAX_ENTRIES,
            "the oldest reads are dropped, not kept forever"
        );
        assert!(cache.bytes() <= MAX_BYTES);

        // One result too large to be worth its place is not kept at all.
        let big = dir.join("big.txt");
        let oversized = "x".repeat(MAX_ENTRY_BYTES + 1);
        std::fs::write(&big, &oversized).unwrap();
        cache.insert(key("read_file", &big), &oversized);
        assert!(cache.len() <= MAX_ENTRIES);
        assert!(cache.bytes() <= MAX_BYTES);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_note_says_the_answer_is_a_repeat() {
        let note = note("read_file");
        assert!(note.contains("read_file"));
        assert!(note.starts_with("repeated read:"));
        assert!(!note.contains('\n'), "one line, so it reads as a note");
    }
}
