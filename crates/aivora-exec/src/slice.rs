//! Line ranges out of one file.
//!
//! A request names lines by their one-based number. The file is read once and
//! every range in the request is then cut out of that one read, so a caller asking
//! for five ranges pays for one pass, and no range boundary can land inside a
//! character: the text is already text, and lines are split on `\n` and nowhere
//! else.
//!
//! That one pass also carries the binary verdict. A payload whose sample is binary
//! is refused here, in the wording the rest of the crate uses, so a caller that
//! wants ranges does not have to read the file a second time just to learn that it
//! is not text.
//!
//! # The file too large to remember
//!
//! A payload over [`crate::MAX_CACHED_FILE_BYTES`] is never remembered by the
//! store, and an entry a file outgrew is dropped by the store itself, so a whole
//! read of such a file can never be a hit: reading one whole buys nothing but
//! memory. Lines 10 to 20 of a 200 MB log read that way cost 200 MB of bytes and
//! then 200 MB of text, to cut a few hundred bytes of lines out of it.
//!
//! Such a file is read a block at a time instead. The decoder runs only as far as
//! the highest line the request names; past that line the blocks are counted
//! rather than decoded, which is what keeps the banner's line count the file's own
//! without ever holding the file's text. What a streamed read holds is one block
//! plus the lines the request actually names.
//!
//! Every byte is still read, because the count has to be exact: whether a range is
//! past the end of the file is a fact about its last line, and the banner is not
//! allowed to guess at it. The saving is the decoded text, not the read.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::Result;

use crate::cache::read_file_verified;
use crate::cancel;
use crate::decode::decode;
use crate::text::{
    fill_block, is_unfinished, lines_of, sample_holds_nul, starts_with_utf16_mark, BLOCK_BYTES,
};
use crate::MAX_CACHED_FILE_BYTES;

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
///
/// Which of the two reads a request takes is a decision about the file, not about
/// the answer: a file the store could hold is read whole, and one it could never
/// hold is streamed as far as the request reaches. The two paths answer with the
/// same chunks, the same clamps and the same count.
///
/// `cancel` is the turn's flag. A set flag is `cancelled` before anything is read,
/// and a streamed read polls it once a block, which is the one loop here that is
/// long enough to be worth interrupting. The whole-file read polls it at its start
/// and not inside: the read belongs to the store and the decode to the decoder, and
/// neither has a poll of its own to offer.
pub fn read_lines(
    path: &Path,
    ranges: &[RangeRequest],
    cancel: Option<&AtomicBool>,
) -> Result<Vec<LineChunk>> {
    // A stopped turn gets the crate's one short word before its file is touched.
    cancel::check(cancel)?;
    if ranges.is_empty() {
        // Nothing was asked for, so nothing needs reading — and a missing file
        // stays the caller's business until a range actually names it.
        return Ok(Vec::new());
    }
    // An open-ended range ends at the file's last line, so nothing can be dropped
    // from the read: it needs the whole file even when the file is enormous, and
    // `Span::of` says so by answering nothing for it.
    match Span::of(ranges) {
        Some(span) if beyond_the_store(path) => streamed(path, &span, ranges, cancel),
        _ => whole(path, ranges),
    }
}

/// The stretch of a file the requests can land in, one-based and inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    /// The lowest line any request may cover.
    first: usize,
    /// The highest line any request may cover.
    last: usize,
}

impl Span {
    /// The span of `ranges`, or `None` when one of them is open-ended or nothing
    /// was asked for.
    ///
    /// A start is lifted to one and a reversed pair is collapsed to its start
    /// before it is folded in, so the span covers every line a chunk can come back
    /// with rather than every line a request happens to name.
    fn of(ranges: &[RangeRequest]) -> Option<Self> {
        let mut span = Self {
            first: usize::MAX,
            last: 0,
        };
        for request in ranges {
            let start = request.start.max(1);
            let end = request.end?;
            span.first = span.first.min(start);
            span.last = span.last.max(end.max(start));
        }
        (span.last > 0).then_some(span)
    }
}

/// Whether a read of this path can only ever be a whole-file read: a regular file
/// over the store's single-file cap, which the store neither keeps nor serves, so
/// streaming it cannot cost a hit.
///
/// A pipe, a device, or a path that cannot be resolved is left to the whole-file
/// path, which is the one that knows how to read what has no length.
fn beyond_the_store(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > MAX_CACHED_FILE_BYTES as u64)
}

/// The whole file, through the store and the decoder, cut into the requested
/// ranges.
fn whole(path: &Path, ranges: &[RangeRequest]) -> Result<Vec<LineChunk>> {
    let bytes = read_file_verified(path).map_err(|error| failed(path, &error))?;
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
    Ok(chunks_of(&decoded.text, ranges))
}

/// Every requested range of an already decoded text.
fn chunks_of(text: &str, ranges: &[RangeRequest]) -> Vec<LineChunk> {
    let lines: Vec<&str> = lines_of(text).collect();
    let total = lines.len();
    ranges
        .iter()
        .map(|request| cut(request, &lines, total))
        .collect()
}

/// One request resolved against a file's own lines.
fn cut(request: &RangeRequest, lines: &[&str], total: usize) -> LineChunk {
    let (start, end, past_eof) = resolve(request, total);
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

/// One request resolved against a file of `total` lines.
///
/// The one place both reads get their chunk from, so a streamed answer and a
/// whole-file answer cannot resolve a request differently.
fn resolve(request: &RangeRequest, total: usize) -> (usize, usize, bool) {
    let start = request.start.max(1);
    let end = request.end.unwrap_or(total).min(total).max(start);
    (start, end, start > total)
}

/// The file read a block at a time, decoded only as far as the span reaches.
fn streamed(
    path: &Path,
    span: &Span,
    ranges: &[RangeRequest],
    cancel: Option<&AtomicBool>,
) -> Result<Vec<LineChunk>> {
    let mut file = File::open(path).map_err(|error| failed(path, &error))?;
    let metadata = file.metadata().map_err(|error| failed(path, &error))?;
    let mut block = vec![0u8; BLOCK_BYTES];
    let got = fill_block(&mut file, &mut block).map_err(|error| failed(path, &error))?;

    if starts_with_utf16_mark(&block[..got]) {
        // A marked file is read and decoded whole: where its lines end is a fact
        // about its whole text, and half its bytes are NULs that no byte count can
        // read a line out of. This is the one file streaming cannot help. The
        // payload grows as it is read rather than being reserved from the length the
        // directory promised, so a length that lies cannot cost an allocation up
        // front.
        let mut payload = Vec::new();
        payload.extend_from_slice(&block[..got]);
        file.read_to_end(&mut payload)
            .map_err(|error| failed(path, &error))?;
        let decoded = decode(&payload);
        if decoded.is_binary {
            anyhow::bail!(
                "{} looks like a binary file ({} bytes)",
                path.display(),
                payload.len()
            );
        }
        return Ok(chunks_of(&decoded.text, ranges));
    }
    if sample_holds_nul(&block[..got]) {
        // The sample sits inside the block that was read to start with, so the
        // verdict costs nothing extra: what is spared is the rest of a file nobody
        // may read, and the length in the message is the file's own.
        anyhow::bail!(
            "{} looks like a binary file ({} bytes)",
            path.display(),
            usize::try_from(metadata.len()).unwrap_or(usize::MAX)
        );
    }

    let scan = scan(path, &mut file, &mut block, got, span, cancel)?;
    debug_assert!(
        scan.decoded <= scan.read,
        "a stream cannot decode more than it read"
    );
    Ok(ranges
        .iter()
        .map(|request| cut_streamed(request, span.first, &scan.lines, scan.total))
        .collect())
}

/// What a streamed read kept, and what it cost.
struct Scan {
    /// The kept lines in file order, the first of them being the span's first.
    lines: Vec<String>,
    /// The file's own line count, from the terminators the stream counted.
    total: usize,
    /// Bytes taken off the disk.
    read: usize,
    /// Bytes handed to the decoder, which stops once the span's last line is done.
    decoded: usize,
}

/// Read the file to its end, decoding only while a line the span names can still
/// arrive.
fn scan(
    path: &Path,
    file: &mut File,
    block: &mut [u8],
    mut got: usize,
    span: &Span,
    cancel: Option<&AtomicBool>,
) -> Result<Scan> {
    let mut text = BlockText::new();
    let mut gather = Gather::new(span.first, span.last);
    let mut read = 0usize;
    let mut decoded = 0usize;
    while got > 0 {
        // Between one block and the next, which is as often as the work is coarse
        // enough to afford a load.
        cancel::check(cancel)?;
        read = read.saturating_add(got);
        if gather.filled() {
            gather.count(&block[..got]);
        } else {
            text.feed(&block[..got], &mut gather);
            decoded = decoded.saturating_add(got);
        }
        got = fill_block(file, block).map_err(|error| failed(path, &error))?;
    }
    // A character the file ended in the middle of is the one repair a whole-file
    // decode would report for the same tail, and a file that did not end with a
    // terminator ends in a line of its own.
    //
    // A stream that stopped decoding before the end of the file has nothing to
    // close: what it carried is a fragment of a character the raw counting has
    // already walked past, and handing that fragment over as a repair would move
    // the "does the text end with a terminator" answer off the file's last byte.
    if !gather.filled() {
        text.close(&mut gather);
    }
    gather.close();
    Ok(Scan {
        total: gather.total(read),
        lines: gather.into_kept(),
        read,
        decoded,
    })
}

/// One request resolved against the window a streamed read kept.
///
/// `first` is the number of the window's first line, and the window starts no
/// later than any requested start and ends no earlier than any requested end, so
/// the lines a chunk covers are a slice of it.
fn cut_streamed(request: &RangeRequest, first: usize, kept: &[String], total: usize) -> LineChunk {
    let (start, end, past_eof) = resolve(request, total);
    let covered = if past_eof {
        Vec::new()
    } else {
        // Clamped rather than indexed: a window that came up short answers with the
        // lines it has instead of panicking over the ones it does not.
        let from = start.saturating_sub(first).min(kept.len());
        let upto = end.saturating_sub(first).saturating_add(1).min(kept.len());
        kept.get(from..upto)
            .map_or_else(Vec::new, <[String]>::to_vec)
    };
    LineChunk {
        start,
        end,
        total,
        past_eof,
        lines: covered,
    }
}

/// The lines a streamed read keeps, and the count it keeps beside them.
///
/// Only the lines between the span's first and last are held: what comes before is
/// counted and dropped, and what comes after is only counted. A line is assembled
/// in `current` and moved into `kept` when its terminator arrives, so the text a
/// stream holds is the lines the request names rather than the file.
struct Gather {
    /// The lowest line worth keeping, one-based.
    first: usize,
    /// The highest line worth keeping.
    last: usize,
    /// The number of the line being assembled, one-based.
    next: usize,
    /// The line being assembled, while it is one worth keeping.
    current: String,
    /// Whether the line being assembled is worth keeping.
    holding: bool,
    /// The kept lines in file order, the first of them being `first`.
    kept: Vec<String>,
    /// How many terminators the text has, which its line count is made of.
    terminated: usize,
    /// Whether the last character of the text so far is a terminator.
    terminated_at_end: bool,
}

impl Gather {
    /// A gather for the lines `first` to `last`.
    fn new(first: usize, last: usize) -> Self {
        Self {
            first,
            last,
            next: 1,
            current: String::new(),
            holding: first <= 1 && last >= 1,
            kept: Vec::new(),
            terminated: 0,
            terminated_at_end: false,
        }
    }

    /// Whether the stream has closed the last line the request can name, so the
    /// decoder has nothing left to do.
    fn filled(&self) -> bool {
        self.next > self.last
    }

    /// Fold one piece of decoded text into the lines.
    fn feed(&mut self, text: &str) {
        if self.filled() {
            self.count_text(text);
            return;
        }
        let mut rest = text;
        while let Some(at) = rest.find('\n') {
            self.hold(&rest[..at]);
            self.terminate_line();
            rest = &rest[at + 1..];
        }
        self.hold(rest);
        self.note_tail(text);
    }

    /// Count a piece of text that lies past the last line worth keeping.
    fn count_text(&mut self, text: &str) {
        self.terminated = self.terminated.saturating_add(text.matches('\n').count());
        self.note_tail(text);
    }

    /// Count a block of bytes that lies past the last line worth keeping.
    ///
    /// A terminator is one byte in every encoding the decoder hands out, so the
    /// rest of the file is counted on its bytes rather than read as text.
    fn count(&mut self, block: &[u8]) {
        self.terminated = self
            .terminated
            .saturating_add(block.iter().filter(|byte| **byte == b'\n').count());
        self.terminated_at_end = block.last() == Some(&b'\n');
    }

    /// Note whether the text now ends with a terminator, which is the difference
    /// between a file whose last line is empty and one with a line after it.
    fn note_tail(&mut self, text: &str) {
        if let Some(last) = text.chars().next_back() {
            self.terminated_at_end = last == '\n';
        }
    }

    /// Keep the part of the line being assembled that arrived in this piece.
    fn hold(&mut self, text: &str) {
        if self.holding {
            self.current.push_str(text);
        }
    }

    /// Close the line being assembled and start the next one.
    fn terminate_line(&mut self) {
        self.keep_line();
        self.next = self.next.saturating_add(1);
        self.terminated = self.terminated.saturating_add(1);
        self.terminated_at_end = true;
        self.holding = self.next >= self.first && self.next <= self.last;
    }

    /// Move the line being assembled into the kept lines, with the carriage returns
    /// a CRLF left behind dropped — the trimming `lines_of` applies.
    fn keep_line(&mut self) {
        if !self.holding {
            self.current.clear();
            return;
        }
        let trimmed = self.current.trim_end_matches('\r');
        if trimmed.len() == self.current.len() {
            // No carriage return to drop: the buffer moves rather than being copied,
            // so a kept line costs the one allocation it already has.
            self.kept.push(std::mem::take(&mut self.current));
        } else {
            self.kept.push(trimmed.to_owned());
            self.current.clear();
        }
    }

    /// Close the stream: a file whose text did not end with a terminator ends in a
    /// line of its own, and an empty file ends in nothing.
    fn close(&mut self) {
        if self.terminated_at_end || (self.next == 1 && self.current.is_empty()) {
            return;
        }
        self.keep_line();
    }

    /// The file's line count, from the terminators counted on the way.
    ///
    /// A file of no bytes is no lines; anything else is one line per terminator,
    /// plus the last line when the file did not end with one.
    fn total(&self, read: usize) -> usize {
        if read == 0 {
            return 0;
        }
        self.terminated
            .saturating_add(usize::from(!self.terminated_at_end))
    }

    /// The kept lines.
    fn into_kept(self) -> Vec<String> {
        self.kept
    }
}

/// Bytes turned into text a block at a time.
///
/// A block boundary can fall inside a character, so the bytes of a character the
/// block ends in the middle of are carried into the next block instead of being
/// decoded twice: a character is decoded once, and a run that is not one is
/// repaired once, exactly as a single decode of the whole payload reports them. At
/// most three bytes are ever carried and one buffer is reused, so a stream of any
/// length costs a block and change.
struct BlockText {
    /// The leading bytes of a character the last block ended in the middle of.
    carried: [u8; 4],
    /// How many of them there are.
    carried_len: usize,
    /// The buffer a carried character and the block that finishes it are joined in.
    joined: Vec<u8>,
}

impl BlockText {
    fn new() -> Self {
        Self {
            carried: [0; 4],
            carried_len: 0,
            joined: Vec::new(),
        }
    }

    /// Fold one block of bytes into `gather` as text.
    fn feed(&mut self, block: &[u8], gather: &mut Gather) {
        if self.carried_len == 0 {
            self.absorb(block, gather);
            return;
        }
        // At most three bytes are ever carried, so one copy of the block is the
        // whole price of getting the boundary right.
        let mut joined = std::mem::take(&mut self.joined);
        joined.clear();
        joined.extend_from_slice(&self.carried[..self.carried_len]);
        joined.extend_from_slice(block);
        self.carried_len = 0;
        self.absorb(&joined, gather);
        self.joined = joined;
    }

    /// Hand over the bytes the stream ends in the middle of a character of.
    fn close(&mut self, gather: &mut Gather) {
        if self.carried_len == 0 {
            return;
        }
        self.carried_len = 0;
        gather.feed("\u{FFFD}");
    }

    /// Hand `bytes` to `gather` as text, holding back a character they end in the
    /// middle of.
    fn absorb(&mut self, bytes: &[u8], gather: &mut Gather) {
        let mut pieces = bytes.utf8_chunks().peekable();
        while let Some(piece) = pieces.next() {
            gather.feed(piece.valid());
            let bad = piece.invalid();
            if bad.is_empty() {
                continue;
            }
            // Only a run that ends the block can be a character still arriving. A
            // run with anything after it was cut short by that, so it is not a
            // character, and carrying it would let the next block's bytes join it
            // into one repair where the whole payload has two.
            let ends_block = pieces.peek().is_none();
            if ends_block && is_unfinished(bad) && bad.len() <= self.carried.len() {
                self.carried[..bad.len()].copy_from_slice(bad);
                self.carried_len = bad.len();
            } else {
                gather.feed("\u{FFFD}");
            }
        }
    }
}

/// `<path>: <cause>`, for a caller to prefix with its own tool name.
fn failed(path: &Path, error: &io::Error) -> anyhow::Error {
    anyhow::anyhow!("{}: {error}", path.display())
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
        let mut chunks = read_lines(path, &[request], None).expect("read the range");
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

        let error =
            read_lines(&path, &[range(1, Some(2))], None).expect_err("a missing file must fail");
        let message = format!("{error}");
        assert!(
            message.contains("nope.txt"),
            "names the path, got {message:?}"
        );

        // And no ranges means no read, so no error either.
        assert!(read_lines(&path, &[], None)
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

        let error = read_lines(&path, &[range(1, Some(2))], None).expect_err("binary must fail");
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
        assert!(read_lines(&path, &[range(90, Some(99))], None).is_err());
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
            None,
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

    // ---- the file too large for the store --------------------------------

    /// A body of `count` lines, `line {i}` each, newline terminated.
    fn numbered_body(count: usize) -> String {
        let mut body = String::new();
        for number in 1..=count {
            body.push_str(&format!("line {number}\n"));
        }
        body
    }

    /// The answer the whole-file path gives for the same bytes and ranges: one
    /// decode of the payload and one cut of its text.
    fn whole_answer(bytes: &[u8], ranges: &[RangeRequest]) -> Vec<LineChunk> {
        chunks_of(&decode(bytes).text, ranges)
    }

    /// What streaming `path` costs and keeps, for the tests that measure the read
    /// rather than compare the answer.
    fn scan_fixture(path: &Path, span: Span) -> Scan {
        let mut file = File::open(path).expect("open the fixture");
        let mut block = vec![0u8; BLOCK_BYTES];
        let got = fill_block(&mut file, &mut block).expect("the first block");
        scan(path, &mut file, &mut block, got, &span, None).expect("stream the fixture")
    }

    #[test]
    fn a_streamed_range_answers_exactly_as_a_whole_read() {
        let dir = TempDir::new().expect("temporary directory");
        let body = numbered_body(80_000);
        assert!(
            body.len() > MAX_CACHED_FILE_BYTES,
            "the fixture has to be over the cap: {} bytes",
            body.len()
        );
        let path = write(&dir, "big.log", body.as_bytes());
        assert!(
            beyond_the_store(&path),
            "the fixture has to take the streaming path"
        );

        let ranges = [
            range(30_000, Some(30_010)),
            range(1, Some(2)),
            range(79_990, Some(90_000)),
        ];
        let streamed = read_lines(&path, &ranges, None).expect("read the ranges");

        // Every chunk, its clamps and its count, against the answer the whole-file
        // path gives for the same bytes.
        assert_eq!(streamed, whole_answer(body.as_bytes(), &ranges));
        assert_eq!(
            streamed[0].lines.first().map(String::as_str),
            Some("line 30000")
        );
        assert_eq!(
            streamed[0].lines.last().map(String::as_str),
            Some("line 30010")
        );
        assert_eq!(streamed[2].end, 80_000, "clamped to the file's last line");
        for chunk in &streamed {
            assert_eq!(chunk.total, 80_000, "the banner's count is the file's own");
        }
    }

    #[test]
    fn a_streamed_count_is_the_files_own_without_a_last_terminator() {
        let dir = TempDir::new().expect("temporary directory");
        let mut body = numbered_body(80_000);
        body.truncate(body.len() - 1);
        let path = write(&dir, "unterminated.log", body.as_bytes());

        let request = range(79_999, Some(80_005));
        let chunk = read_one(&path, request);
        assert_eq!(chunk.total, 80_000, "the line without a terminator counts");
        assert_eq!(chunk.end, 80_000);
        assert_eq!(
            chunk.lines,
            vec!["line 79999".to_string(), "line 80000".to_string()]
        );
        assert_eq!(vec![chunk], whole_answer(body.as_bytes(), &[request]));
    }

    #[test]
    fn a_streamed_range_past_the_end_still_says_so() {
        let dir = TempDir::new().expect("temporary directory");
        let body = numbered_body(80_000);
        let path = write(&dir, "big.log", body.as_bytes());

        let request = range(500_000, Some(500_010));
        let chunk = read_one(&path, request);
        assert_eq!(chunk.total, 80_000, "the count is still the file's own");
        assert!(chunk.past_eof);
        assert!(chunk.lines.is_empty());
        assert_eq!((chunk.start, chunk.end), (500_000, 500_000));
        assert_eq!(vec![chunk], whole_answer(body.as_bytes(), &[request]));
    }

    #[test]
    fn a_streamed_read_decodes_only_as_far_as_the_request_reaches() {
        let dir = TempDir::new().expect("temporary directory");
        let body = numbered_body(80_000);
        let path = write(&dir, "big.log", body.as_bytes());

        // Lines near the top: the decoder stops inside its first block, while the
        // count still costs the whole file, which is what streaming does and does
        // not save.
        let scan = scan_fixture(&path, Span { first: 2, last: 4 });
        assert_eq!(scan.read, body.len(), "every byte is read, for the count");
        assert_eq!(scan.total, 80_000);
        assert_eq!(
            scan.lines,
            vec![
                "line 2".to_string(),
                "line 3".to_string(),
                "line 4".to_string()
            ]
        );
        assert!(
            scan.decoded <= BLOCK_BYTES,
            "decoded {} of {} bytes",
            scan.decoded,
            scan.read
        );

        // A range in the middle decodes up to the block that closes its last line
        // and no further: the tail of the file is counted, never decoded.
        let scan = scan_fixture(
            &path,
            Span {
                first: 70_000,
                last: 70_005,
            },
        );
        assert_eq!(scan.read, body.len());
        assert!(
            scan.decoded < scan.read,
            "decoded {} of {} bytes",
            scan.decoded,
            scan.read
        );
        assert_eq!(scan.total, 80_000);
        assert_eq!(scan.lines.len(), 6);
    }

    #[test]
    fn a_wide_character_across_a_block_boundary_is_not_split() {
        let dir = TempDir::new().expect("temporary directory");
        // Two bytes of a three-byte character before the first block boundary and
        // the third after it: the stream has to carry the character rather than
        // repair it twice.
        let mut body = "a".repeat(BLOCK_BYTES - 2);
        body.push('ế');
        body.push_str("b\n");
        body.push_str(&numbered_body(70_000));
        assert!(body.len() > MAX_CACHED_FILE_BYTES);
        let path = write(&dir, "straddle.txt", body.as_bytes());

        let ranges = [range(1, Some(1)), range(2, Some(2))];
        let streamed = read_lines(&path, &ranges, None).expect("read the ranges");
        assert_eq!(streamed, whole_answer(body.as_bytes(), &ranges));
        assert!(
            streamed[0].lines[0].ends_with("ếb"),
            "the character came through whole"
        );
        assert_eq!(streamed[1].lines, vec!["line 1".to_string()]);
    }

    #[test]
    fn a_broken_byte_across_a_block_boundary_is_one_repair() {
        let dir = TempDir::new().expect("temporary directory");
        // A single-byte encoding's é as the last byte of the first block. The stream
        // carries the unfinished character, and the byte after it says it was never
        // one — which is one repair, exactly what a whole-file decode reports for the
        // same payload.
        let mut body = vec![b'a'; BLOCK_BYTES - 1];
        body.push(0xE9);
        body.push(b'\n');
        body.extend_from_slice(numbered_body(70_000).as_bytes());
        let path = write(&dir, "latin1.txt", &body);

        let ranges = [range(1, Some(1)), range(2, Some(2))];
        let streamed = read_lines(&path, &ranges, None).expect("read the ranges");
        assert_eq!(streamed, whole_answer(&body, &ranges));
        assert_eq!(streamed[0].lines[0].matches('\u{FFFD}').count(), 1);
        assert_eq!(streamed[1].lines, vec!["line 1".to_string()]);
    }

    #[test]
    fn a_truncated_tail_over_the_cap_is_one_repair() {
        let dir = TempDir::new().expect("temporary directory");
        // A character the file ends in the middle of: closing what was carried is the
        // repair a whole-file decode makes of the same tail.
        let mut body = numbered_body(70_000).into_bytes();
        body.pop();
        body.extend_from_slice(&[0xE4, 0xB8]);
        let path = write(&dir, "cut.txt", &body);

        let request = range(70_000, Some(70_000));
        let chunk = read_one(&path, request);
        assert!(
            chunk.lines[0].ends_with('\u{FFFD}'),
            "the tail is repaired, got {:?}",
            chunk.lines
        );
        assert_eq!(chunk.total, 70_000, "the unterminated last line counts");
        assert_eq!(vec![chunk], whole_answer(&body, &[request]));
    }

    #[test]
    fn a_streamed_crlf_file_reads_without_its_carriage_returns() {
        let dir = TempDir::new().expect("temporary directory");
        let body: String = (1..=70_000)
            .map(|number| format!("row {number}\r\n"))
            .collect();
        assert!(body.len() > MAX_CACHED_FILE_BYTES);
        let path = write(&dir, "crlf.log", body.as_bytes());

        let request = range(35_000, Some(35_002));
        let chunk = read_one(&path, request);
        assert_eq!(
            chunk.lines,
            vec![
                "row 35000".to_string(),
                "row 35001".to_string(),
                "row 35002".to_string()
            ]
        );
        assert_eq!(vec![chunk], whole_answer(body.as_bytes(), &[request]));
    }

    #[test]
    fn a_streamed_line_wider_than_a_block_is_read_whole() {
        let dir = TempDir::new().expect("temporary directory");
        let tail = "đuôi tiếng Việt — không bị cắt";
        let huge = format!("{}{tail}", "a".repeat(200_000));
        let mut body = String::new();
        body.push_str(&huge);
        body.push('\n');
        body.push_str(&numbered_body(70_000));
        let path = write(&dir, "huge-line.txt", body.as_bytes());

        let request = range(1, Some(1));
        let chunk = read_one(&path, request);
        assert_eq!(chunk.total, 70_001);
        assert_eq!(chunk.lines.len(), 1);
        assert_eq!(chunk.lines[0], huge);
        assert!(chunk.lines[0].ends_with(tail), "nothing was cut");
        assert_eq!(vec![chunk], whole_answer(body.as_bytes(), &[request]));
    }

    #[test]
    fn a_marked_utf16_file_over_the_cap_still_reads_its_ranges() {
        let dir = TempDir::new().expect("temporary directory");
        let text: String = (1..=40_000)
            .map(|number| format!("Dòng {number} — ổn định\n"))
            .collect();
        let mut payload = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            payload.extend_from_slice(&unit.to_le_bytes());
        }
        assert!(
            payload.len() > MAX_CACHED_FILE_BYTES,
            "the fixture has to be over the cap: {} bytes",
            payload.len()
        );
        let path = write(&dir, "utf16.txt", &payload);

        let request = range(30_000, Some(30_001));
        let chunk = read_one(&path, request);
        assert_eq!(chunk.total, 40_000, "the text's own line count");
        assert_eq!(
            chunk.lines,
            vec![
                "Dòng 30000 — ổn định".to_string(),
                "Dòng 30001 — ổn định".to_string()
            ]
        );
        assert_eq!(vec![chunk], whole_answer(&payload, &[request]));
    }

    #[test]
    fn a_binary_file_over_the_cap_is_refused_with_its_own_length() {
        let dir = TempDir::new().expect("temporary directory");
        let mut body = vec![b'a'; 64];
        body.push(0);
        body.extend_from_slice(&vec![b'b'; MAX_CACHED_FILE_BYTES + 4096]);
        let path = write(&dir, "blob.bin", &body);

        let error = read_lines(&path, &[range(1, Some(2))], None).expect_err("binary must fail");
        assert_eq!(
            format!("{error}"),
            format!(
                "{} looks like a binary file ({} bytes)",
                path.display(),
                body.len()
            )
        );
    }

    #[test]
    fn a_set_flag_stops_the_range_reader_before_it_reads() {
        let dir = TempDir::new().expect("temporary directory");
        let small = write(&dir, "small.txt", b"one\ntwo\n");
        let over_the_cap = numbered_body(80_000);
        let big = write(&dir, "big.log", over_the_cap.as_bytes());

        // Both reads, the whole-file one and the streamed one, answer a set flag with
        // the crate's one word and no chunk at all.
        let flag = AtomicBool::new(true);
        for path in [&small, &big] {
            let error = read_lines(path, &[range(1, Some(2))], Some(&flag))
                .expect_err("a stopped turn reads nothing");
            assert_eq!(format!("{error}"), "cancelled");
            assert!(
                read_lines(path, &[], Some(&flag)).is_err(),
                "a stopped turn is stopped even with nothing asked for"
            );
        }

        // A flag nobody set is not a stop.
        let clear = AtomicBool::new(false);
        let chunk = read_lines(&big, &[range(2, Some(2))], Some(&clear)).expect("read the range");
        assert_eq!(chunk[0].lines, vec!["line 2".to_string()]);
    }

    #[test]
    fn an_open_end_over_the_cap_reads_the_whole_file_the_same_way() {
        let dir = TempDir::new().expect("temporary directory");
        let body = numbered_body(80_000);
        let path = write(&dir, "big.log", body.as_bytes());

        // An open end reaches the file's last line, so nothing can be dropped from the
        // read: this one is the whole-file path whatever the file's size, and it still
        // answers the way it always has.
        let chunk = read_one(&path, range(79_999, None));
        assert_eq!(
            chunk.lines,
            vec!["line 79999".to_string(), "line 80000".to_string()]
        );
        assert_eq!(chunk.end, 80_000);
        assert!(!chunk.past_eof);
    }

    #[test]
    fn a_streamed_count_survives_a_character_split_at_the_boundary() {
        let dir = TempDir::new().expect("temporary directory");
        // The wanted lines close inside the first block, and that block ends in the
        // middle of a character: the stream stops decoding there, so the character is
        // never completed, and the count still has to be the file's own.
        let mut body = String::from("first\nsecond\n");
        body.push_str(&"a".repeat(BLOCK_BYTES - body.len() - 2));
        body.push('ế');
        body.push_str("b\n");
        body.push_str(&numbered_body(50_000));
        assert!(body.len() > MAX_CACHED_FILE_BYTES);
        let path = write(&dir, "split.txt", body.as_bytes());

        let request = range(1, Some(2));
        let chunk = read_one(&path, request);
        assert_eq!(chunk.total, 50_003, "the count is the file's own");
        assert_eq!(chunk.lines, vec!["first".to_string(), "second".to_string()]);
        assert_eq!(vec![chunk], whole_answer(body.as_bytes(), &[request]));
    }
}
