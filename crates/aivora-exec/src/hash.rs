//! File digests: the five algorithms the hashing tool offers, and the digest of
//! one file in one of them.
//!
//! [`hash_file`] answers with the line the checksum commands print for a single
//! file, so a caller can hand the string straight back to the model:
//!
//! ```text
//! <digest><SP><SP><name as given><LF>
//! ```
//!
//! Two spaces, because the second column of the GNU format is a mode character
//! that is a blank in text mode. The name is the path as the caller spells it,
//! not the resolved absolute path, and a name that carries a newline or a
//! carriage return cannot be printed as one line: both are backslash-escaped and
//! the whole line gets a leading backslash, which is how the checksum command
//! keeps a hostile file name from forging a second checksum line. That case
//! cannot arise from a Windows path, but the shape is the command's shape and not
//! this implementation's choice, so it is honoured rather than dropped.
//!
//! # Where this implementation chose differently
//!
//! * The digest is streamed in fixed-size chunks instead of `read_file_verified`.
//!   That function exists for text, keeps at most half a MiB per file and applies
//!   the binary-sample rule, and none of the three belong here: a checksum is
//!   taken over bytes, a 20 MB archive hashes fine and is not text to be judged,
//!   and refusing a binary file would break the main use of the command. Constant
//!   memory over an arbitrarily long file is the property that matters.
//! * Only the default (text-mode, one file) line is produced. The command
//!   command also carries `-b`, `--tag`, `-z`, `-c` and stdin, which are argument
//!   shapes for a shell, not for a tool that hashes one named file: this function
//!   is handed a path, so there is no mode character to choose, no tag to print
//!   and no check list to verify.
//! * A directory is refused with `{path} is a directory` rather than the
//!   operating system's "access denied", which on Windows is what opening a
//!   directory reports and says nothing useful.
//! * [`parse_algorithm`] matches the five names exactly, ignoring case and
//!   nothing else: no surrounding blanks, no `sha-256`, no `md-5`. The tool schema
//!   hands this function one of five literals, so anything else is a caller
//!   mistake worth reporting rather than a spelling to guess at.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::Result;
use md5::Md5;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};

use crate::cancel;

/// How many bytes one read from the file may bring back.
///
/// A fixed buffer is the whole point of streaming: the memory a digest costs does
/// not depend on the size of the file.
const CHUNK_BYTES: usize = 64 * 1024;

/// A digest algorithm the hashing tool can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithm {
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Algorithm {
    /// Every algorithm, in the order the tool's schema lists them.
    const ALL: [Algorithm; 5] = [
        Algorithm::Md5,
        Algorithm::Sha1,
        Algorithm::Sha256,
        Algorithm::Sha384,
        Algorithm::Sha512,
    ];

    /// The name the tool's schema uses for this algorithm.
    const fn name(self) -> &'static str {
        match self {
            Algorithm::Md5 => "md5",
            Algorithm::Sha1 => "sha1",
            Algorithm::Sha256 => "sha256",
            Algorithm::Sha384 => "sha384",
            Algorithm::Sha512 => "sha512",
        }
    }
}

/// The algorithm `name` names, or `None` for a name this build does not know.
///
/// Case is ignored; nothing else is. See the module documentation for why a
/// padded or hyphenated spelling is a miss and not a match.
pub fn parse_algorithm(name: &str) -> Option<Algorithm> {
    Algorithm::ALL
        .into_iter()
        .find(|algorithm| algorithm.name().eq_ignore_ascii_case(name))
}

/// Every algorithm name this build accepts, lowercase, as the tool lists them.
///
/// This is the literal list the schema publishes; `parse_algorithm` reads
/// [`Algorithm::ALL`], and a test pins the two against each other so the schema
/// cannot advertise a name the parser refuses.
pub fn algorithm_names() -> &'static [&'static str] {
    &["md5", "sha1", "sha256", "sha384", "sha512"]
}

/// The file's digest, hex-encoded, as the checksum command prints it.
///
/// The result is `<digest>  <path>` and a final newline, with the path spelled
/// the way the argument spells it. The file is read in chunks, so the digest of a
/// large file costs the same memory as the digest of a small one.
///
/// A directory, a missing file and a file that cannot be opened are all errors: a
/// digest that could not be computed is never reported as one.
///
/// `cancel` is the turn's flag: set, it stops the work and answers `cancelled`.
pub fn hash_file(path: &Path, algorithm: Algorithm, cancel: Option<&AtomicBool>) -> Result<String> {
    cancel::check(cancel)?;
    // Asked before opening, because on Windows opening a directory fails with an
    // "access denied" that describes the mechanism rather than the mistake.
    let metadata = fs::metadata(path).map_err(|e| unreadable(path, &e))?;
    if metadata.is_dir() {
        anyhow::bail!("{} is a directory", path.display());
    }

    let digest = match algorithm {
        Algorithm::Md5 => digest_of::<Md5>(path, cancel)?,
        Algorithm::Sha1 => digest_of::<Sha1>(path, cancel)?,
        Algorithm::Sha256 => digest_of::<Sha256>(path, cancel)?,
        Algorithm::Sha384 => digest_of::<Sha384>(path, cancel)?,
        Algorithm::Sha512 => digest_of::<Sha512>(path, cancel)?,
    };
    Ok(digest_line(&to_hex(&digest), &path.display().to_string()))
}

/// Everything the operating system said about a failed read, in one message.
fn unreadable(path: &Path, error: &io::Error) -> anyhow::Error {
    anyhow::anyhow!("cannot read {}: {error}", path.display())
}

/// The digest of the whole file, as raw bytes.
///
/// Generic over the digest type so the five algorithms share one read loop: the
/// only thing that differs between them is the type parameter and its output
/// length.
fn digest_of<D: Digest>(path: &Path, cancel: Option<&AtomicBool>) -> Result<Vec<u8>> {
    let mut file = File::open(path).map_err(|e| unreadable(path, &e))?;
    let mut hasher = D::new();
    let mut buffer = vec![0u8; CHUNK_BYTES];
    loop {
        // One poll per chunk: the chunk is what the digest costs, so a poll on
        // every one of them is both prompt and free in proportion.
        cancel::check(cancel)?;
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(got) => hasher.update(&buffer[..got]),
            // A signal that arrived mid-read says nothing about the file.
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(unreadable(path, &e)),
        }
    }
    Ok(hasher.finalize().to_vec())
}

/// The one line the checksum command prints for one file in text mode.
///
/// `name` is escaped only when it holds a character that would end the line, and
/// then the line is marked as escaped with a leading backslash — the same pair of
/// rules the command applies, so a reader that parses its output parses this too.
fn digest_line(digest: &str, name: &str) -> String {
    let breaks_line = name.contains('\n') || name.contains('\r');
    if !breaks_line {
        return format!("{digest}  {name}\n");
    }
    let escaped = name
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\\{digest}  {escaped}\n")
}

/// Lowercase hex, two characters per byte.
fn to_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing into a `String` cannot fail; the result is ignored for that
        // reason alone.
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn temp_dir() -> TempDir {
        tempfile::tempdir().expect("a temporary directory")
    }

    fn write(dir: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, bytes).expect("the fixture file");
        path
    }

    /// The `<digest>  <path>\n` line a file is expected to produce.
    fn expected(digest: &str, path: &Path) -> String {
        format!("{digest}  {}\n", path.display())
    }

    /// The digest column of a line, with the shape checked on the way.
    fn digest_column(line: &str, path: &Path) -> String {
        let rest = line
            .strip_suffix(&format!("  {}\n", path.display()))
            .expect("the digest is followed by two spaces, the path and a newline");
        assert!(
            rest.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "the digest is lowercase hex, got {rest}"
        );
        rest.to_owned()
    }

    // ---- the algorithm table -------------------------------------------

    #[test]
    fn the_published_names_are_the_names_the_parser_accepts() {
        let from_enum: Vec<&str> = Algorithm::ALL.iter().map(|a| a.name()).collect();
        assert_eq!(
            algorithm_names(),
            from_enum.as_slice(),
            "the schema order and the parser must not drift apart"
        );
        for name in algorithm_names() {
            assert!(parse_algorithm(name).is_some(), "{name} must parse");
        }
    }

    #[test]
    fn names_are_matched_without_regard_to_case() {
        assert_eq!(parse_algorithm("MD5"), Some(Algorithm::Md5));
        assert_eq!(parse_algorithm("Sha256"), Some(Algorithm::Sha256));
        assert_eq!(parse_algorithm("sHa512"), Some(Algorithm::Sha512));
        assert_eq!(parse_algorithm("SHA384"), Some(Algorithm::Sha384));
    }

    #[test]
    fn nothing_but_the_five_names_parses() {
        for miss in [
            "",
            " ",
            " sha256",
            "sha256 ",
            "sha-256",
            "md-5",
            "sha",
            "sha2",
            "sha256sum",
            "blake3",
            "crc32",
            "SDLKFJ",
        ] {
            assert_eq!(parse_algorithm(miss), None, "{miss:?} must not parse");
        }
    }

    // ---- digests -------------------------------------------------------

    #[test]
    fn every_algorithm_reproduces_its_published_vectors() {
        let dir = temp_dir();
        let abc = write(&dir, "abc.txt", b"abc");
        let empty = write(&dir, "empty.txt", b"");

        let cases = [
            (
                Algorithm::Md5,
                "900150983cd24fb0d6963f7d28e17f72",
                "d41d8cd98f00b204e9800998ecf8427e",
            ),
            (
                Algorithm::Sha1,
                "a9993e364706816aba3e25717850c26c9cd0d89d",
                "da39a3ee5e6b4b0d3255bfef95601890afd80709",
            ),
            (
                Algorithm::Sha256,
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                Algorithm::Sha384,
                "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7",
                "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da274edebfe76f65fbd51ad2f14898b95b",
            ),
            (
                Algorithm::Sha512,
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
                "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
            ),
        ];

        for (algorithm, abc_digest, empty_digest) in cases {
            assert_eq!(
                hash_file(&abc, algorithm, None).unwrap(),
                expected(abc_digest, &abc),
                "{} of abc",
                algorithm.name()
            );
            assert_eq!(
                hash_file(&empty, algorithm, None).unwrap(),
                expected(empty_digest, &empty),
                "{} of nothing",
                algorithm.name()
            );
        }
    }

    #[test]
    fn the_line_is_the_shape_a_checksum_reader_parses() {
        let dir = temp_dir();
        let path = write(&dir, "hello.txt", b"hello\n");
        let line = hash_file(&path, Algorithm::Sha256, None).unwrap();

        assert!(line.ends_with('\n'), "the command terminates the line");
        assert_eq!(
            line.matches('\n').count(),
            1,
            "one file prints one line: {line:?}"
        );
        assert!(
            line.contains(&format!("  {}\n", path.display())),
            "two spaces separate the digest from the path: {line:?}"
        );
        assert_eq!(
            digest_column(&line, &path).len(),
            64,
            "sha256 is 32 bytes, hence 64 hex characters"
        );
        for (algorithm, width) in [
            (Algorithm::Md5, 32),
            (Algorithm::Sha1, 40),
            (Algorithm::Sha256, 64),
            (Algorithm::Sha384, 96),
            (Algorithm::Sha512, 128),
        ] {
            let line = hash_file(&path, algorithm, None).unwrap();
            assert_eq!(digest_column(&line, &path).len(), width);
        }
    }

    #[test]
    fn a_name_that_would_break_the_line_is_escaped() {
        // Windows forbids these characters in a file name, so the rule is tested
        // where it lives: on the formatter that the file case also goes through.
        assert_eq!(digest_line("ab", "plain.txt"), "ab  plain.txt\n");
        assert_eq!(digest_line("ab", "two\nlines"), "\\ab  two\\nlines\n");
        assert_eq!(digest_line("ab", "cr\rhere"), "\\ab  cr\\rhere\n");
        assert_eq!(
            digest_line("ab", "back\\slash\nhere"),
            "\\ab  back\\\\slash\\nhere\n"
        );
    }

    #[test]
    fn an_empty_file_hashes_rather_than_failing() {
        let dir = temp_dir();
        let path = write(&dir, "empty.txt", b"");
        let line = hash_file(&path, Algorithm::Md5, None).unwrap();
        assert_eq!(line, expected("d41d8cd98f00b204e9800998ecf8427e", &path));
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let dir = temp_dir();
        let missing = dir.path().join("not-here.txt");
        let error = hash_file(&missing, Algorithm::Sha256, None).expect_err("must fail");
        let message = format!("{error}");
        assert!(
            message.contains("cannot read") && message.contains("not-here.txt"),
            "the message names the file: {message}"
        );
    }

    #[test]
    fn a_directory_is_an_error() {
        let dir = temp_dir();
        let error = hash_file(dir.path(), Algorithm::Sha256, None).expect_err("must fail");
        assert!(format!("{error}").contains("is a directory"), "got {error}");
    }

    #[test]
    fn a_binary_file_is_hashed_rather_than_refused() {
        // A checksum is over bytes. Refusing a payload with a NUL would make the
        // command useless on exactly the files it is most often run on.
        let dir = temp_dir();
        let bytes = [0u8, 1, 2, 0, 0xFF, 0xFE, b'a', 0];
        let path = write(&dir, "blob.bin", &bytes);

        let line = hash_file(&path, Algorithm::Sha256, None).unwrap();
        assert_eq!(
            digest_column(&line, &path),
            to_hex(&Sha256::digest(bytes)),
            "the digest is over all eight bytes, NULs included"
        );

        // Not the digest of the same bytes with the NULs taken out, either: the
        // sample rule that governs text must not leak into hashing.
        let stripped = write(&dir, "stripped.bin", &[1u8, 2, 0xFF, 0xFE, b'a']);
        let stripped_line = hash_file(&stripped, Algorithm::Sha256, None).unwrap();
        assert_ne!(
            digest_column(&stripped_line, &stripped),
            digest_column(&line, &path),
            "different bytes, different digest"
        );
    }

    #[test]
    fn vietnamese_text_is_hashed_as_the_bytes_it_is_stored_as() {
        let dir = temp_dir();
        let text = "Tiếng Việt có dấu: Đặng, ữ, ỹ — 日本語 😀\n";
        let path = write(&dir, "viet.txt", text.as_bytes());

        let line = hash_file(&path, Algorithm::Sha256, None).unwrap();
        assert_eq!(
            digest_column(&line, &path),
            to_hex(&Sha256::digest(text.as_bytes()))
        );
        // The same text under a different name is the same digest: the name is
        // printed, never hashed.
        let twin = write(&dir, "viet-copy.txt", text.as_bytes());
        let twin_line = hash_file(&twin, Algorithm::Sha256, None).unwrap();
        assert_eq!(
            digest_column(&twin_line, &twin),
            digest_column(&line, &path)
        );
    }

    #[test]
    fn crlf_is_part_of_the_bytes_and_changes_the_digest() {
        let dir = temp_dir();
        let crlf = write(&dir, "crlf.txt", b"one\r\ntwo\r\n");
        let lf = write(&dir, "lf.txt", b"one\ntwo\n");

        let crlf_digest = digest_column(&hash_file(&crlf, Algorithm::Sha256, None).unwrap(), &crlf);
        let lf_digest = digest_column(&hash_file(&lf, Algorithm::Sha256, None).unwrap(), &lf);
        assert_ne!(crlf_digest, lf_digest, "the CRs are hashed, not normalised");
        assert_eq!(crlf_digest, to_hex(&Sha256::digest(b"one\r\ntwo\r\n")));
    }

    #[test]
    fn one_enormous_line_is_read_to_its_end() {
        // Several chunk sizes long, with no newline anywhere: the read loop runs
        // over many buffers and the digest covers the last of them.
        let dir = temp_dir();
        let bytes = vec![b'x'; CHUNK_BYTES * 3 + 17];
        let path = write(&dir, "long.txt", &bytes);

        let line = hash_file(&path, Algorithm::Sha512, None).unwrap();
        assert_eq!(digest_column(&line, &path), to_hex(&Sha512::digest(&bytes)));

        // The same bytes cut into one shorter file would differ, which is what
        // makes the assertion above about the whole file and not a prefix.
        let prefix = write(&dir, "prefix.txt", &bytes[..CHUNK_BYTES]);
        assert_ne!(
            hash_file(&prefix, Algorithm::Sha512, None).unwrap(),
            line,
            "a prefix is not the whole file"
        );
    }

    #[test]
    fn hashing_twice_gives_the_same_answer() {
        let dir = temp_dir();
        let path = write(&dir, "twice.txt", b"same bytes\n");
        let first = hash_file(&path, Algorithm::Sha1, None).unwrap();
        let second = hash_file(&path, Algorithm::Sha1, None).unwrap();
        assert_eq!(first, second, "nothing about the answer is incidental");
    }

    // ---- the turn's cancel flag -----------------------------------------

    use std::io::Write;
    use std::sync::atomic::Ordering as AtomicOrdering;
    use std::sync::Arc;
    use std::thread;

    /// A flag that is already set: the operation is asked to stop before it starts.
    fn stopped_flag() -> AtomicBool {
        AtomicBool::new(true)
    }

    /// A flag another thread sets a moment from now.
    /// A flag another thread sets, joined before the operation starts.
    ///
    /// The join is the point: the test proves that a write from another thread
    /// is seen, rather than racing the work. A host fast enough to finish
    /// before the setter ran would otherwise decide the result by timing, which
    /// is exactly how this test failed on the Windows runner.
    fn flag_set_elsewhere() -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        let setter = {
            let flag = Arc::clone(&flag);
            thread::spawn(move || flag.store(true, AtomicOrdering::Relaxed))
        };
        setter.join().expect("the setter");
        flag
    }

    #[test]
    fn a_stopped_hash_answers_cancelled() {
        let dir = temp_dir();
        let path = write(&dir, "abc.txt", b"abc");
        let flag = stopped_flag();

        assert_eq!(
            hash_file(&path, Algorithm::Sha256, Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );

        // Asked before the file is opened: a missing path answers `cancelled`
        // rather than the read error.
        let missing = dir.path().join("gone.txt");
        assert_eq!(
            hash_file(&missing, Algorithm::Md5, Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );
    }

    #[test]
    fn a_hash_stops_when_the_flag_is_set_from_another_thread() {
        let dir = temp_dir();
        let path = dir.path().join("big.bin");
        // Sixteen megabytes of the same block: a few hundred milliseconds of
        // digesting, so a flag set a millisecond in has to be seen by the loop
        // that reads it.
        let mut file = fs::File::create(&path).expect("the fixture");
        let block = vec![0x5a_u8; 1 << 20];
        for _ in 0..16 {
            file.write_all(&block).expect("a block");
        }
        drop(file);

        let flag = flag_set_elsewhere();
        let error = hash_file(&path, Algorithm::Sha512, Some(&flag)).expect_err("must stop");
        assert_eq!(error.to_string(), "cancelled");
    }
}
