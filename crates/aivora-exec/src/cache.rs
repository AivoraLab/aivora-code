//! The verified memo of file contents that the readers share.
//!
//! [`read_file_verified`] reads a file and, when the payload is worth keeping,
//! remembers it under the file's absolute path. A remembered payload is only
//! ever handed out after the file has been checked again, so a file that changed
//! on disk is never served from memory.
//!
//! # What a hit is allowed to prove
//!
//! An entry remembers the length and modification time it was read with, and the
//! moment it was stored. Both of these have to hold for a hit:
//!
//! - the file's length and modification time still match the entry, and
//! - the entry was stored longer ago than [`SETTLE`].
//!
//! The second rule is not decoration. A file system's timestamps are coarse and
//! may repeat, so a rewrite that keeps the length can leave the pair identical;
//! metadata then proves nothing. Rather than guess, an entry younger than the
//! window is treated as unproven, and the file is read again and stored again.
//! That costs one re-read of a file that was read a moment ago, and it is the
//! rule a version-control index applies to its own "racy" entries.
//!
//! The window cannot cover a write made by this process, because nothing in the
//! file system tells us about it: a writer here calls [`invalidate`] after it has
//! finished, which drops the entry so the next read finds the new bytes. The two
//! halves are complementary — the window covers a writer that never speaks to
//! the cache, and [`invalidate`] covers the write that leaves the metadata alone.
//!
//! # What is never kept
//!
//! - a payload larger than [`MAX_CACHED_FILE_BYTES`]: it is read and returned,
//!   just not remembered;
//! - a payload whose first [`BINARY_PROBE_BYTES`] hold a NUL byte: a binary blob
//!   read a second time is a bug in the caller, not a cache worth serving;
//! - a payload whose length is not the length the handle promised: the file was
//!   written underneath the read, so neither the bytes nor the signature can be
//!   trusted to describe the same instant;
//! - anything that is not a regular file. A pipe or a device has no signature
//!   that could prove a later read sees the same bytes, so it is read and
//!   forgotten.
//!
//! # How much memory this can cost
//!
//! The store is capped twice over: at most [`BUDGET_BYTES`] of payload (32 MiB)
//! across at most [`BUDGET_ENTRIES`] entries (4096). Payload is what the byte
//! budget counts; the paths and the bookkeeping around the payload are bounded by
//! the entry cap, which keeps them to a few MiB in the worst case of thousands of
//! tiny files. When either cap is reached the least recently used entries make
//! room, and a single payload that would not fit on its own is simply not kept.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::MAX_CACHED_FILE_BYTES;

/// How many leading bytes are sampled when deciding whether a payload looks
/// binary: a NUL anywhere in this window means it does.
///
/// Exported because every reader and every tool that classifies a file has to
/// sample the same window. A reader with its own window size would disagree with
/// [`read_file_verified`] about what may be stored and with [`crate::decode`]
/// about what is binary.
pub const BINARY_PROBE_BYTES: usize = 8 * 1024;

/// The most payload the store may hold, over all entries.
const BUDGET_BYTES: usize = 32 * 1024 * 1024;

/// The most entries the store may hold, whatever their size. This is what bounds
/// the memory the paths and the bookkeeping cost, which the byte budget does not
/// count.
const BUDGET_ENTRIES: usize = 4096;

/// How long a freshly stored entry is treated as unproven.
///
/// Two seconds is wider than any file system's timestamp tick, so an entry that
/// has outlived it was read against metadata that has since had a chance to
/// change. See the module documentation for why the window is needed at all.
const SETTLE: Duration = Duration::from_secs(2);

/// Read a file, from the store when the remembered payload still proves true.
///
/// The payload comes back shared, so a hit hands out the same allocation a
/// previous caller got; a caller that keeps it only extends its lifetime.
///
/// A failure is the operating system's own error, with no wrapping text, so the
/// caller can prefix its own (`<path>: <cause>`).
pub fn read_file_verified(path: &Path) -> io::Result<Arc<Vec<u8>>> {
    // Canonicalising first is what makes one file one entry: two spellings of a
    // path, or a path reached through an alias, end up with the same key. It
    // costs one syscall next to the metadata check that follows, and a path that
    // cannot be resolved is left as it is, since the read is about to fail.
    let key = resolve(path);

    let metadata = fs::metadata(&key)?;
    if !metadata.is_file() {
        // A pipe, a device or a socket: readable, but with no signature that
        // could ever prove a second read sees the same bytes.
        return fs::read(&key).map(Arc::new);
    }

    let hint = signature(&metadata);
    if hint.len > MAX_CACHED_FILE_BYTES as u64 {
        // Over the single-file cap. Read it whole, and drop any smaller entry an
        // earlier read may have left behind.
        let payload = fs::read(&key)?;
        forget(&key);
        return Ok(Arc::new(payload));
    }

    if let Some(hit) = fetch(&key, hint) {
        return Ok(hit);
    }

    // A miss, or an entry too young to trust. Read through one handle and take
    // the signature from that same handle, so the bytes and the signature stored
    // beside them describe one instant: a writer landing between two separate
    // `stat` calls could otherwise leave new bytes under an old signature.
    let mut file = File::open(&key)?;
    let handle = file.metadata()?;
    let stamp = signature(&handle);
    if stamp.len > MAX_CACHED_FILE_BYTES as u64 {
        let mut payload = Vec::new();
        file.read_to_end(&mut payload)?;
        forget(&key);
        return Ok(Arc::new(payload));
    }

    // Read one byte past the cap: a file that grew between the two observations
    // is then known to be over it, and the rest is read without being kept.
    let mut payload = Vec::with_capacity(stamp.len as usize);
    (&mut file)
        .take(MAX_CACHED_FILE_BYTES as u64 + 1)
        .read_to_end(&mut payload)?;
    if payload.len() > MAX_CACHED_FILE_BYTES {
        file.read_to_end(&mut payload)?;
        forget(&key);
        return Ok(Arc::new(payload));
    }

    // Keep it only when what came back is what the handle promised and the
    // sample is text. A short read means the file shrank underneath us, and a
    // payload that came back longer than promised means it grew: neither is a
    // payload that can be described by the signature we hold.
    let keep = payload.len() as u64 == stamp.len && !looks_binary(&payload);
    let bytes = Arc::new(payload);
    if keep {
        keep_entry(key, stamp, Arc::clone(&bytes));
    } else {
        forget(&key);
    }
    Ok(bytes)
}

/// What the store currently holds: `(entries, payload bytes)`.
///
/// The byte count is the payload the entries hold, which is what [`BUDGET_BYTES`]
/// limits; paths and bookkeeping are not counted, and are bounded by
/// [`BUDGET_ENTRIES`] instead.
pub fn cache_stats() -> (usize, usize) {
    store_shared().stats()
}

/// Forget every remembered payload. A test convenience; nothing in the tools
/// needs it.
pub fn clear_cache() {
    store_exclusive().clear();
}

/// Forget the remembered payload for `path`, if there is one.
///
/// A writer in this process must call this once it has written or edited a file.
/// The store cannot observe the write, and a same-length rewrite that lands in
/// the same timestamp tick leaves metadata that still matches, so without this
/// call the next read would be answered from memory. One call for the path that
/// changed is enough: entries are keyed by path, so no other file is affected.
/// ([`SETTLE`] covers everything else — a write from outside this process, or one
/// that happens before this call runs.)
///
/// Both keys a read could have used are dropped: the path as given, and its
/// canonical form.
pub fn invalidate(path: &Path) {
    let resolved = resolve(path);
    let mut store = store_exclusive();
    store.forget(path);
    if resolved != path {
        store.forget(&resolved);
    }
}

/// The metadata pair a stored payload has to still match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    mtime_ns: u128,
}

/// One remembered payload and what it was read from.
struct Entry {
    bytes: Arc<Vec<u8>>,
    stamp: Stamp,
    /// When these bytes were read off the disk. An entry younger than [`SETTLE`]
    /// is never served, whatever its stamp says.
    stored: Instant,
    /// The serial of the last use, which is what the keep-order queue compares
    /// against to find the least recently used entry.
    serial: u64,
}

/// The bounded store: a map of entries plus the queue that orders them by use.
///
/// The queue holds `(serial, key)` records, oldest first, and a record whose
/// serial is no longer the entry's current one has been overtaken and is skipped.
/// That keeps one entry from being counted twice and keeps a key that was
/// dropped and stored again from leaving a live record behind.
struct Memo {
    entries: HashMap<PathBuf, Entry>,
    order: VecDeque<(u64, PathBuf)>,
    serial: u64,
    held: usize,
    budget_bytes: usize,
    budget_entries: usize,
}

impl Memo {
    fn new(budget_bytes: usize, budget_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            serial: 0,
            held: 0,
            budget_bytes,
            budget_entries,
        }
    }

    fn stats(&self) -> (usize, usize) {
        (self.entries.len(), self.held)
    }

    /// A payload for `key`, if the entry still describes the file and has had
    /// time to prove itself.
    ///
    /// An entry whose stamp no longer matches describes a file that has moved on,
    /// and is dropped; an entry that is merely too young is left in place and
    /// answered as a miss, so the caller reads the file again and stores it
    /// again, which restarts the window.
    fn fetch(&mut self, key: &Path, wanted: Stamp) -> Option<Arc<Vec<u8>>> {
        let settled = self.entries.get(key)?.stored.elapsed() >= SETTLE;
        if !settled {
            return None;
        }
        if self.entries.get(key)?.stamp != wanted {
            self.forget(key);
            return None;
        }
        let serial = self.next_serial();
        let entry = self.entries.get_mut(key)?;
        entry.serial = serial;
        let bytes = Arc::clone(&entry.bytes);
        self.order.push_back((serial, key.to_path_buf()));
        Some(bytes)
    }

    /// Remember `bytes` for `key`, making room first.
    fn store(&mut self, key: PathBuf, stamp: Stamp, bytes: Arc<Vec<u8>>) {
        let cost = bytes.len();
        // A payload that cannot fit even on its own is not worth making room for.
        self.forget(&key);
        if cost > MAX_CACHED_FILE_BYTES || cost > self.budget_bytes {
            return;
        }
        while !self.room_for(cost) {
            if !self.drop_least_recent() {
                return;
            }
        }
        let serial = self.next_serial();
        self.held = self.held.saturating_add(cost);
        self.order.push_back((serial, key.clone()));
        self.entries.insert(
            key,
            Entry {
                bytes,
                stamp,
                stored: Instant::now(),
                serial,
            },
        );
        self.trim_order();
    }

    /// Whether one more payload of `cost` bytes would fit.
    fn room_for(&self, cost: usize) -> bool {
        self.held.saturating_add(cost) <= self.budget_bytes
            && self.entries.len() < self.budget_entries
    }

    /// Drop the least recently used entry, and say whether one was found.
    fn drop_least_recent(&mut self) -> bool {
        while let Some((serial, key)) = self.order.pop_front() {
            let current = self
                .entries
                .get(&key)
                .is_some_and(|entry| entry.serial == serial);
            if !current {
                // A record that an entry has outlived: nothing to evict.
                continue;
            }
            self.forget(&key);
            return true;
        }
        false
    }

    /// Throw away the record queue's dead weight once it has collected enough.
    fn trim_order(&mut self) {
        if self.order.len() <= self.entries.len().saturating_mul(2).saturating_add(16) {
            return;
        }
        let entries = &self.entries;
        self.order
            .retain(|(serial, key)| entries.get(key).is_some_and(|e| e.serial == *serial));
    }

    fn forget(&mut self, key: &Path) {
        if let Some(gone) = self.entries.remove(key) {
            self.held = self.held.saturating_sub(gone.bytes.len());
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.held = 0;
    }

    fn next_serial(&mut self) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.serial
    }
}

/// The process-wide store, created on first use.
static STORE: OnceLock<RwLock<Memo>> = OnceLock::new();

fn store() -> &'static RwLock<Memo> {
    STORE.get_or_init(|| RwLock::new(Memo::new(BUDGET_BYTES, BUDGET_ENTRIES)))
}

/// A poisoned lock is still a consistent store — the lock only guards
/// bookkeeping, and no panic can happen while it is held — so a reader takes the
/// guard rather than propagating a failure it has no way to report.
fn store_shared() -> RwLockReadGuard<'static, Memo> {
    store().read().unwrap_or_else(|poison| poison.into_inner())
}

fn store_exclusive() -> RwLockWriteGuard<'static, Memo> {
    store().write().unwrap_or_else(|poison| poison.into_inner())
}

fn fetch(key: &Path, wanted: Stamp) -> Option<Arc<Vec<u8>>> {
    store_exclusive().fetch(key, wanted)
}

fn keep_entry(key: PathBuf, stamp: Stamp, bytes: Arc<Vec<u8>>) {
    store_exclusive().store(key, stamp, bytes);
}

fn forget(key: &Path) {
    store_exclusive().forget(key);
}

/// The absolute form of `path`, with the operating system's own resolution
/// applied when it can be: symlinks followed, `.` and `..` folded, and on
/// Windows the on-disk spelling of every letter. A path that cannot be resolved
/// — a file that is not there, a directory this process may not read — is
/// returned unchanged, because the read that follows is about to fail anyway.
fn resolve(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The pair "unchanged" means to this store: how long the file is and when it was
/// last written.
fn signature(metadata: &fs::Metadata) -> Stamp {
    let mtime_ns = metadata
        .modified()
        .ok()
        .and_then(|when| when.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    Stamp {
        len: metadata.len(),
        mtime_ns,
    }
}

/// Whether a payload's sample holds a NUL byte.
fn looks_binary(payload: &[u8]) -> bool {
    payload
        .iter()
        .take(BINARY_PROBE_BYTES)
        .any(|byte| *byte == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::sync::{Mutex, MutexGuard};
    use std::thread;
    use tempfile::TempDir;

    /// The store is process-wide, so the tests that empty it hold this lock.
    /// Each fixture lives in its own directory, which is what keeps the per-path
    /// assertions exact while the rest of the crate fills the same store.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn guarded() -> MutexGuard<'static, ()> {
        let guard = TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        clear_cache();
        guard
    }

    fn fixture(dir: &TempDir, name: &str, contents: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, contents).expect("write the fixture");
        path
    }

    /// What the store holds for this path: the length of the remembered payload,
    /// or nothing when the path has no entry.
    fn remembered(path: &Path) -> Option<usize> {
        let key = resolve(path);
        store_shared()
            .entries
            .get(&key)
            .map(|entry| entry.bytes.len())
    }

    /// Move this path's entry into the past, as if it had been read long ago.
    /// Returns whether an entry was there to age.
    fn age(path: &Path, by: Duration) -> bool {
        let Some(when) = Instant::now().checked_sub(by) else {
            return false;
        };
        let mut store = store_exclusive();
        let mut found = false;
        for key in [path.to_path_buf(), resolve(path)] {
            if let Some(entry) = store.entries.get_mut(&key) {
                entry.stored = when;
                found = true;
            }
        }
        found
    }

    /// Age every entry of a store driven directly, so a test can look at it the
    /// way a later read would.
    fn age_all(memo: &mut Memo) {
        let when = Instant::now()
            .checked_sub(SETTLE * 4)
            .expect("an instant before now");
        for entry in memo.entries.values_mut() {
            entry.stored = when;
        }
    }

    #[test]
    fn a_file_is_read_then_answered_from_the_store() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let contents = b"fn main() {\n    println!(\"hi\");\n}\n";
        let path = fixture(&dir, "main.rs", contents);
        assert_eq!(remembered(&path), None);

        let first = read_file_verified(&path).expect("read the file");
        assert_eq!(&**first, contents);
        assert_eq!(remembered(&path), Some(contents.len()));

        // A read a moment later is still a read of the disk — the entry is too
        // young to prove anything — but the payload is the same.
        let second = read_file_verified(&path).expect("read again");
        assert_eq!(&*second, contents);
        assert!(!Arc::ptr_eq(&first, &second));

        // Once the entry has had time to settle it is served from memory: the
        // allocation stored by the read above comes back.
        assert!(age(&path, SETTLE * 4), "an entry has to be there to age");
        let hit = read_file_verified(&path).expect("read the settled entry");
        assert_eq!(&*hit, contents);
        assert!(Arc::ptr_eq(&second, &hit), "the entry was not served");
    }

    #[test]
    fn bytes_come_back_exactly_as_they_are_on_disk() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        for (name, contents) in [
            ("crlf.txt", &b"one\r\ntwo\r\n"[..]),
            ("bare.txt", &b"first\nsecond\nno newline"[..]),
            ("empty.txt", &b""[..]),
            ("nul.txt", &b"ab\0cd\n"[..]),
        ] {
            let path = fixture(&dir, name, contents);
            assert_eq!(
                &*read_file_verified(&path).expect("read"),
                contents,
                "{name}"
            );
        }
    }

    #[test]
    fn an_empty_file_costs_the_budget_nothing() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = fixture(&dir, "empty.txt", b"");

        let payload = read_file_verified(&path).expect("read");
        assert!(payload.is_empty());
        assert_eq!(remembered(&path), Some(0));
    }

    #[test]
    fn a_payload_over_the_single_file_cap_is_read_but_not_kept() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let contents = vec![b'x'; MAX_CACHED_FILE_BYTES + 4096];
        let path = fixture(&dir, "huge.txt", &contents);

        let payload = read_file_verified(&path).expect("read");
        assert_eq!(&*payload, &contents);
        assert_eq!(remembered(&path), None);
    }

    #[test]
    fn a_file_that_grew_past_the_cap_loses_its_entry() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = fixture(&dir, "growing.txt", b"small\n");
        assert_eq!(&*read_file_verified(&path).expect("read"), b"small\n");
        assert_eq!(remembered(&path), Some(6));

        let grown = vec![b'y'; MAX_CACHED_FILE_BYTES + 4096];
        fs::write(&path, &grown).expect("rewrite the fixture");
        assert_eq!(read_file_verified(&path).expect("read").len(), grown.len());
        assert_eq!(remembered(&path), None);
    }

    #[test]
    fn a_binary_sample_is_read_but_never_kept() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = fixture(&dir, "blob.bin", &[0x00, 0x01, 0x02, 0xFF, 0x00, 0x7F]);

        assert_eq!(
            &*read_file_verified(&path).expect("read"),
            &[0x00, 0x01, 0x02, 0xFF, 0x00, 0x7F]
        );
        assert_eq!(remembered(&path), None);
    }

    #[test]
    fn the_sample_ends_where_the_binary_probe_ends() {
        assert_eq!(BINARY_PROBE_BYTES, 8 * 1024);
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");

        // A NUL on the last byte of the window makes the payload binary.
        let mut inside = vec![b'a'; BINARY_PROBE_BYTES - 1];
        inside.push(0);
        let path = fixture(&dir, "nul-inside.bin", &inside);
        assert_eq!(read_file_verified(&path).expect("read").len(), inside.len());
        assert_eq!(remembered(&path), None);

        // One byte past the window is not sampled, so the payload is text.
        let mut outside = vec![b'a'; BINARY_PROBE_BYTES];
        outside.push(0);
        let path = fixture(&dir, "nul-outside.txt", &outside);
        assert_eq!(
            read_file_verified(&path).expect("read").len(),
            outside.len()
        );
        assert_eq!(remembered(&path), Some(outside.len()));
    }

    #[test]
    fn a_missing_file_reports_the_operating_systems_error() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("absent.txt");

        let error = read_file_verified(&path).expect_err("a missing file must fail");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(remembered(&path), None);
    }

    #[test]
    fn two_spellings_of_one_file_share_one_entry() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = fixture(&dir, "notes.txt", b"one spelling\n");
        // The second spelling travels through a directory, so that directory has
        // to exist: a path component cannot be resolved past a name that is not
        // there on a case-sensitive host.
        std::fs::create_dir_all(dir.path().join("sub")).expect("the intermediate directory");
        let odd = dir
            .path()
            .join(".")
            .join("sub")
            .join("..")
            .join("notes.txt");

        assert_eq!(
            &*read_file_verified(&path).expect("read"),
            b"one spelling\n"
        );
        assert_eq!(remembered(&path), Some(13));
        assert!(age(&path, SETTLE * 4));

        // The second spelling finds the same entry rather than reading afresh.
        let first = read_file_verified(&path).expect("read");
        let second = read_file_verified(&odd).expect("read the other spelling");
        assert_eq!(&*second, b"one spelling\n");
        // Both were served: the second cannot be a fresh read, because a fresh
        // read would be a different allocation.
        assert!(Arc::ptr_eq(&first, &second), "the entry was not shared");
        // Both spellings name that one entry, because the key is the resolved
        // path. Asserted per path rather than as a count of the whole store:
        // other tests fill the same store while this one runs.
        assert_eq!(
            resolve(&odd),
            resolve(&path),
            "one key for the two spellings"
        );
        assert_eq!(remembered(&odd), Some(13), "the entry the second read used");
    }

    #[test]
    fn a_rewritten_file_is_never_served_stale() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = fixture(&dir, "notes.txt", b"first version\n");
        assert_eq!(
            &*read_file_verified(&path).expect("read"),
            b"first version\n"
        );

        // A different length is caught by the signature alone.
        fs::write(&path, b"second, longer version\n").expect("rewrite");
        assert_eq!(
            &*read_file_verified(&path).expect("read"),
            b"second, longer version\n"
        );
        assert_eq!(remembered(&path), Some(23));
    }

    #[test]
    fn three_hundred_same_length_rewrites_are_never_served_stale() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("racy.txt");

        // Nothing calls `invalidate` here on purpose: this is the writer this
        // process cannot see, and the settle window is what has to cover it.
        // Every payload is the same length, so only the timestamp could tell the
        // versions apart, and it often cannot.
        for round in 0..300u32 {
            let payload = format!("{round:016}");
            fs::write(&path, payload.as_bytes()).expect("write");
            let bytes = read_file_verified(&path).expect("read");
            assert_eq!(
                std::str::from_utf8(&bytes).expect("valid UTF-8"),
                payload,
                "stale read in round {round}"
            );
        }
    }

    #[test]
    fn a_young_entry_is_read_again_and_a_settled_one_is_not() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = fixture(&dir, "young.txt", b"first content 16");

        let first = read_file_verified(&path).expect("read");
        let second = read_file_verified(&path).expect("read again");
        assert_eq!(&*second, b"first content 16");
        assert!(
            !Arc::ptr_eq(&first, &second),
            "an entry too young to prove itself must not be served"
        );

        assert!(age(&path, SETTLE * 4));
        let third = read_file_verified(&path).expect("read the settled entry");
        assert!(Arc::ptr_eq(&second, &third), "the entry was not served");
    }

    #[test]
    fn invalidate_drops_an_entry_whose_signature_still_matches() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = fixture(&dir, "same-size.txt", b"first content 16");
        let original = fs::metadata(&path).expect("metadata");
        let stamp = signature(&original);
        let written_at = original.modified().expect("modification time");

        assert_eq!(
            &*read_file_verified(&path).expect("read"),
            b"first content 16"
        );
        assert!(age(&path, SETTLE * 4));

        // A same-length rewrite with the original timestamp put back: exactly the
        // write no metadata check can see.
        fs::write(&path, b"second content16").expect("rewrite");
        let handle = fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open the fixture");
        handle
            .set_modified(written_at)
            .expect("restore the timestamp");
        drop(handle);
        assert_eq!(
            signature(&fs::metadata(&path).expect("metadata")),
            stamp,
            "the scenario needs the signature to be unchanged"
        );

        // Left alone, the store answers with the version it holds...
        assert_eq!(
            &*read_file_verified(&path).expect("read"),
            b"first content 16",
            "the scenario needs the store to be stale"
        );
        // ...which is why a writer here has to say so.
        invalidate(&path);
        assert_eq!(remembered(&path), None);
        assert_eq!(
            &*read_file_verified(&path).expect("read"),
            b"second content16"
        );
    }

    #[test]
    fn invalidate_accepts_any_spelling_of_the_path() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = fixture(&dir, "spelled.txt", b"body\n");
        let odd = dir.path().join(".").join("spelled.txt");

        read_file_verified(&path).expect("read");
        assert_eq!(remembered(&path), Some(5));
        invalidate(&odd);
        assert_eq!(remembered(&path), None);
    }

    #[test]
    fn clearing_the_store_empties_it_and_the_next_read_still_works() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = fixture(&dir, "a.txt", b"payload\n");
        read_file_verified(&path).expect("read");
        assert_eq!(remembered(&path), Some(8));

        clear_cache();
        assert_eq!(remembered(&path), None);
        assert_eq!(&*read_file_verified(&path).expect("read"), b"payload\n");
        assert_eq!(remembered(&path), Some(8));
    }

    #[test]
    fn the_stats_count_entries_and_payload_bytes() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = fixture(&dir, "stats.txt", b"counted\n");
        let before = cache_stats();
        read_file_verified(&path).expect("read");
        let after = cache_stats();
        // The rest of the crate shares this store, so the numbers are a lower
        // bound here; the exact accounting is proved on a store of its own below.
        assert!(after.0 > before.0);
        assert!(after.1 >= before.1 + 8);
    }

    #[test]
    fn many_threads_reading_one_file_agree() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let contents = "Tiếng Việt, one file, many readers\n".repeat(64);
        let path = fixture(&dir, "shared.txt", contents.as_bytes());
        let expected = contents.as_bytes();
        let reads = Arc::new(AtomicUsize::new(0));

        thread::scope(|scope| {
            for _ in 0..8 {
                let path = path.clone();
                let reads = Arc::clone(&reads);
                scope.spawn(move || {
                    for _ in 0..32 {
                        let bytes = read_file_verified(&path).expect("read");
                        assert_eq!(&*bytes, expected);
                        reads.fetch_add(1, AtomicOrdering::Relaxed);
                    }
                });
            }
        });

        assert_eq!(reads.load(AtomicOrdering::Relaxed), 8 * 32);
        // One entry, and the concurrent readers did not damage it.
        assert_eq!(remembered(&path), Some(expected.len()));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_reached_through_a_symlink_is_read() {
        let _guard = guarded();
        let dir = tempfile::tempdir().expect("temporary directory");
        let target = fixture(&dir, "target.txt", b"through the link\n");
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).expect("create the link");

        assert_eq!(
            &*read_file_verified(&link).expect("read through the link"),
            b"through the link\n"
        );
        // The link resolves to the target, so the entry is the target's key, and
        // asserted per path rather than as a count of the store other tests fill.
        assert_eq!(remembered(&target), Some(17));
        assert_eq!(resolve(&link), resolve(&target), "one key for the link too");
    }

    #[test]
    fn a_store_evicts_the_least_recently_used_entry_to_make_room() {
        let mut memo = Memo::new(12, 16);
        memo.store(
            PathBuf::from("a"),
            Stamp {
                len: 6,
                mtime_ns: 0,
            },
            Arc::new(vec![1; 6]),
        );
        memo.store(
            PathBuf::from("b"),
            Stamp {
                len: 6,
                mtime_ns: 0,
            },
            Arc::new(vec![2; 6]),
        );
        age_all(&mut memo);
        // Using `a` makes `b` the least recently used.
        assert!(memo
            .fetch(
                Path::new("a"),
                Stamp {
                    len: 6,
                    mtime_ns: 0
                }
            )
            .is_some());
        memo.store(
            PathBuf::from("c"),
            Stamp {
                len: 6,
                mtime_ns: 0,
            },
            Arc::new(vec![3; 6]),
        );

        assert!(memo.entries.contains_key(Path::new("a")));
        assert!(memo.entries.contains_key(Path::new("c")));
        assert!(!memo.entries.contains_key(Path::new("b")));
        assert_eq!(memo.stats(), (2, 12));
    }

    #[test]
    fn a_store_counts_entries_as_well_as_bytes() {
        // Three tiny entries fit in the byte budget many times over, so only the
        // entry budget can evict them.
        let mut memo = Memo::new(BUDGET_BYTES, 3);
        for key in ["a", "b", "c", "d"] {
            memo.store(
                PathBuf::from(key),
                Stamp {
                    len: 1,
                    mtime_ns: 0,
                },
                Arc::new(vec![0u8; 1]),
            );
        }
        assert_eq!(memo.stats(), (3, 3));
        assert!(!memo.entries.contains_key(Path::new("a")), "oldest went");
        assert!(memo.entries.contains_key(Path::new("d")));
    }

    #[test]
    fn a_store_answers_only_a_matching_signature() {
        let mut memo = Memo::new(BUDGET_BYTES, BUDGET_ENTRIES);
        let key = Path::new("key.txt");
        let stamp = Stamp {
            len: 7,
            mtime_ns: 42,
        };
        memo.store(PathBuf::from(key), stamp, Arc::new(b"seven!!".to_vec()));
        age_all(&mut memo);

        assert!(memo.fetch(key, stamp).is_some());
        assert!(
            memo.fetch(
                key,
                Stamp {
                    len: 8,
                    mtime_ns: 42
                }
            )
            .is_none(),
            "a different length means the file moved on"
        );
        assert!(
            memo.fetch(
                key,
                Stamp {
                    len: 7,
                    mtime_ns: 43
                }
            )
            .is_none(),
            "a different timestamp means the file moved on"
        );
    }

    #[test]
    fn a_store_refuses_a_young_entry_whatever_its_stamp_says() {
        let mut memo = Memo::new(BUDGET_BYTES, BUDGET_ENTRIES);
        let key = Path::new("young.txt");
        let stamp = Stamp {
            len: 7,
            mtime_ns: 42,
        };
        memo.store(PathBuf::from(key), stamp, Arc::new(b"seven!!".to_vec()));

        // Just stored: not evidence, because a same-length rewrite can hide in
        // one timestamp tick.
        assert!(memo.fetch(key, stamp).is_none());
        age_all(&mut memo);
        assert!(memo.fetch(key, stamp).is_some());

        // Storing again restarts the window.
        memo.store(PathBuf::from(key), stamp, Arc::new(b"seven!!".to_vec()));
        assert!(memo.fetch(key, stamp).is_none());
    }

    #[test]
    fn a_store_refuses_a_payload_it_could_never_cap() {
        let mut memo = Memo::new(BUDGET_BYTES, BUDGET_ENTRIES);
        let stamp = Stamp {
            len: 0,
            mtime_ns: 0,
        };
        let over = Arc::new(vec![0u8; MAX_CACHED_FILE_BYTES + 1]);
        memo.store(PathBuf::from("over"), stamp, over);
        assert_eq!(memo.stats(), (0, 0));

        let at_cap = Arc::new(vec![0u8; MAX_CACHED_FILE_BYTES]);
        memo.store(PathBuf::from("at-cap"), stamp, at_cap);
        assert_eq!(memo.stats(), (1, MAX_CACHED_FILE_BYTES));

        // And a payload bigger than the whole budget is refused as well.
        let mut small = Memo::new(1024, BUDGET_ENTRIES);
        small.store(PathBuf::from("small"), stamp, Arc::new(vec![0u8; 2048]));
        assert_eq!(small.stats(), (0, 0));
    }

    #[test]
    fn a_store_forgets_an_entry_whose_key_is_stored_again() {
        let mut memo = Memo::new(BUDGET_BYTES, BUDGET_ENTRIES);
        let key = PathBuf::from("again.txt");
        let stamp = Stamp {
            len: 3,
            mtime_ns: 1,
        };
        memo.store(key.clone(), stamp, Arc::new(b"one".to_vec()));
        memo.store(key.clone(), stamp, Arc::new(b"two".to_vec()));
        assert_eq!(memo.stats(), (1, 3), "one entry, no double counting");
    }

    #[test]
    fn a_store_keeps_its_order_queue_from_growing_without_bound() {
        let mut memo = Memo::new(BUDGET_BYTES, BUDGET_ENTRIES);
        let stamp = Stamp {
            len: 1,
            mtime_ns: 0,
        };
        for round in 0..512 {
            let key = PathBuf::from(format!("k{round}"));
            memo.store(key.clone(), stamp, Arc::new(vec![0u8; 1]));
            memo.forget(&key);
        }
        assert_eq!(memo.stats(), (0, 0));
        assert!(
            memo.order.len() <= 16,
            "the queue was not trimmed: {}",
            memo.order.len()
        );
    }

    #[test]
    fn a_store_clears_back_to_nothing() {
        let mut memo = Memo::new(BUDGET_BYTES, BUDGET_ENTRIES);
        memo.store(
            PathBuf::from("gone.txt"),
            Stamp {
                len: 4,
                mtime_ns: 0,
            },
            Arc::new(b"body".to_vec()),
        );
        assert_eq!(memo.stats(), (1, 4));
        memo.clear();
        assert_eq!(memo.stats(), (0, 0));
        assert!(memo.order.is_empty());
    }
}
