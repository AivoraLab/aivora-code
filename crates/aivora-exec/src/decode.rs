//! Turning a payload of bytes into text.
//!
//! [`decode`] answers with three things: the text, how many byte runs it had to
//! repair, and whether the payload's sample looks binary. Four rules are tried
//! in order and the first that applies decides:
//!
//! 1. no bytes at all: empty text, nothing repaired, not binary;
//! 2. a payload that is already valid UTF-8: handed back byte for byte, with a
//!    UTF-8 byte-order mark kept, because a caller may want to know it was
//!    there;
//! 3. a payload that opens with a UTF-16 byte-order mark: the body behind it is
//!    decoded with the byte order the mark names, provided the body is well
//!    formed and holds no NUL character. A mark on its own is empty text; a
//!    binary blob that happens to begin with a mark's two bytes is not text,
//!    and falls through to rule 4;
//! 4. anything else: lossy UTF-8, one U+FFFD for each byte run that is not a
//!    character, and the number of repairs reported.
//!
//! # Decoding instead of refusing
//!
//! Refusing every payload that is not valid UTF-8 turns a legacy single-byte
//! text file into an unreadable one, which is a worse answer than the text with
//! a replacement character in it. So rule 4 repairs rather than fails, and it is
//! the caller that decides what a repair count of ten means for its reader. What
//! a caller cannot paper over is a binary blob: there is no repair that makes an
//! executable into text, so that verdict is reported separately and is the one a
//! caller should refuse on.
//!
//! # One window for "looks binary"
//!
//! The sample is the same [`BINARY_PROBE_BYTES`] window the cache stores by and
//! the tools refuse by, so no two readers in the workspace can disagree about
//! which payloads are binary. `is_binary` is that sample test applied to the
//! payload, with one exception: a body a byte-order mark identified and that
//! decoded cleanly is text whatever its NUL bytes are, because that is simply
//! how UTF-16 stores its characters. Without the exception every UTF-16 file
//! would be reported binary and never readable.
//!
//! The consequence worth stating: a payload that is valid UTF-8 and holds a NUL
//! comes back verbatim *and* flagged, so a reader that refuses binary refuses
//! it. That is the same rule the whole workspace uses for binary — a NUL in the
//! first [`BINARY_PROBE_BYTES`] — rather than a second, narrower one here.

use crate::cache::BINARY_PROBE_BYTES;

/// What a payload decoded to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    /// The text the payload decoded to.
    pub text: String,
    /// How many byte runs were replaced with U+FFFD while decoding.
    pub lossy_sequences: usize,
    /// Whether the payload's sample holds a NUL byte: it looks binary.
    pub is_binary: bool,
}

/// Which byte order a byte-order mark selected.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Endianness {
    Little,
    Big,
}

/// Decode a payload to text, keeping a UTF-8 byte-order mark and repairing what
/// is not UTF-8.
///
/// `is_binary` reports the sample test described in the module documentation;
/// `lossy_sequences` counts the repairs, and is zero whenever the payload did
/// not need any.
pub fn decode(bytes: &[u8]) -> Decoded {
    if bytes.is_empty() {
        return Decoded {
            text: String::new(),
            lossy_sequences: 0,
            is_binary: false,
        };
    }

    if let Ok(verbatim) = std::str::from_utf8(bytes) {
        return Decoded {
            text: verbatim.to_owned(),
            lossy_sequences: 0,
            is_binary: sample_holds_nul(bytes),
        };
    }

    // Both UTF-16 marks are invalid UTF-8, so a payload carrying one could never
    // have been answered above: this step only sees payloads that need it.
    if let Some(text) = utf16_behind_mark(bytes) {
        return Decoded {
            text,
            lossy_sequences: 0,
            is_binary: false,
        };
    }

    let (text, lossy_sequences) = repair_text(bytes);
    Decoded {
        text,
        lossy_sequences,
        is_binary: sample_holds_nul(bytes),
    }
}

/// Whether a NUL byte sits in the first [`BINARY_PROBE_BYTES`] of the payload.
fn sample_holds_nul(bytes: &[u8]) -> bool {
    bytes.iter().take(BINARY_PROBE_BYTES).any(|byte| *byte == 0)
}

/// The body of a UTF-16 payload, or `None` when the payload carries no mark or
/// the body behind one is not text.
fn utf16_behind_mark(bytes: &[u8]) -> Option<String> {
    let (order, body) = match bytes {
        [0xFF, 0xFE, body @ ..] => (Endianness::Little, body),
        [0xFE, 0xFF, body @ ..] => (Endianness::Big, body),
        _ => return None,
    };
    utf16_text(body, order)
}

/// A UTF-16 body as text, or `None` if it is not text.
///
/// A mark already names the encoding, so an empty body is empty text rather than
/// a failure. The body is checked whole: a half code unit at the end, an
/// unpaired surrogate, or a code unit that decodes to U+0000 (the signature of a
/// binary blob behind a mark's bytes) means this is not UTF-16 text, and the
/// caller falls through to the lossy path.
fn utf16_text(body: &[u8], order: Endianness) -> Option<String> {
    if body.is_empty() {
        return Some(String::new());
    }
    let (pairs, leftover) = body.as_chunks::<2>();
    if !leftover.is_empty() {
        // Half a code unit at the end: a truncated payload, so not text.
        return None;
    }
    let units = pairs.iter().map(|pair| match order {
        Endianness::Little => u16::from_le_bytes(*pair),
        Endianness::Big => u16::from_be_bytes(*pair),
    });
    let mut text = String::with_capacity(body.len() / 2);
    for unit in char::decode_utf16(units) {
        match unit {
            Ok('\0') => return None,
            Ok(character) => text.push(character),
            Err(_) => return None,
        }
    }
    Some(text)
}

/// Lossy UTF-8, counting the repairs.
///
/// Each run of bytes that is not a character becomes one U+FFFD: an impossible
/// lead byte, an over-long or surrogate encoding, and each separate garbage byte
/// each cost one, while a character cut short by the end of the payload costs one
/// and swallows the rest of its bytes — which is what the standard library's
/// lossy conversion does, and what a reader has to match to report the same
/// number twice.
fn repair_text(bytes: &[u8]) -> (String, usize) {
    let mut text = String::with_capacity(bytes.len());
    let mut replaced = 0usize;
    for run in bytes.utf8_chunks() {
        text.push_str(run.valid());
        if !run.invalid().is_empty() {
            text.push(char::REPLACEMENT_CHARACTER);
            replaced += 1;
        }
    }
    (text, replaced)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A UTF-16 payload of `text` in `order`, optionally behind its mark.
    fn utf16_payload(text: &str, order: Endianness, mark: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        if mark {
            bytes.extend_from_slice(match order {
                Endianness::Little => &[0xFF, 0xFE],
                Endianness::Big => &[0xFE, 0xFF],
            });
        }
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&match order {
                Endianness::Little => unit.to_le_bytes(),
                Endianness::Big => unit.to_be_bytes(),
            });
        }
        bytes
    }

    #[test]
    fn no_bytes_decode_to_no_text() {
        let decoded = decode(b"");
        assert_eq!(decoded.text, "");
        assert_eq!(decoded.lossy_sequences, 0);
        assert!(!decoded.is_binary);
    }

    #[test]
    fn valid_utf8_comes_back_unchanged() {
        let text = "fn main() {\n    println!(\"hi\");\n}\n";
        let decoded = decode(text.as_bytes());
        assert_eq!(decoded.text, text);
        assert_eq!(decoded.lossy_sequences, 0);
        assert!(!decoded.is_binary);
        // Nothing is translated on the way: not the newlines, not the CRs, not
        // the missing final newline.
        let odd = "one\r\ntwo\r\nthree";
        assert_eq!(decode(odd.as_bytes()).text, odd);
    }

    #[test]
    fn a_utf8_mark_stays_in_the_text() {
        let payload = b"\xEF\xBB\xBFhello\n";
        let decoded = decode(payload);
        assert_eq!(decoded.text, "\u{FEFF}hello\n");
        assert_eq!(decoded.text.len(), payload.len());
        assert_eq!(decoded.lossy_sequences, 0);
        assert!(!decoded.is_binary);
    }

    #[test]
    fn wide_characters_survive_intact() {
        let text = "Tiếng Việt có dấu: Đặng, ữ, ỹ — 日本語 😀\n";
        let decoded = decode(text.as_bytes());
        assert_eq!(decoded.text, text);
        assert_eq!(decoded.text.chars().count(), text.chars().count());
        assert_eq!(decoded.lossy_sequences, 0);
        assert!(!decoded.is_binary);
    }

    #[test]
    fn one_enormous_line_decodes_whole() {
        let line = "x".repeat(1024 * 1024);
        let decoded = decode(line.as_bytes());
        assert_eq!(decoded.text.len(), line.len());
        assert_eq!(decoded.lossy_sequences, 0);
    }

    #[test]
    fn a_character_across_the_sample_edge_is_not_split() {
        // Whole bytes arrive at once, so the sample edge can fall in the middle
        // of a character without anything being decoded wrongly.
        let mut text = "a".repeat(BINARY_PROBE_BYTES - 2);
        text.push('😀');
        text.push('\n');
        let decoded = decode(text.as_bytes());
        assert_eq!(decoded.text, text);
        assert_eq!(decoded.text.chars().count(), BINARY_PROBE_BYTES);
        assert_eq!(decoded.lossy_sequences, 0);
    }

    #[test]
    fn a_marked_utf16_body_decodes_in_either_order() {
        let text = "Tiếng Việt 😀 日本語\r\n";
        for order in [Endianness::Little, Endianness::Big] {
            let decoded = decode(&utf16_payload(text, order, true));
            assert_eq!(decoded.text, text);
            assert_eq!(decoded.lossy_sequences, 0);
            assert!(!decoded.is_binary, "utf16 is text, not a binary blob");
        }
    }

    #[test]
    fn a_mark_decides_even_when_the_body_is_valid_utf8() {
        // `漢字` in UTF-16LE is `22 6F 57 5B`, which happens to be valid UTF-8
        // once the mark is gone. The mark is what decides.
        let payload = utf16_payload("漢字", Endianness::Little, true);
        assert!(std::str::from_utf8(&payload[2..]).is_ok());
        assert_eq!(decode(&payload).text, "漢字");
    }

    #[test]
    fn a_mark_on_its_own_is_empty_text() {
        for mark in [[0xFF, 0xFE], [0xFE, 0xFF]] {
            let decoded = decode(&mark);
            assert_eq!(decoded.text, "");
            assert_eq!(decoded.lossy_sequences, 0);
            assert!(!decoded.is_binary);
        }
    }

    #[test]
    fn a_utf16_body_with_a_nul_is_not_text() {
        // "a\0b" in UTF-16LE: the decoded NUL says this is a blob behind a
        // mark's bytes, so the mark route is abandoned and the payload is read
        // as lossy UTF-8 instead.
        let payload = [0xFF, 0xFE, 0x61, 0x00, 0x00, 0x00, 0x62, 0x00];
        let decoded = decode(&payload);
        assert!(decoded.is_binary);
        assert!(decoded.text.contains('\u{0}'));
    }

    #[test]
    fn a_broken_utf16_body_is_not_text() {
        // A half code unit behind the mark.
        let half = decode(&[0xFF, 0xFE, 0x61]);
        assert_eq!(half.text, "\u{FFFD}\u{FFFD}a");
        assert_eq!(half.lossy_sequences, 2);
        assert!(!half.is_binary);

        // U+D841 alone: an unpaired high surrogate, whose bytes hold no NUL, so
        // the payload is repaired text rather than a binary blob.
        let lone = decode(&[0xFF, 0xFE, 0x41, 0xD8]);
        assert_eq!(lone.text, "\u{FFFD}\u{FFFD}A\u{FFFD}");
        assert_eq!(lone.lossy_sequences, 3);
        assert!(!lone.is_binary);
    }

    #[test]
    fn a_long_utf16_body_has_no_window_to_fall_off() {
        // The body is checked whole, so no length of it can hide a mistake and
        // nothing is cut at a fixed probe length.
        let text = "a".repeat(64 * 1024);
        let decoded = decode(&utf16_payload(&text, Endianness::Big, true));
        assert_eq!(decoded.text, text);
        assert_eq!(decoded.lossy_sequences, 0);
    }

    #[test]
    fn each_bad_run_costs_one_replacement() {
        // "café" written in a single-byte encoding: the é is one lone 0xE9.
        let latin1 = decode(&[b'c', b'a', b'f', 0xE9]);
        assert_eq!(latin1.text, "caf\u{FFFD}");
        assert_eq!(latin1.lossy_sequences, 1);
        assert!(!latin1.is_binary, "a legacy text file is not a binary blob");

        // Two impossible bytes are two runs, hence two replacements.
        let two = decode(&[b'x', 0xFF, 0xFF, b'y']);
        assert_eq!(two.text, "x\u{FFFD}\u{FFFD}y");
        assert_eq!(two.lossy_sequences, 2);
    }

    #[test]
    fn a_truncated_tail_costs_one_replacement() {
        let three = decode(&[b'h', b'i', 0xE4, 0xB8]);
        assert_eq!(three.text, "hi\u{FFFD}");
        assert_eq!(three.lossy_sequences, 1);

        let four = decode(&[0xF0, 0x9F, 0x98]);
        assert_eq!(four.text, "\u{FFFD}");
        assert_eq!(four.lossy_sequences, 1);
    }

    #[test]
    fn a_replacement_character_already_in_the_payload_is_not_a_repair() {
        let decoded = decode("a\u{FFFD}b".as_bytes());
        assert_eq!(decoded.text, "a\u{FFFD}b");
        assert_eq!(decoded.lossy_sequences, 0);
    }

    #[test]
    fn the_sample_is_what_makes_a_payload_binary() {
        // A NUL inside the window, in a payload that is not valid UTF-8.
        let decoded = decode(&[0x00, 0xFF, b'A']);
        assert!(decoded.is_binary);
        assert_eq!(decoded.text, "\u{0}\u{FFFD}A");

        // A NUL past the window is not sampled.
        let mut late = vec![b'a'; BINARY_PROBE_BYTES];
        late.push(0x00);
        late.push(0xFF);
        let decoded = decode(&late);
        assert!(!decoded.is_binary);
        assert_eq!(decoded.lossy_sequences, 1);
    }

    #[test]
    fn valid_utf8_with_a_nul_is_flagged_as_well() {
        // The flag is the sample test, so it does not depend on whether the
        // payload needed repairing; the text is still the verbatim payload, for
        // a caller that wants it.
        let decoded = decode(b"a\x00b");
        assert_eq!(decoded.text, "a\u{0}b");
        assert_eq!(decoded.lossy_sequences, 0);
        assert!(decoded.is_binary);
    }
}
