//! Line ranges out of one file.
//!
//! A request names lines by their one-based number. The file is read and decoded
//! once, and every range in the request is then cut out of that one text, so a
//! caller asking for five ranges pays for one read, and no range boundary can
//! land inside a character: the text is already text, and lines are split on
//! `\n` and nowhere else.
//!
//! That one read also carries the binary verdict. A payload whose sample is
//! binary is refused here, in the wording the rest of the crate uses, so a caller
//! that wants ranges does not have to read the file a second time just to learn
//! that it is not text.

use std::path::Path;

use anyhow::Result;

use crate::cache::read_file_verified;
use crate::decode::decode;
use crate::text::lines_of;

/// How many lines of context a bare `file:line` spec pulls in on each side.
const CONTEXT_LINES: usize = 10;

/// How many lines a `file:start-` spec reads, counted from the start it names.
const OPEN_END_LINES: usize = 50;

/// One range as a caller asked for it. `start` is one-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeRequest {
    /// First line of the range, one-based.
    pub start: usize,
    /// Last line of the range, inclusive; `None` means to the end of the file.
    pub end: Option<usize>,
}

/// One range as the file resolved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineChunk {
    /// First line actually covered, lifted to at least one.
    pub start: usize,
    /// Last line actually covered, clamped to the file's own last line.
    pub end: usize,
    /// Lines in the file, counting a final line without a terminator.
    pub total: usize,
    /// Whether the requested start lies past the last line of the file.
    pub past_eof: bool,
    /// The covered lines in file order, with their carriage returns dropped. A
    /// chunk whose start is past the end covers nothing, so this is empty.
    pub lines: Vec<String>,
}

/// Read the requested ranges of a file.
///
/// Each request is resolved against the file the same way: the start is lifted to
/// at least one, the end defaults to the file's last line and is clamped to it,
/// and a pair whose end sits before its start collapses to the one line at its
/// start rather than reading nothing — which is what a caller-built reversed pair
/// means, and what the spec grammar already guarantees for a parsed one.
///
/// A start past the last line is reported with `past_eof` and no lines, and its
/// `end` keeps the resolved start, because no line it named exists to clamp to.
///
/// Chunks come back in the order they were asked for, duplicates included. A file
/// that cannot be read is an error of the shape `<path>: <cause>`, ready for a
/// caller to prefix with its own tool name.
///
/// A payload whose sample is binary is refused as
/// `<path> looks like a binary file (<n> bytes)`, before any range is resolved, so
/// one read answers both "what do these lines say" and "is this text at all".
/// Everything else about the bytes is the decoder's business: a payload that is
/// not valid UTF-8 is repaired rather than refused, and a payload behind a UTF-16
/// byte-order mark is its text.
pub fn read_lines(path: &Path, ranges: &[RangeRequest]) -> Result<Vec<LineChunk>> {
    if ranges.is_empty() {
        // Nothing was asked for, so nothing needs reading — and a missing file
        // stays the caller's business until a range actually names it.
        return Ok(Vec::new());
    }
    let bytes =
        read_file_verified(path).map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))?;
    let decoded = decode(&bytes);
    // The verdict comes with the decode that was needed anyway, so a caller does
    // not have to read the file again to learn that it is not text.
    if decoded.is_binary {
        anyhow::bail!(
            "{} looks like a binary file ({} bytes)",
            path.display(),
            bytes.len()
        );
    }
    let lines: Vec<&str> = lines_of(&decoded.text).collect();
    let total = lines.len();
    Ok(ranges
        .iter()
        .map(|request| cut(request, &lines, total))
        .collect())
}

/// One request resolved against the file's own lines.
fn cut(request: &RangeRequest, lines: &[&str], total: usize) -> LineChunk {
    let start = request.start.max(1);
    let end = request.end.unwrap_or(total).min(total).max(start);
    let past_eof = start > total;
    let covered = if past_eof {
        Vec::new()
    } else {
        lines[start - 1..end]
            .iter()
            .map(|line| (*line).to_owned())
            .collect()
    };
    LineChunk {
        start,
        end,
        total,
        past_eof,
        lines: covered,
    }
}

/// Parse a `file:start-end` spec into a range.
///
/// The grammar, which is the specification for what a range means:
///
/// - `start-end`: lines `start` to `end`, with `start` lifted to at least one and
///   an `end` below `start` lifted to `start`;
/// - `start-`: `OPEN_END_LINES` lines from `start`;
/// - `line`: `CONTEXT_LINES` lines each side of `line`, with the start lifted to
///   at least one.
///
/// The spec is split at its *last* colon, so a Windows path keeps its drive colon
/// (`C:/x/y.rs:10-20` gives `C:/x/y.rs` and lines 10 to 20). Only the range half
/// is checked here: the path half has to be non-empty, and is otherwise the
/// caller's business, because the caller is what resolves it against a working
/// directory.
///
/// Anything else is reported as
/// `invalid spec '<raw>' (expected file:start-end or file:line)`.
pub fn parse_range_spec(spec: &str) -> Result<RangeRequest> {
    parse_spec_parts(spec)
        .map(|(_, start, end)| RangeRequest {
            start,
            end: Some(end),
        })
        .ok_or_else(|| {
            anyhow::anyhow!("invalid spec '{spec}' (expected file:start-end or file:line)")
        })
}

/// The spec split into `(path part, start, end)`, or `None` when it does not
/// parse. The path half is only required to be non-empty.
fn parse_spec_parts(spec: &str) -> Option<(&str, usize, usize)> {
    let colon = spec.rfind(':')?;
    let (file, tail) = (&spec[..colon], &spec[colon + 1..]);
    if file.is_empty() || tail.is_empty() {
        return None;
    }

    match tail.split_once('-') {
        Some((from, to)) => {
            let start = count(from)?.max(1);
            let end = if to.trim().is_empty() {
                start.saturating_add(OPEN_END_LINES)
            } else {
                count(to)?.max(start)
            };
            Some((file, start, end))
        }
        None => {
            let line = count(tail)?.max(1);
            Some((
                file,
                line.saturating_sub(CONTEXT_LINES).max(1),
                line.saturating_add(CONTEXT_LINES),
            ))
        }
    }
}

/// One number of a spec, with the spaces a caller may have left around it
/// removed.
fn count(text: &str) -> Option<usize> {
    text.trim().parse::<usize>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn range(start: usize, end: Option<usize>) -> RangeRequest {
        RangeRequest { start, end }
    }

    fn write(dir: &TempDir, name: &str, contents: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, contents).expect("write the fixture");
        path
    }

    /// The single chunk one request has to produce.
    fn read_one(path: &Path, request: RangeRequest) -> LineChunk {
        let mut chunks = read_lines(path, &[request]).expect("read the range");
        assert_eq!(chunks.len(), 1, "one request gives one chunk");
        chunks.remove(0)
    }

    #[test]
    fn a_range_is_the_lines_it_names() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "normal.txt", b"one\ntwo\nthree\nfour\n");

        let chunk = read_one(&path, range(2, Some(3)));
        assert_eq!(chunk.start, 2);
        assert_eq!(chunk.end, 3);
        assert_eq!(chunk.total, 4);
        assert!(!chunk.past_eof);
        assert_eq!(chunk.lines, vec!["two".to_string(), "three".to_string()]);
    }

    #[test]
    fn an_empty_file_is_past_the_end_whatever_was_asked_for() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "empty.txt", b"");

        for request in [range(1, Some(5)), range(1, None)] {
            let chunk = read_one(&path, request);
            assert_eq!(chunk.total, 0);
            assert!(chunk.past_eof);
            assert_eq!(chunk.start, 1);
            assert!(chunk.lines.is_empty());
        }
    }

    #[test]
    fn a_file_of_one_newline_is_one_empty_line() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "blank.txt", b"\n");

        let chunk = read_one(&path, range(1, Some(1)));
        assert_eq!(chunk.total, 1, "one empty line, not zero and not two");
        assert!(!chunk.past_eof);
        assert_eq!(chunk.lines, vec![String::new()]);
    }

    #[test]
    fn a_last_line_without_a_newline_is_still_a_line() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "unterminated.txt", b"alpha\nbeta\ngamma");

        let chunk = read_one(&path, range(1, None));
        assert_eq!(chunk.total, 3);
        assert_eq!(chunk.start, 1);
        assert_eq!(chunk.end, 3);
        assert_eq!(
            chunk.lines,
            vec!["alpha".to_string(), "beta".to_string(), "gamma".to_string()]
        );
    }

    #[test]
    fn carriage_returns_are_dropped_from_the_lines() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "crlf.txt", b"one\r\ntwo\r\nthree\r\n");

        let chunk = read_one(&path, range(1, Some(3)));
        assert_eq!(chunk.total, 3);
        assert_eq!(
            chunk.lines,
            vec!["one".to_string(), "two".to_string(), "three".to_string()]
        );

        let doubled = write(&dir, "crlf-double.txt", b"one\r\r\ntwo");
        let chunk = read_one(&doubled, range(1, Some(2)));
        assert_eq!(chunk.lines, vec!["one".to_string(), "two".to_string()]);
    }

    #[test]
    fn a_line_wider_than_a_block_is_read_whole() {
        let dir = TempDir::new().expect("temporary directory");
        let tail = "đuôi tiếng Việt — không bị cắt";
        let huge = format!("{}{tail}", "a".repeat(200_000));
        let path = write(&dir, "huge.txt", format!("{huge}\nsecond\n").as_bytes());

        let chunk = read_one(&path, range(1, Some(1)));
        assert_eq!(chunk.total, 2);
        assert_eq!(chunk.lines.len(), 1);
        assert_eq!(chunk.lines[0], huge);
        assert!(chunk.lines[0].ends_with(tail), "nothing was cut");
    }

    #[test]
    fn wide_characters_are_never_split() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(
            &dir,
            "viet.txt",
            "dòng một\nDòng hai: Tiếng Việt có dấu\ndòng ba — ổn định\n".as_bytes(),
        );

        let chunk = read_one(&path, range(2, Some(2)));
        assert_eq!(chunk.total, 3);
        assert_eq!(chunk.lines, vec!["Dòng hai: Tiếng Việt có dấu".to_string()]);

        let chunk = read_one(&path, range(3, Some(3)));
        assert_eq!(chunk.lines, vec!["dòng ba — ổn định".to_string()]);
    }

    #[test]
    fn a_missing_file_is_an_error_that_names_it() {
        let dir = TempDir::new().expect("temporary directory");
        let path = dir.path().join("nope.txt");

        let error = read_lines(&path, &[range(1, Some(2))]).expect_err("a missing file must fail");
        let message = format!("{error}");
        assert!(
            message.contains("nope.txt"),
            "names the path, got {message:?}"
        );

        // And no ranges means no read, so no error either.
        assert!(read_lines(&path, &[])
            .expect("nothing asked for")
            .is_empty());
    }

    #[test]
    fn a_payload_that_is_not_utf8_is_decoded_rather_than_refused() {
        let dir = TempDir::new().expect("temporary directory");
        // Single-byte text: the decoder repairs the accent and the reader hands
        // both lines back. Only a binary sample is a refusal.
        let path = write(&dir, "latin1.txt", b"caf\xe9 au lait\nplain ascii\n");

        let chunk = read_one(&path, range(1, Some(2)));
        assert_eq!(chunk.total, 2);
        assert_eq!(
            chunk.lines,
            vec!["caf\u{fffd} au lait".to_string(), "plain ascii".to_string()]
        );
    }

    #[test]
    fn a_binary_payload_is_refused_by_the_range_reader() {
        let dir = TempDir::new().expect("temporary directory");
        // A NUL in the sample: the crate's binary verdict, in the wording every
        // other reader uses.
        let body = b"\x00\x01\xff\xfe\nplain ascii\n";
        let path = write(&dir, "blob.bin", body);

        let error = read_lines(&path, &[range(1, Some(2))]).expect_err("binary must fail");
        assert_eq!(
            format!("{error}"),
            format!(
                "{} looks like a binary file ({} bytes)",
                path.display(),
                body.len()
            )
        );

        // The refusal comes before any range is resolved, so even a range that
        // would have covered nothing is not answered.
        assert!(read_lines(&path, &[range(90, Some(99))]).is_err());
    }

    #[test]
    fn a_marked_utf16_file_reads_its_ranges_as_text() {
        let dir = TempDir::new().expect("temporary directory");
        let mut body = vec![0xFF, 0xFE];
        for unit in "Một\nHai\nBa\nBốn\n".encode_utf16() {
            body.extend_from_slice(&unit.to_le_bytes());
        }
        let path = write(&dir, "utf16.txt", &body);

        // Half of this file's bytes are NULs and it is still text: the mark
        // decides, so its ranges are its decoded lines.
        let chunk = read_one(&path, range(2, Some(3)));
        assert_eq!(chunk.total, 4, "the text's own line count");
        assert!(!chunk.past_eof);
        assert_eq!(chunk.lines, vec!["Hai".to_string(), "Ba".to_string()]);

        let chunk = read_one(&path, range(1, None));
        assert_eq!(
            chunk.lines,
            vec![
                "Một".to_string(),
                "Hai".to_string(),
                "Ba".to_string(),
                "Bốn".to_string()
            ]
        );
    }

    #[test]
    fn a_range_past_the_end_covers_nothing() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "short.txt", b"only\n");

        let chunk = read_one(&path, range(100, Some(120)));
        assert_eq!(chunk.total, 1);
        assert!(chunk.past_eof);
        assert!(chunk.lines.is_empty());
        // Nothing was covered, so the end keeps the start it was given.
        assert_eq!(chunk.start, 100);
        assert_eq!(chunk.end, 100);
    }

    #[test]
    fn a_single_line_and_a_reversed_pair_both_read_one_line() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "lines.txt", b"1\n2\n3\n4\n5\n");

        let chunk = read_one(&path, range(4, Some(4)));
        assert_eq!((chunk.start, chunk.end), (4, 4));
        assert_eq!(chunk.lines, vec!["4".to_string()]);

        // A reversed pair collapses to the line at its start.
        let chunk = read_one(&path, range(3, Some(1)));
        assert_eq!((chunk.start, chunk.end), (3, 3));
        assert_eq!(chunk.lines, vec!["3".to_string()]);

        // Zero is lifted to the first line.
        let chunk = read_one(&path, range(0, Some(1)));
        assert_eq!(chunk.start, 1);
        assert_eq!(chunk.lines, vec!["1".to_string()]);
    }

    #[test]
    fn several_ranges_keep_their_order_and_share_one_read() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "many.txt", b"l1\nl2\nl3\nl4\nl5\n");

        let chunks = read_lines(
            &path,
            &[
                range(5, Some(5)),
                range(1, Some(2)),
                range(9, None),
                range(2, Some(2)),
            ],
        )
        .expect("read the ranges");
        assert_eq!(chunks.len(), 4);
        assert_eq!(chunks[0].lines, vec!["l5".to_string()]);
        assert_eq!(chunks[1].lines, vec!["l1".to_string(), "l2".to_string()]);
        assert!(chunks[2].past_eof);
        assert!(chunks[2].lines.is_empty());
        assert_eq!(chunks[3].lines, vec!["l2".to_string()]);
        for chunk in &chunks {
            assert_eq!(chunk.total, 5, "every chunk sees the same file");
        }
    }

    #[test]
    fn an_open_end_reads_to_the_last_line_of_the_file() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "open.txt", b"a\nb\nc\nd\n");

        let chunk = read_one(&path, range(3, None));
        assert_eq!(chunk.start, 3);
        assert_eq!(chunk.end, 4, "the end is the file's last line");
        assert_eq!(chunk.lines, vec!["c".to_string(), "d".to_string()]);
    }

    #[test]
    fn the_spec_grammar_resolves_each_form() {
        assert_eq!(
            parse_range_spec("file.rs:10-20").expect("a valid spec"),
            range(10, Some(20))
        );
        // An open end reads fifty lines from the start.
        assert_eq!(
            parse_range_spec("file.rs:10-").expect("a valid spec"),
            range(10, Some(60))
        );
        // A bare line is ten lines each side.
        assert_eq!(
            parse_range_spec("file.rs:20").expect("a valid spec"),
            range(10, Some(30))
        );
        // Near the top the start is lifted to the first line.
        assert_eq!(
            parse_range_spec("file.rs:3").expect("a valid spec"),
            range(1, Some(13))
        );
        // The start is lifted to one, the end to the start.
        assert_eq!(
            parse_range_spec("file.rs:0-5").expect("a valid spec"),
            range(1, Some(5))
        );
        assert_eq!(
            parse_range_spec("file.rs:20-10").expect("a valid spec"),
            range(20, Some(20))
        );
        // Spaces around the numbers are tolerated.
        assert_eq!(
            parse_range_spec("file.rs: 7 - 9 ").expect("a valid spec"),
            range(7, Some(9))
        );
        assert_eq!(
            parse_range_spec("dir with spaces/f.rs:1-2").expect("a valid spec"),
            range(1, Some(2))
        );
    }

    #[test]
    fn the_spec_splits_at_its_last_colon() {
        let (file, start, end) = parse_spec_parts("C:/x/y.rs:10-20").expect("a valid spec");
        assert_eq!(file, "C:/x/y.rs");
        assert_eq!((start, end), (10, 20));

        // A real path carries a colon of its own, and still parses.
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "drive.txt", b"a\nb\nc\n");
        let spec = format!("{}:2-3", path.display());
        let (parsed, start, end) = parse_spec_parts(&spec).expect("a valid spec");
        assert_eq!(parsed, path.display().to_string());
        assert_eq!((start, end), (2, 3));

        // And the range it names reads the file it names.
        let chunk = read_one(&path, parse_range_spec(&spec).expect("a valid spec"));
        assert_eq!(chunk.lines, vec!["b".to_string(), "c".to_string()]);
    }

    #[test]
    fn anything_else_is_rejected_with_the_same_text() {
        for raw in [
            "",
            "file.rs",
            ":10-20",
            "file.rs:",
            "file.rs:a-b",
            "file.rs:10-20x",
            "file.rs:-",
            "file.rs:ten",
            "file.rs:1..2",
            "file.rs:10-20-30",
        ] {
            let error = parse_range_spec(raw).expect_err("a malformed spec must fail");
            assert_eq!(
                format!("{error}"),
                format!("invalid spec '{raw}' (expected file:start-end or file:line)")
            );
        }
    }
}
