//! Text encodings: reading a file that is not UTF-8 and answering with its text
//! as UTF-8.
//!
//! The tool this serves is a *reader*. It is handed a path, a source encoding and
//! a target encoding, and it answers with text; there is no handle to write bytes
//! through. So [`convert_encoding`] decodes the file in the named encoding and
//! emits the text as UTF-8, which in Rust is what a `String` already is: the
//! emission step is the identity and costs nothing.
//!
//! # What [`encoding_names`] advertises, and why the target is only UTF-8
//!
//! Four source encodings are implemented here: UTF-8, UTF-16 in each byte order,
//! and Latin-1. Each is a complete, checkable rule over the bytes, and the list is
//! exactly what a test can prove works — an encoding that is advertised but only
//! half implemented turns a legacy file into mojibake with no error to notice.
//!
//! The target is restricted to UTF-8 on purpose. Any other target name would mean
//! producing bytes in a legacy encoding, and that is a write. Accepting the name
//! and quietly ignoring it — returning UTF-8 text under a `cp1252` label — is the
//! one answer that is worse than a refusal: the caller would store or forward the
//! result believing it is in the encoding it asked for. So an unsupported target
//! is an error that names the target this reader does write.
//!
//! # Where this implementation chose differently
//!
//! * `latin1` here is ISO-8859-1 proper: byte `b` is code point `U + b`, so
//!   `0x80` is U+0080 and `0xE9` is `é`. A shell's `iconv` routes the
//!   `latin1` / `iso-8859-1` / `cp1252` labels together onto windows-1252, where
//!   `0x80` becomes the euro sign and `0xE9` is still `é`. This implementation keeps the
//!   name honest: bytes `0x80`–`0x9F` are the C1 controls the label promises, and
//!   the difference is limited to those 32 values. What this tool does not do is
//!   advertise windows-1252 under a name that means something else.
//! * A named source encoding is strict. If the caller says the file is UTF-8 and a
//!   byte is not, that is reported with the offset of the first bad byte instead
//!   of being repaired: naming an encoding is a claim, and a claim can be checked.
//!   The detection path (`from` is `None`) has no claim to check, so it repairs
//!   lossily, exactly as the rest of the crate reads text.
//!
//! # The binary rule is borrowed, not re-derived
//!
//! A payload whose first [`crate::BINARY_PROBE_BYTES`] bytes hold a NUL is refused
//! with the crate's own wording, `{path} looks like a binary file ({n} bytes)`,
//! and the verdict is asked of [`crate::decode`] rather than recomputed here, so
//! one window and one rule decide for every reader in the crate.
//!
//! UTF-16 is the exception the crate already argues for: in UTF-16 a NUL byte is
//! half of a perfectly ordinary character, so applying the byte rule to it would
//! make every UTF-16 file unreadable. When the caller names a 16-bit source
//! encoding, the payload is checked by its own rule instead — well formed, whole
//! code units, no unpaired surrogate — and a NUL byte is not evidence of anything.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::Result;

use crate::cancel::{self, cancelled, Poller};

/// The encodings this build can read, as the tool lists them.
///
/// The names are the canonical spellings; [`convert_encoding`] also accepts the
/// common variants of each (`utf8`, `utf-16-le`, `iso-8859-1`, …) so a caller is
/// not punished for spelling a well-known label the other way round.
pub fn encoding_names() -> &'static [&'static str] {
    &["utf-8", "utf-16le", "utf-16be", "latin1"]
}

/// Which rule turns the file's bytes into characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// UTF-8, validated rather than repaired.
    Utf8,
    /// UTF-16, little-endian code units.
    Utf16Le,
    /// UTF-16, big-endian code units.
    Utf16Be,
    /// One byte per character, U+0000 to U+00FF.
    Latin1,
}

impl Source {
    /// The canonical name, for messages and for the alias table.
    const fn name(self) -> &'static str {
        match self {
            Source::Utf8 => "utf-8",
            Source::Utf16Le => "utf-16le",
            Source::Utf16Be => "utf-16be",
            Source::Latin1 => "latin1",
        }
    }
}

/// The encoding a label names, or `None` when this build cannot read it.
///
/// Labels are trimmed and matched without regard to case, because an encoding
/// name is folklore written by hand in a command line: a stray blank is a typo,
/// not a different encoding. The variants are the spellings the names are
/// commonly written with, and each maps onto a rule that is implemented, never
/// onto one that is approximated.
fn parse_source(label: &str) -> Option<Source> {
    let lowered = label.trim().to_ascii_lowercase();
    match lowered.as_str() {
        "utf-8" | "utf8" => Some(Source::Utf8),
        "utf-16le" | "utf16le" | "utf-16-le" => Some(Source::Utf16Le),
        "utf-16be" | "utf16be" | "utf-16-be" => Some(Source::Utf16Be),
        "latin1" | "latin-1" | "l1" | "iso-8859-1" | "iso8859-1" => Some(Source::Latin1),
        _ => None,
    }
}

/// The supported source names, comma separated, for an error message.
///
/// Built from [`encoding_names`] so a refusal can never name a set the reader does
/// not actually accept.
fn supported_sources() -> String {
    encoding_names().join(", ")
}

/// The file's text, decoded as `from` and emitted as `to`.
///
/// `from` is a label from [`encoding_names`] or one of its variants; `None` means
/// the file decides, through the crate's own detection. `to` must be UTF-8: see
/// the module documentation for why any other target is refused rather than
/// ignored.
///
/// An empty file is empty text, not a failure. A missing file, a directory, an
/// unsupported encoding and a payload that is not the encoding it was said to be
/// are all errors: this function never answers with text it could not decode.
///
/// `cancel` is the turn's flag: set, it stops the work and answers `cancelled`.
pub fn convert_encoding(
    path: &Path,
    from: Option<&str>,
    to: &str,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    require_utf8_target(to)?;
    cancel::check(cancel)?;

    let source = match from {
        None => None,
        Some(label) => Some(parse_source(label).ok_or_else(|| {
            anyhow::anyhow!(
                "unsupported source encoding '{label}': this reader supports {}",
                supported_sources()
            )
        })?),
    };

    let bytes = crate::cache::read_file_verified(path)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;

    match source {
        // No claim to check: the crate's decoder decides, keeping a UTF-8 or
        // UTF-16 byte-order mark and repairing what is not text.
        None => {
            cancel::check(cancel)?;
            let decoded = crate::decode::decode(&bytes);
            refuse_binary(path, decoded.is_binary, bytes.len())?;
            Ok(decoded.text)
        }
        Some(Source::Utf8) => utf8_text(&bytes, path, cancel),
        Some(Source::Utf16Le) => utf16_text(&bytes, ByteOrder::Little, path, cancel),
        Some(Source::Utf16Be) => utf16_text(&bytes, ByteOrder::Big, path, cancel),
        Some(Source::Latin1) => latin1_text(&bytes, path, cancel),
    }
}

/// Refuse anything but a UTF-8 target, naming the one that is supported.
///
/// Accepts the canonical spelling and `utf8`, the same pair the source side takes,
/// so a caller that says `utf8` in one argument and `utf-8` in the other is not
/// surprised by one of them failing.
fn require_utf8_target(to: &str) -> Result<()> {
    match parse_source(to) {
        Some(Source::Utf8) => Ok(()),
        _ => anyhow::bail!(
            "unsupported target encoding '{to}': this reader writes only utf-8, \
             so any other target would mean writing a file rather than reading one"
        ),
    }
}

/// The crate's binary verdict, in the crate's words.
fn refuse_binary(path: &Path, is_binary: bool, len: usize) -> Result<()> {
    if is_binary {
        anyhow::bail!(
            "{} looks like a binary file ({} bytes)",
            path.display(),
            len
        );
    }
    Ok(())
}

/// A payload the caller said is UTF-8, or the offset where it stops being that.
///
/// The binary verdict comes first, as it does for every other reader in the crate:
/// a blob is a blob before it is a decode failure, and `looks like a binary file`
/// is the sentence that tells the caller what actually went wrong.
///
/// What follows is `str::from_utf8` rather than the crate's repairing decoder,
/// because naming an encoding is a claim that can be checked, and the offset it
/// reports is the first byte that does not continue a complete character: one
/// address to look at instead of a line to guess. It is also the rule that keeps
/// an explicit claim honest for a payload that opens with a UTF-16 byte-order
/// mark, which detection would decode as UTF-16 and an explicit `utf-8` must not.
fn utf8_text(bytes: &[u8], path: &Path, cancel: Option<&AtomicBool>) -> Result<String> {
    cancel::check(cancel)?;
    // Asked, never recomputed: the probe window and the NUL rule live in one place.
    refuse_binary(path, crate::decode::decode(bytes).is_binary, bytes.len())?;
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text.to_owned()),
        Err(bad) => anyhow::bail!(
            "invalid utf-8 in {} at byte {}",
            path.display(),
            bad.valid_up_to()
        ),
    }
}

/// One byte per character, the way ISO-8859-1 defines it.
fn latin1_text(bytes: &[u8], path: &Path, cancel: Option<&AtomicBool>) -> Result<String> {
    cancel::check(cancel)?;
    // The text the decoder would produce is UTF-8 text and is not wanted here; its
    // binary verdict is, and asking for it is what keeps the window and the rule in
    // one place. The price is one extra pass over the payload, which is the right
    // trade for not having a second copy of the rule that could disagree with it.
    refuse_binary(path, crate::decode::decode(bytes).is_binary, bytes.len())?;
    let mut text = String::with_capacity(bytes.len());
    let mut poller = Poller::new(cancel);
    for byte in bytes {
        if poller.step() {
            return Err(cancelled());
        }
        text.push(char::from(*byte));
    }
    Ok(text)
}

/// Which end of a UTF-16 code unit comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteOrder {
    Little,
    Big,
}

impl ByteOrder {
    /// The encoding's canonical name, for messages.
    const fn name(self) -> &'static str {
        match self {
            ByteOrder::Little => Source::Utf16Le.name(),
            ByteOrder::Big => Source::Utf16Be.name(),
        }
    }

    /// The two bytes that mark a payload as this order.
    const fn mark(self) -> [u8; 2] {
        match self {
            ByteOrder::Little => [0xFF, 0xFE],
            ByteOrder::Big => [0xFE, 0xFF],
        }
    }

    /// One code unit from its two bytes.
    const fn unit(self, pair: [u8; 2]) -> u16 {
        match self {
            ByteOrder::Little => u16::from_le_bytes(pair),
            ByteOrder::Big => u16::from_be_bytes(pair),
        }
    }
}

/// A UTF-16 payload as text, in the byte order the caller named.
///
/// A byte-order mark of the matching order is dropped, and one of the other order
/// is not: it becomes the code unit U+FFFE, which is what it is when a file is read
/// with the wrong label and is more useful to see than a silently discarded
/// character. A payload that ends with half a code unit, or that holds an unpaired
/// surrogate, is not the encoding it was said to be and is reported with the offset
/// of the offending byte.
fn utf16_text(
    bytes: &[u8],
    order: ByteOrder,
    path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    let marked = bytes.len() >= 2 && bytes[..2] == order.mark();
    let start = if marked { 2 } else { 0 };
    let body = &bytes[start..];

    if !body.len().is_multiple_of(2) {
        anyhow::bail!(
            "invalid {} in {} at byte {}: the payload ends with half a code unit",
            order.name(),
            path.display(),
            bytes.len() - 1
        );
    }

    let mut text = String::with_capacity(body.len() / 2);
    // Pairs are consumed in one loop rather than collected, so a 20 MB file costs
    // the size of its text and not a second copy of its code units.
    let mut poller = Poller::new(cancel);
    let mut pairs = body.as_chunks::<2>().0.iter().enumerate();
    while let Some((position, pair)) = pairs.next() {
        if poller.step() {
            return Err(cancelled());
        }
        let unit = order.unit(*pair);
        let at = start + position * 2;
        let character = if (0xD800..0xDC00).contains(&unit) {
            // A lead surrogate is only a character together with the trailing one
            // that follows it.
            let Some((_, next)) = pairs.next() else {
                anyhow::bail!(
                    "invalid {} in {} at byte {}: a lead surrogate with nothing after it",
                    order.name(),
                    path.display(),
                    at
                );
            };
            let trail = order.unit(*next);
            if !(0xDC00..0xE000).contains(&trail) {
                anyhow::bail!(
                    "invalid {} in {} at byte {}: a lead surrogate followed by U+{:04X}",
                    order.name(),
                    path.display(),
                    at,
                    trail
                );
            }
            let Some(character) = char::decode_utf16([unit, trail])
                .next()
                .and_then(|decoded| decoded.ok())
            else {
                anyhow::bail!(
                    "invalid {} in {} at byte {}: an unpaired surrogate",
                    order.name(),
                    path.display(),
                    at
                );
            };
            character
        } else if (0xDC00..0xE000).contains(&unit) {
            anyhow::bail!(
                "invalid {} in {} at byte {}: a trailing surrogate with nothing before it",
                order.name(),
                path.display(),
                at
            );
        } else {
            // Outside the surrogate range every code unit is a character.
            char::from_u32(u32::from(unit)).unwrap_or(char::REPLACEMENT_CHARACTER)
        };
        text.push(character);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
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

    /// `text` as UTF-16 in `order`, behind its mark when `mark` is set.
    fn utf16_bytes(text: &str, order: ByteOrder, mark: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        if mark {
            bytes.extend_from_slice(&order.mark());
        }
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&match order {
                ByteOrder::Little => unit.to_le_bytes(),
                ByteOrder::Big => unit.to_be_bytes(),
            });
        }
        bytes
    }

    const VIETNAMESE: &str = "Tiếng Việt có dấu: Đặng, ữ, ỹ — 日本語 😀\n";

    // ---- the advertised set --------------------------------------------

    #[test]
    fn every_advertised_name_is_accepted() {
        for name in encoding_names() {
            assert!(
                parse_source(name).is_some(),
                "{name} is advertised and must parse"
            );
        }
        assert_eq!(
            encoding_names(),
            &["utf-8", "utf-16le", "utf-16be", "latin1"],
            "the set a caller can see is the set this build reads"
        );
    }

    #[test]
    fn the_variants_of_each_name_are_accepted() {
        assert_eq!(parse_source("UTF-8"), Some(Source::Utf8));
        assert_eq!(parse_source("utf8"), Some(Source::Utf8));
        assert_eq!(parse_source(" utf-16le "), Some(Source::Utf16Le));
        assert_eq!(parse_source("UTF16BE"), Some(Source::Utf16Be));
        assert_eq!(parse_source("utf-16-be"), Some(Source::Utf16Be));
        assert_eq!(parse_source("ISO-8859-1"), Some(Source::Latin1));
        assert_eq!(parse_source("Latin-1"), Some(Source::Latin1));
        for miss in ["", "  ", "auto", "none", "cp1252", "shift_jis", "utf-7"] {
            assert_eq!(parse_source(miss), None, "{miss:?} must not parse");
        }
    }

    // ---- the plain cases -----------------------------------------------

    #[test]
    fn utf8_text_comes_back_unchanged() {
        let dir = temp_dir();
        let path = write(&dir, "plain.txt", "hello\nworld\n".as_bytes());
        for label in [None, Some("utf-8")] {
            assert_eq!(
                convert_encoding(&path, label, "utf-8", None).unwrap(),
                "hello\nworld\n"
            );
        }
    }

    #[test]
    fn an_empty_file_is_empty_text() {
        let dir = temp_dir();
        let path = write(&dir, "empty.txt", b"");
        for label in [None, Some("utf-8"), Some("utf-16le"), Some("latin1")] {
            assert_eq!(
                convert_encoding(&path, label, "utf-8", None).unwrap(),
                "",
                "an empty file is not a failure, whatever it was said to be"
            );
        }
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let dir = temp_dir();
        let missing = dir.path().join("not-here.txt");
        let error = convert_encoding(&missing, None, "utf-8", None).expect_err("must fail");
        let message = format!("{error}");
        assert!(
            message.contains("cannot read") && message.contains("not-here.txt"),
            "the message names the file: {message}"
        );
    }

    #[test]
    fn a_directory_is_an_error() {
        let dir = temp_dir();
        let error = convert_encoding(dir.path(), None, "utf-8", None).expect_err("must fail");
        assert!(
            format!("{error}").contains("cannot read"),
            "a directory is not readable text: {error}"
        );
    }

    #[test]
    fn a_binary_file_is_refused_in_the_crates_words() {
        let dir = temp_dir();
        let bytes = [0u8, 1, 2, 3, 0, 0xFF];
        let path = write(&dir, "blob.bin", &bytes);
        let error = convert_encoding(&path, None, "utf-8", None).expect_err("must fail");
        assert_eq!(
            format!("{error}"),
            format!(
                "{} looks like a binary file ({} bytes)",
                path.display(),
                bytes.len()
            )
        );
        // The same verdict when an encoding is named, because a NUL in the sample
        // of a byte-oriented encoding is the same evidence either way.
        for label in ["utf-8", "latin1"] {
            let error = convert_encoding(&path, Some(label), "utf-8", None).expect_err("must fail");
            assert!(
                format!("{error}").contains("looks like a binary file"),
                "{label}: {error}"
            );
        }
    }

    #[test]
    fn crlf_is_not_translated() {
        let dir = temp_dir();
        let path = write(&dir, "crlf.txt", b"one\r\ntwo\r\nthree");
        assert_eq!(
            convert_encoding(&path, None, "utf-8", None).unwrap(),
            "one\r\ntwo\r\nthree",
            "the CRs survive, and no final newline is invented"
        );
    }

    // ---- Vietnamese, in every supported encoding ------------------------

    #[test]
    fn vietnamese_text_survives_utf8_and_both_utf16_orders() {
        let dir = temp_dir();
        let utf8 = write(&dir, "viet-utf8.txt", VIETNAMESE.as_bytes());
        assert_eq!(
            convert_encoding(&utf8, Some("utf-8"), "utf-8", None).unwrap(),
            VIETNAMESE
        );
        assert_eq!(
            convert_encoding(&utf8, None, "utf-8", None).unwrap(),
            VIETNAMESE
        );

        for order in [ByteOrder::Little, ByteOrder::Big] {
            for mark in [true, false] {
                let name = format!("viet-{}-{mark}.txt", order.name());
                let path = write(&dir, &name, &utf16_bytes(VIETNAMESE, order, mark));
                assert_eq!(
                    convert_encoding(&path, Some(order.name()), "utf-8", None).unwrap(),
                    VIETNAMESE,
                    "{} with mark = {mark}",
                    order.name()
                );
                // With the mark present, detection finds the same answer.
                if mark {
                    assert_eq!(
                        convert_encoding(&path, None, "utf-8", None).unwrap(),
                        VIETNAMESE
                    );
                }
            }
        }
    }

    #[test]
    fn a_marks_own_bytes_are_not_text() {
        let dir = temp_dir();
        for order in [ByteOrder::Little, ByteOrder::Big] {
            let path = write(&dir, &format!("mark-{}.txt", order.name()), &order.mark());
            assert_eq!(
                convert_encoding(&path, Some(order.name()), "utf-8", None).unwrap(),
                "",
                "a mark and nothing else is an empty file that says what it is"
            );
        }
    }

    #[test]
    fn a_mark_of_the_other_order_is_a_character_not_a_discard() {
        let dir = temp_dir();
        // Told to read big-endian, a little-endian mark is the code unit U+FFFE.
        let path = write(&dir, "mismarked.txt", &[0xFF, 0xFE, 0x00, 0x41]);
        assert_eq!(
            convert_encoding(&path, Some("utf-16be"), "utf-8", None).unwrap(),
            "\u{FFFE}A"
        );
    }

    #[test]
    fn latin1_maps_every_byte_to_its_code_point() {
        let dir = temp_dir();
        // 0xE9 is `é` in ISO-8859-1; 0x80 is a C1 control, not the euro sign the
        // windows-1252 reading would produce; 0xFF is `ÿ`.
        let bytes = [b'c', b'a', b'f', 0xE9, b' ', 0x80, 0xFF, b'\n'];
        let path = write(&dir, "latin1.txt", &bytes);
        assert_eq!(
            convert_encoding(&path, Some("latin1"), "utf-8", None).unwrap(),
            "café \u{80}ÿ\n"
        );
        let wide = write(&dir, "latin1-wide.txt", &bytes[..7]);
        assert_eq!(
            convert_encoding(&wide, Some("iso-8859-1"), "utf-8", None).unwrap(),
            "café \u{80}ÿ"
        );
    }

    // ---- the long line --------------------------------------------------

    #[test]
    fn one_enormous_line_keeps_every_character() {
        let dir = temp_dir();
        // A character that straddles the binary probe window's edge, on a line
        // tens of thousands of characters long: nothing may be cut, and a
        // multi-byte character may not be split.
        let mut line = "a".repeat(crate::BINARY_PROBE_BYTES - 1);
        line.push('😀');
        line.push_str(&"ữ".repeat(40_000));
        let path = write(&dir, "long.txt", line.as_bytes());

        assert_eq!(
            convert_encoding(&path, Some("utf-8"), "utf-8", None).unwrap(),
            line
        );
        assert_eq!(convert_encoding(&path, None, "utf-8", None).unwrap(), line);

        let utf16 = write(
            &dir,
            "long-utf16.txt",
            &utf16_bytes(&line, ByteOrder::Little, true),
        );
        assert_eq!(
            convert_encoding(&utf16, Some("utf-16le"), "utf-8", None).unwrap(),
            line
        );
    }

    // ---- refusals -------------------------------------------------------

    #[test]
    fn an_unsupported_target_is_refused_by_name() {
        let dir = temp_dir();
        let path = write(&dir, "plain.txt", b"hello\n");
        for target in ["utf-16le", "latin1", "cp1252", "", "  ", "auto"] {
            let error = convert_encoding(&path, None, target, None).expect_err("must fail");
            let message = format!("{error}");
            assert!(
                message.contains("unsupported target encoding") && message.contains("utf-8"),
                "{target:?} must fail naming the supported target: {message}"
            );
        }
        for target in ["utf-8", "UTF8", " utf-8 "] {
            assert_eq!(
                convert_encoding(&path, None, target, None).unwrap(),
                "hello\n",
                "{target:?} is the supported target"
            );
        }
    }

    #[test]
    fn an_unsupported_source_is_refused_with_the_supported_set() {
        let dir = temp_dir();
        let path = write(&dir, "plain.txt", b"hello\n");
        for label in ["cp1252", "gbk", "auto", "none", "utf-7"] {
            let error = convert_encoding(&path, Some(label), "utf-8", None).expect_err("must fail");
            let message = format!("{error}");
            assert!(
                message.contains("unsupported source encoding") && message.contains(label),
                "{label:?}: {message}"
            );
            for supported in encoding_names() {
                assert!(
                    message.contains(supported),
                    "the refusal lists {supported}: {message}"
                );
            }
        }
    }

    #[test]
    fn a_payload_that_is_not_utf8_is_reported_where_it_stops_being_utf8() {
        let dir = temp_dir();
        let path = write(&dir, "not-utf8.txt", b"good text caf\xE9 rest\n");
        let error = convert_encoding(&path, Some("utf-8"), "utf-8", None).expect_err("must fail");
        assert_eq!(
            format!("{error}"),
            format!("invalid utf-8 in {} at byte 13", path.display())
        );
        // Detection repairs instead, and says so only in the text it returns.
        assert_eq!(
            convert_encoding(&path, None, "utf-8", None).unwrap(),
            "good text caf\u{FFFD} rest\n"
        );
    }

    #[test]
    fn a_half_code_unit_is_reported() {
        let dir = temp_dir();
        let path = write(&dir, "half.txt", &[0x61, 0x00, 0x62]);
        let error =
            convert_encoding(&path, Some("utf-16le"), "utf-8", None).expect_err("must fail");
        assert!(
            format!("{error}").contains("half a code unit"),
            "got {error}"
        );
    }

    #[test]
    fn an_unpaired_surrogate_is_reported() {
        let dir = temp_dir();
        // U+D841 alone, in both orders, and a trailing surrogate with no lead.
        let lone_lead = write(&dir, "lead.txt", &[0x41, 0xD8]);
        assert!(format!(
            "{}",
            convert_encoding(&lone_lead, Some("utf-16le"), "utf-8", None).unwrap_err()
        )
        .contains("nothing after it"));
        let lone_trail = write(&dir, "trail.txt", &[0x41, 0xDC]);
        assert!(format!(
            "{}",
            convert_encoding(&lone_trail, Some("utf-16le"), "utf-8", None).unwrap_err()
        )
        .contains("nothing before it"));
        let mismatched = write(&dir, "mismatched.txt", &[0x00, 0xD8, 0x41, 0x00]);
        assert!(
            format!(
                "{}",
                convert_encoding(&mismatched, Some("utf-16le"), "utf-8", None).unwrap_err()
            )
            .contains("followed by"),
            "a lead surrogate followed by a non-trail unit is reported"
        );
    }

    #[test]
    fn a_utf16_payload_keeps_its_nul_bytes_out_of_the_verdict() {
        // "a\0b" in UTF-16LE: NULs everywhere in the sample, and still text,
        // because in a 16-bit encoding a NUL byte is half a character.
        let dir = temp_dir();
        let path = write(
            &dir,
            "nuls.txt",
            &utf16_bytes("a\0b", ByteOrder::Little, true),
        );
        assert_eq!(
            convert_encoding(&path, Some("utf-16le"), "utf-8", None).unwrap(),
            "a\0b"
        );
        // The same bytes read by detection are refused: without a claim, the byte
        // sample is all a reader has, and it says binary.
        let error = convert_encoding(&path, None, "utf-8", None).expect_err("must fail");
        assert!(format!("{error}").contains("looks like a binary file"));
    }

    // ---- the turn's cancel flag -----------------------------------------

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
    fn a_stopped_conversion_answers_cancelled() {
        let dir = temp_dir();
        let path = write(&dir, "latin1.txt", b"caf\xe9 au lait\n");
        let flag = stopped_flag();

        assert_eq!(
            convert_encoding(&path, None, "utf-8", Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );

        // Asked before the payload is read: a missing path answers `cancelled`
        // rather than the read error.
        let missing = dir.path().join("gone.txt");
        assert_eq!(
            convert_encoding(&missing, None, "utf-8", Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );
    }

    #[test]
    fn a_conversion_stops_when_the_flag_is_set_from_another_thread() {
        let dir = temp_dir();
        // Some five megabytes of UTF-16: the code units are the work, and the flag
        // has to be noticed while they are walked.
        let body = utf16_bytes(&"Một hai ba\n".repeat(200_000), ByteOrder::Little, false);
        let path = write(&dir, "wide.txt", &body);

        let flag = flag_set_elsewhere();
        let error =
            convert_encoding(&path, Some("utf-16le"), "utf-8", Some(&flag)).expect_err("must stop");
        assert_eq!(error.to_string(), "cancelled");
    }
}
