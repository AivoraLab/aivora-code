//! The line kernels: the head of a file, its tail, its numbered lines, and its
//! counts.
//!
//! The two window readers work on bytes and take their window from the bytes, so
//! a window of a file whose text is in an unmarked encoding still comes back byte
//! for byte and the caller decides what the bytes mean. The one exception is a
//! file that opens with a UTF-16 byte-order mark: half of such a file's bytes are
//! NULs, so a window of it would be taken for binary by every reader that samples
//! bytes, when in fact the mark says the file is text. That file is decoded, and
//! its window is taken from the decoded text.
//!
//! The numbered formatter and the counter work on text, which is what a reader
//! has after decoding.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::Result;

/// The block size both the buffered head reader and the backward tail scan use,
/// and the chunk the counter and the range reader stream with.
pub(crate) const BLOCK_BYTES: usize = 64 * 1024;

/// The widest number column [`read_numbered`] will honour.
pub const MAX_FORMAT_WIDTH: usize = 4096;

/// What [`count_file`] found.
///
/// One number is a fact about the file and the other four are facts about its
/// text, which is what decides what a caller can get without paying for a read:
///
/// - [`Counts::bytes`] is the file's own length, taken from its metadata, never
///   decoded and never counted. A caller that needs only the byte count should
///   read it from `fs::metadata(path)?.len()` and not call [`count_file`] at all.
/// - [`Counts::lines`], [`Counts::words`], [`Counts::chars`] and
///   [`Counts::ends_with_newline`] are counted on the *decoded* text of the whole
///   file, never on the raw bytes: a UTF-16 file counts the way its text reads
///   rather than the way its bytes fall, and a file that needed repairs counts
///   each repaired run once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    /// Newline characters in the decoded text. A final line with no terminator
    /// does not add one, which is why [`Counts::ends_with_newline`] is reported
    /// beside it.
    pub lines: usize,
    /// Runs of non-ASCII-whitespace characters in the decoded text. A character
    /// outside ASCII is part of a word whatever it is, which is the byte
    /// definition a word count has always used.
    pub words: usize,
    /// The file's length in bytes, from its metadata. Not decoded, and the same
    /// number as `fs::metadata(path)?.len()`.
    pub bytes: usize,
    /// Scalars in the decoded text: one per character, one for each run that is
    /// not a character, and one for a character cut short by the end of the file.
    pub chars: usize,
    /// Whether the decoded text's last character is a newline, so a caller that
    /// counts a final unterminated line knows whether to add one.
    pub ends_with_newline: bool,
}

/// A decoded file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    /// The file's text, with a byte-order mark kept.
    pub text: String,
    /// How many byte runs were replaced with U+FFFD while decoding. A file that
    /// needed repairs is still a file, not an error.
    pub lossy_sequences: usize,
}

/// `path: error`, for the caller to prefix with its own tool name.
///
/// The path stays in the message because one call can touch several files, and a
/// reader that cannot say *which* file failed is not worth its error text.
fn io_error(path: &Path, error: &io::Error) -> anyhow::Error {
    anyhow::anyhow!("{}: {error}", path.display())
}

/// The lines of `text`, split the way every reader here splits them.
///
/// One line per `\n`, with no extra empty line for the newline that ends the
/// file, and the carriage returns a CRLF left behind dropped. Empty text is no
/// lines at all rather than one empty line.
pub(crate) fn lines_of(text: &str) -> impl Iterator<Item = &str> {
    text.split_terminator('\n')
        .map(|line| line.trim_end_matches('\r'))
}

/// The first `lines` lines of a file, as bytes.
///
/// Each line is read up to and including its `\n` and emitted exactly as read, so
/// nothing is decoded and nothing is translated: a CRLF stays a CRLF, a last line
/// with no terminator comes back without one, and bytes that are not text come
/// back unchanged. A count of zero reads nothing, and a count past the file's own
/// number of lines reads the whole file.
///
/// A file that opens with a UTF-16 byte-order mark is the exception, because a
/// window of its raw bytes would be half NULs and every reader that samples bytes
/// would take it for binary: that file is decoded, and the window is the first
/// `lines` lines of its text, handed back as UTF-8 bytes.
pub fn read_start(path: &Path, lines: usize) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|error| io_error(path, &error))?;
    if lines == 0 {
        // Nothing is asked for, so nothing is read — but the file still has to
        // open, exactly as it does for a count that asks for lines.
        return Ok(Vec::new());
    }
    let mut reader = BufReader::with_capacity(BLOCK_BYTES, file);
    // A buffered reader shows what it has already read without consuming it, so
    // deciding on the mark costs a peek rather than a second open.
    let marked = starts_with_utf16_mark(reader.fill_buf().map_err(|error| io_error(path, &error))?);
    if marked {
        let mut payload = Vec::new();
        reader
            .read_to_end(&mut payload)
            .map_err(|error| io_error(path, &error))?;
        return utf16_window(path, &payload, lines, Window::Head);
    }

    let mut window = Vec::new();
    let mut line = Vec::new();
    for _ in 0..lines {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => window.extend_from_slice(&line),
            Err(error) => return Err(io_error(path, &error)),
        }
    }
    Ok(window)
}

/// The last `lines` lines of a file, as bytes.
///
/// Byte for byte, like [`read_start`]: carriage returns are kept, and the final
/// line carries a newline only when the file has one. A count of zero yields
/// nothing, and a count past the file's own number of lines yields the whole
/// file.
///
/// A regular file is scanned backwards from its last byte a block at a time, so
/// only the bytes of the window are ever read. Anything else — a pipe, a device,
/// a file whose length cannot be trusted — is read whole and cut, because there
/// is no end to seek back from.
///
/// A file that opens with a UTF-16 byte-order mark is the exception here too: it
/// is decoded, and the window is the last `lines` lines of its text, handed back
/// as UTF-8 bytes.
pub fn read_end(path: &Path, lines: usize) -> Result<Vec<u8>> {
    // The file is opened before the count is looked at: `lines: 0` on a file that
    // is not there is still a file that is not there.
    let mut file = File::open(path).map_err(|error| io_error(path, &error))?;
    if lines == 0 {
        return Ok(Vec::new());
    }
    let metadata = file.metadata().map_err(|error| io_error(path, &error))?;
    if !metadata.is_file() {
        let mut whole = Vec::new();
        file.read_to_end(&mut whole)
            .map_err(|error| io_error(path, &error))?;
        // A stream has no head to peek at, but the mark is in the bytes it gave:
        // the window is taken from their text once it is decoded.
        if starts_with_utf16_mark(&whole) {
            return utf16_window(path, &whole, lines, Window::Tail);
        }
        let start = tail_offset(&whole, lines);
        return Ok(whole.split_off(start));
    }

    let size = metadata.len();
    if size == 0 {
        return Ok(Vec::new());
    }
    if head_is_marked(&mut file).map_err(|error| io_error(path, &error))? {
        let mut payload = Vec::new();
        file.read_to_end(&mut payload)
            .map_err(|error| io_error(path, &error))?;
        return utf16_window(path, &payload, lines, Window::Tail);
    }
    let start = tail_window(&mut file, size, lines).map_err(|error| io_error(path, &error))?;
    file.seek(SeekFrom::Start(start))
        .map_err(|error| io_error(path, &error))?;
    // The window is at most the tail of the file, and reserving a block rather
    // than the whole tail keeps a huge window from being reserved before it is
    // read: growing to it costs a few reallocations and nothing else.
    let room = usize::try_from(size.saturating_sub(start))
        .unwrap_or(0)
        .min(BLOCK_BYTES);
    let mut window = Vec::with_capacity(room);
    file.read_to_end(&mut window)
        .map_err(|error| io_error(path, &error))?;
    Ok(window)
}

/// Where the window holding the file's last `lines` lines starts.
///
/// The scan walks backwards a block at a time and counts line separators. The
/// newline that ends the file's own last line goes first, and is not counted:
/// counting it would report a phantom empty line at the end of every file that
/// ends in a newline. Running out of blocks means the file has fewer lines than
/// were asked for, and the whole file is the window.
fn tail_window(file: &mut File, size: u64, lines: usize) -> io::Result<u64> {
    if size == 0 || lines == 0 {
        return Ok(0);
    }
    let mut stop = size;
    file.seek(SeekFrom::Start(size - 1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        stop = size - 1;
    }

    let mut seen = 0usize;
    let mut end = stop;
    let mut block = vec![0u8; BLOCK_BYTES];
    while end > 0 {
        let begin = end.saturating_sub(BLOCK_BYTES as u64);
        let len = usize::try_from(end - begin).unwrap_or(0);
        file.seek(SeekFrom::Start(begin))?;
        file.read_exact(&mut block[..len])?;
        for (index, byte) in block[..len].iter().enumerate().rev() {
            if *byte != b'\n' {
                continue;
            }
            seen += 1;
            if seen == lines {
                return Ok(begin + index as u64 + 1);
            }
        }
        end = begin;
    }
    Ok(0)
}

/// The same window, cut out of a payload that is already in hand.
fn tail_offset(payload: &[u8], lines: usize) -> usize {
    // The same first step as the scan above: a newline at the very end belongs to
    // the last line, and is not a separator.
    let body = match payload.split_last() {
        Some((&b'\n', rest)) => rest,
        _ => payload,
    };
    let mut seen = 0usize;
    for (index, byte) in body.iter().enumerate().rev() {
        if *byte != b'\n' {
            continue;
        }
        seen += 1;
        if seen == lines {
            return index + 1;
        }
    }
    0
}

/// Which end of a file a window is taken from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Window {
    Head,
    Tail,
}

/// Whether a payload opens with a UTF-16 byte-order mark.
///
/// Such a payload is text whose bytes are half NULs, which is the one case where
/// a byte window of a text file is not a window of text.
pub(crate) fn starts_with_utf16_mark(payload: &[u8]) -> bool {
    matches!(payload, [0xFF, 0xFE, ..] | [0xFE, 0xFF, ..])
}

/// Whether a regular file opens with a UTF-16 byte-order mark.
///
/// The handle is left at the start of the file, so the caller can read the file
/// from the beginning, which is why this is only asked of a file that can seek.
fn head_is_marked(file: &mut File) -> io::Result<bool> {
    let mut head = [0u8; 2];
    let mut got = 0usize;
    while got < head.len() {
        match file.read(&mut head[got..])? {
            0 => break,
            read => got += read,
        }
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(got == head.len() && starts_with_utf16_mark(&head))
}

/// The window of a marked UTF-16 payload, taken from its decoded text.
///
/// A marked payload is text, so the window is what its text says the lines are,
/// and it comes back as UTF-8 bytes — which is what a window of a text file is
/// once the encoding is settled. A marked payload the decoder cannot read as
/// UTF-16 is a binary blob that happens to begin with a mark's two bytes, and is
/// refused rather than handed out as text.
fn utf16_window(path: &Path, payload: &[u8], lines: usize, window: Window) -> Result<Vec<u8>> {
    let decoded = crate::decode::decode(payload);
    if decoded.is_binary {
        anyhow::bail!(
            "{} looks like a binary file ({} bytes)",
            path.display(),
            payload.len()
        );
    }
    if lines == 0 {
        return Ok(Vec::new());
    }
    let text = decoded.text.as_bytes();
    let (from, to) = match window {
        Window::Head => (0, head_end(text, lines)),
        Window::Tail => (tail_offset(text, lines), text.len()),
    };
    Ok(text[from..to].to_vec())
}

/// Where the window holding the first `lines` lines of a payload ends.
///
/// The end is just past the newline that closes the last line of the window, or
/// the end of the payload when it holds fewer lines than were asked for. Both are
/// boundaries a `\n` byte makes, so slicing UTF-8 text there cannot cut a
/// character in half.
fn head_end(payload: &[u8], lines: usize) -> usize {
    if lines == 0 {
        return 0;
    }
    let mut seen = 0usize;
    for (index, byte) in payload.iter().enumerate() {
        if *byte != b'\n' {
            continue;
        }
        seen += 1;
        if seen == lines {
            return index + 1;
        }
    }
    payload.len()
}

/// Number the lines of `text`.
///
/// Each line becomes `{number}{separator}{line}\n`, with the number right aligned
/// in a field `width` columns wide. The width is clamped to at least one column
/// and at most [`MAX_FORMAT_WIDTH`]; a number too long for the field is printed
/// whole rather than truncated. Numbering starts at `first` and moves one line at
/// a time, saturating rather than wrapping if `first` is close to the largest
/// number the platform can hold.
///
/// A blank or whitespace-only line is numbered only when `number_blank` is set;
/// otherwise it is printed with the same width of spaces where its number would
/// have gone, so the text keeps its own columns. Every line ends with exactly one
/// newline, so a file whose last line has none gains one and its line count is
/// preserved; a trailing carriage return is dropped from each line, so a CRLF
/// file numbers as LF. Empty text numbers to nothing.
pub fn read_numbered(
    text: &str,
    width: usize,
    separator: &str,
    first: usize,
    number_blank: bool,
) -> String {
    let width = width.clamp(1, MAX_FORMAT_WIDTH);
    let mut numbered = String::new();
    let mut number = first;
    for line in lines_of(text) {
        if number_blank || !line.trim().is_empty() {
            push_number(&mut numbered, number, width);
            number = number.saturating_add(1);
        } else {
            numbered.extend(std::iter::repeat_n(' ', width));
        }
        numbered.push_str(separator);
        numbered.push_str(line);
        numbered.push('\n');
    }
    numbered
}

/// Append `number` right aligned in a field `width` columns wide.
fn push_number(out: &mut String, number: usize, width: usize) {
    let digits = number.to_string();
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(digits.len())));
    out.push_str(&digits);
}

/// Count a file's lines, words, characters and bytes.
///
/// The columns are counted on the *decoded text* of the whole file, not on its
/// bytes, which is what makes the answer the same one a reader of the text would
/// give: `lines` is the text's newlines, `words` its runs of non-whitespace,
/// `chars` its scalars, and `ends_with_newline` whether the text's last character
/// is a newline. Counting the raw bytes instead would report a UTF-16 file's
/// NULs as characters, its half-newlines as something other than line ends, and
/// would take the byte after a repair for the start of another repair.
///
/// A file that streams as UTF-8 — the usual case, and the case a large file has
/// to be counted in — is decoded block by block, with the state a boundary needs
/// carried across it: a character split between two blocks counts as the one
/// character it is, and a word split between two blocks counts as one word.
/// Nothing is held in memory. A file that opens with a UTF-16 byte-order mark is
/// read whole and decoded as one text, because the mark names an encoding that
/// has to be decoded for the file rather than for a block of it.
///
/// `bytes` is the file's length, read from its metadata, so a caller that needs
/// only the byte count should take it from the metadata and not call this at all.
///
/// A payload whose sample is binary is refused as
/// `<path> looks like a binary file (<n> bytes)`, in the wording every reader here
/// uses, so no caller has to read the file first to ask whether it is text. The
/// verdict costs nothing extra: the sample is inside the first block this function
/// reads anyway, and a marked payload is decoded here anyway, so the refusal comes
/// from that decode's `is_binary` rather than from a second pass over the bytes.
pub fn count_file(path: &Path) -> Result<Counts> {
    let mut file = File::open(path).map_err(|error| io_error(path, &error))?;
    let metadata = file.metadata().map_err(|error| io_error(path, &error))?;
    let mut block = vec![0u8; BLOCK_BYTES];

    // The first block decides how the rest is read: a UTF-16 mark means the whole
    // file has to be decoded as one text, and anything else is UTF-8, which can be
    // counted as it streams. Filling it rather than taking one read to be its whole
    // length is what makes the sample below the same window the decoder samples.
    let mut got = fill_block(&mut file, &mut block).map_err(|error| io_error(path, &error))?;
    if starts_with_utf16_mark(&block[..got]) {
        let mut payload = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
        payload.extend_from_slice(&block[..got]);
        file.read_to_end(&mut payload)
            .map_err(|error| io_error(path, &error))?;
        let decoded = crate::decode::decode(&payload);
        if decoded.is_binary {
            anyhow::bail!(
                "{} looks like a binary file ({} bytes)",
                path.display(),
                payload.len()
            );
        }
        let mut counts = TextScan::of_text(&decoded.text);
        // A stream has no length of its own, so what was read is the answer; a
        // regular file's own length still wins in `with_file_length`.
        counts.bytes = payload.len();
        return Ok(with_file_length(counts, &metadata));
    }
    if sample_holds_nul(&block[..got]) {
        anyhow::bail!(
            "{} looks like a binary file ({} bytes)",
            path.display(),
            length_for_refusal(&mut file, &metadata, got)
                .map_err(|error| io_error(path, &error))?
        );
    }

    let mut scan = TextScan::default();
    while got > 0 {
        scan.feed(&block[..got]);
        got = file
            .read(&mut block)
            .map_err(|error| io_error(path, &error))?;
    }
    Ok(with_file_length(scan.finish(), &metadata))
}

/// Fill `block` from the file, or as much of it as the file has, and say how much
/// that was.
///
/// One `read` may return less than was asked for, so filling is what makes the
/// leading bytes a complete sample rather than a fragment of one.
pub(crate) fn fill_block(file: &mut File, block: &mut [u8]) -> io::Result<usize> {
    let mut got = 0usize;
    while got < block.len() {
        match file.read(&mut block[got..])? {
            0 => break,
            read => got += read,
        }
    }
    Ok(got)
}

/// Whether a leading sample holds a NUL byte.
///
/// This is the window and the test [`crate::decode`] reports as `is_binary` for a
/// payload that carries no UTF-16 mark of its own, so the counter and the decoder
/// cannot disagree about what looks binary.
pub(crate) fn sample_holds_nul(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .take(crate::cache::BINARY_PROBE_BYTES)
        .any(|byte| *byte == 0)
}

/// The length a refusal names: the file's own when it has one.
///
/// A pipe or a device has no length to report, so what is left of it is read to
/// answer honestly rather than quoting the part that happened to arrive first.
fn length_for_refusal(
    file: &mut File,
    metadata: &std::fs::Metadata,
    seen: usize,
) -> io::Result<usize> {
    if metadata.is_file() {
        return Ok(usize::try_from(metadata.len()).unwrap_or(usize::MAX));
    }
    let mut rest = Vec::new();
    file.read_to_end(&mut rest)?;
    Ok(seen.saturating_add(rest.len()))
}

/// Take the byte column from the file's own length when it has one.
///
/// A regular file's length is known without counting anything. A pipe or a device
/// has none, so what was read stands.
fn with_file_length(mut counts: Counts, metadata: &std::fs::Metadata) -> Counts {
    if metadata.is_file() {
        counts.bytes = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
    }
    counts
}

/// Read a file as text, refusing only a payload that looks binary.
///
/// The payload comes from the verified cache and the text from the decoder, so a
/// file read here decodes the way every other reader in the crate decodes it. A
/// file that is not valid UTF-8 is decoded with one U+FFFD per bad run and is
/// *not* an error — `lossy_sequences` reports how many repairs were made — while
/// a payload whose sample holds a NUL byte is refused, with the file's length in
/// the message. Both messages are shaped for a caller to prefix with its own tool
/// name: `cannot read <path>: <cause>` when the file cannot be read, and
/// `<path> looks like a binary file (<n> bytes)` when it is not text.
///
/// An empty file is `Ok` with empty text: empty is a legitimate answer for a
/// reader, not a failure.
pub fn read_text(path: &Path) -> Result<Text> {
    let bytes = crate::cache::read_file_verified(path)
        .map_err(|error| anyhow::anyhow!("cannot read {}: {error}", path.display()))?;
    let decoded = crate::decode::decode(&bytes);
    if decoded.is_binary {
        anyhow::bail!(
            "{} looks like a binary file ({} bytes)",
            path.display(),
            bytes.len()
        );
    }
    Ok(Text {
        text: decoded.text,
        lossy_sequences: decoded.lossy_sequences,
    })
}

/// The counting state that survives a block boundary.
///
/// Everything here is counted on decoded characters, never on raw bytes, so the
/// columns agree with the text a reader would see.
#[derive(Default)]
struct TextScan {
    counts: Counts,
    /// Whether the character before the current one was part of a word.
    in_word: bool,
    /// The leading bytes of a character that the last block ended in the middle
    /// of: kept so the next block can finish it rather than counting it twice.
    split: [u8; 4],
    split_len: usize,
}

impl TextScan {
    /// The columns of a text that is already decoded.
    fn of_text(text: &str) -> Counts {
        let mut scan = Self::default();
        scan.absorb_text(text);
        scan.finish()
    }

    /// Fold one block of bytes into the counts.
    fn feed(&mut self, block: &[u8]) {
        self.counts.bytes = self.counts.bytes.saturating_add(block.len());
        if self.split_len == 0 {
            self.absorb_bytes(block);
            return;
        }
        // At most three bytes are ever carried, and only when a block boundary
        // fell inside a character, so one copy of the block is the whole cost of
        // getting the boundary right.
        let mut joined = Vec::with_capacity(self.split_len + block.len());
        joined.extend_from_slice(&self.split[..self.split_len]);
        joined.extend_from_slice(block);
        self.split_len = 0;
        self.absorb_bytes(&joined);
    }

    /// Count the decoded text of a run of bytes, holding back a character the run
    /// ends in the middle of.
    fn absorb_bytes(&mut self, bytes: &[u8]) {
        let mut pieces = bytes.utf8_chunks().peekable();
        while let Some(piece) = pieces.next() {
            self.absorb_text(piece.valid());
            let bad = piece.invalid();
            if bad.is_empty() {
                continue;
            }
            // Only a run that is the last thing in the block can be a character
            // still being assembled. A run with anything after it was cut short by
            // that, so it is simply not a character — carrying it would let the
            // next block's bytes join it and turn two repairs into one.
            let at_end = pieces.peek().is_none();
            if at_end && is_unfinished(bad) && bad.len() <= self.split.len() {
                self.split[..bad.len()].copy_from_slice(bad);
                self.split_len = bad.len();
            } else {
                self.absorb_char(char::REPLACEMENT_CHARACTER);
            }
        }
    }

    /// Count the decoded characters of `text`.
    fn absorb_text(&mut self, text: &str) {
        for character in text.chars() {
            self.absorb_char(character);
        }
    }

    /// Count one decoded character.
    fn absorb_char(&mut self, character: char) {
        self.counts.chars += 1;
        if character == '\n' {
            self.counts.lines += 1;
        }
        if character.is_ascii_whitespace() {
            self.in_word = false;
        } else if !self.in_word {
            self.in_word = true;
            self.counts.words += 1;
        }
        self.counts.ends_with_newline = character == '\n';
    }

    /// Close the counts: a character the file ends in the middle of is one
    /// repaired character, and it is not a newline.
    fn finish(mut self) -> Counts {
        if self.split_len > 0 {
            self.absorb_char(char::REPLACEMENT_CHARACTER);
        }
        self.counts
    }
}

/// Whether `bytes` starts a character without finishing one, which is the only
/// way a run of bytes that is not a character can be innocent.
pub(crate) fn is_unfinished(bytes: &[u8]) -> bool {
    matches!(std::str::from_utf8(bytes), Err(problem) if problem.error_len().is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::BINARY_PROBE_BYTES;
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

    /// Bytes as text, for a fixture that is valid UTF-8.
    fn text_of(bytes: &[u8]) -> String {
        String::from_utf8(bytes.to_vec()).expect("valid UTF-8 in the fixture")
    }

    /// A body of `count` lines, each `line {i}`, newline terminated.
    fn lines_body(count: usize) -> String {
        (1..=count).map(|i| format!("line {i}\n")).collect()
    }

    /// `text` as a UTF-16 payload behind its byte-order mark.
    fn utf16_payload(text: &str, big_endian: bool) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(if big_endian {
            &[0xFE, 0xFF]
        } else {
            &[0xFF, 0xFE]
        });
        for unit in text.encode_utf16() {
            payload.extend_from_slice(&if big_endian {
                unit.to_be_bytes()
            } else {
                unit.to_le_bytes()
            });
        }
        payload
    }

    /// The first `lines` lines of `text`, as bytes.
    fn head_of(text: &str, lines: usize) -> Vec<u8> {
        let bytes = text.as_bytes();
        let mut seen = 0usize;
        for (index, byte) in bytes.iter().enumerate() {
            if *byte != b'\n' {
                continue;
            }
            seen += 1;
            if seen == lines {
                return bytes[..=index].to_vec();
            }
        }
        bytes.to_vec()
    }

    /// `(lines, words, chars, ends_with_newline)` of the decoded text of `bytes`:
    /// what a reader of the text would count, which is what [`count_file`] has to
    /// report.
    fn decoded_columns(bytes: &[u8]) -> (usize, usize, usize, bool) {
        let text = crate::decode::decode(bytes).text;
        let mut words = 0usize;
        let mut in_word = false;
        for character in text.chars() {
            if character.is_ascii_whitespace() {
                in_word = false;
            } else if !in_word {
                in_word = true;
                words += 1;
            }
        }
        (
            text.matches('\n').count(),
            words,
            text.chars().count(),
            text.ends_with('\n'),
        )
    }

    // ---- the head of a file --------------------------------------------

    #[test]
    fn the_head_of_a_file_is_its_first_lines() {
        let dir = temp_dir();
        let path = write(&dir, "a.txt", b"one\ntwo\nthree\n");
        assert_eq!(read_start(&path, 2).unwrap(), b"one\ntwo\n".to_vec());
        assert_eq!(
            read_start(&path, 10).unwrap(),
            b"one\ntwo\nthree\n".to_vec(),
            "a count past the file reads the whole file"
        );
        assert!(
            read_start(&path, 0).unwrap().is_empty(),
            "no lines, no bytes"
        );
    }

    #[test]
    fn the_head_of_an_empty_file_is_nothing() {
        let dir = temp_dir();
        let path = write(&dir, "empty.txt", b"");
        assert!(read_start(&path, 10).unwrap().is_empty());
    }

    #[test]
    fn the_head_of_a_file_keeps_its_bytes() {
        let dir = temp_dir();
        let bare = write(&dir, "bare.txt", b"one\ntwo");
        assert_eq!(
            read_start(&bare, 5).unwrap(),
            b"one\ntwo".to_vec(),
            "no newline is invented for an unterminated last line"
        );
        assert_eq!(read_start(&bare, 1).unwrap(), b"one\n".to_vec());

        let crlf = write(&dir, "crlf.txt", b"one\r\ntwo\r\n");
        assert_eq!(
            read_start(&crlf, 1).unwrap(),
            b"one\r\n".to_vec(),
            "the window is bytes, so a CRLF is not translated"
        );
        assert_eq!(read_start(&crlf, 2).unwrap(), b"one\r\ntwo\r\n".to_vec());

        let binary = write(&dir, "binary.bin", b"ab\0cd\nnox\n");
        assert_eq!(
            read_start(&binary, 2).unwrap(),
            b"ab\0cd\nnox\n".to_vec(),
            "a NUL is just a byte to a window reader"
        );
    }

    #[test]
    fn the_head_of_a_file_reads_one_enormous_line() {
        let dir = temp_dir();
        let mut body = "x".repeat(300_000);
        body.push('\n');
        let path = write(&dir, "huge.txt", body.as_bytes());
        assert_eq!(text_of(&read_start(&path, 1).unwrap()), body);
        assert_eq!(
            read_start(&path, 2).unwrap(),
            body.as_bytes().to_vec(),
            "one line means one line, however long"
        );
    }

    #[test]
    fn the_head_of_a_file_keeps_wide_characters() {
        let dir = temp_dir();
        let body = "Tôi đang làm việc ở đây\nDòng thứ hai có dấu\n";
        let path = write(&dir, "vi.txt", body.as_bytes());
        assert_eq!(
            text_of(&read_start(&path, 1).unwrap()),
            "Tôi đang làm việc ở đây\n"
        );
        assert_eq!(text_of(&read_start(&path, 2).unwrap()), body);
    }

    #[test]
    fn the_head_of_a_missing_file_names_it() {
        let dir = temp_dir();
        let path = dir.path().join("gone.txt");
        let error = read_start(&path, 3).unwrap_err().to_string();
        assert!(error.contains("gone.txt"), "names the path: {error}");
        assert!(
            error.contains("os error 2"),
            "keeps the operating system's reason: {error}"
        );
    }

    #[test]
    fn the_head_of_a_marked_utf16_file_is_the_head_of_its_text() {
        let dir = temp_dir();
        let body = "Một\nHai\nBa\nBốn\nNăm\n";
        for big_endian in [false, true] {
            let path = write(
                &dir,
                &format!("head-mark-{big_endian}.txt"),
                &utf16_payload(body, big_endian),
            );
            for lines in [1, 2, 5, 9] {
                assert_eq!(
                    read_start(&path, lines).unwrap(),
                    head_of(body, lines),
                    "lines={lines}, big_endian={big_endian}"
                );
            }
            assert!(
                read_start(&path, 0).unwrap().is_empty(),
                "no lines, no bytes"
            );
        }
    }

    #[test]
    fn a_marked_utf16_window_is_the_same_window_a_utf8_file_gives() {
        // The mark decides the encoding, not the answer: the same text in two
        // encodings gives the same window, which is why a UTF-16 file can no
        // longer be mistaken for a binary one.
        let dir = temp_dir();
        let body = "Một\nHai\nBa\n";
        let utf8 = write(&dir, "same.txt", body.as_bytes());
        let marked = write(&dir, "same-mark.txt", &utf16_payload(body, false));
        for lines in [1, 2, 4] {
            assert_eq!(
                read_start(&marked, lines).unwrap(),
                read_start(&utf8, lines).unwrap(),
                "lines={lines}"
            );
            assert_eq!(
                read_end(&marked, lines).unwrap(),
                read_end(&utf8, lines).unwrap(),
                "lines={lines}"
            );
        }
    }

    #[test]
    fn an_unmarked_utf16_file_is_still_a_window_of_bytes() {
        // Without a mark nothing says the bytes are text, so both windows stay
        // windows of bytes — NULs and all — and the caller decides what to make of
        // them. Cutting at the first `\n` byte is what a byte window does, even
        // when that byte is only half of a code unit.
        let dir = temp_dir();
        let mut body = Vec::new();
        for unit in "one\ntwo\n".encode_utf16() {
            body.extend_from_slice(&unit.to_le_bytes());
        }
        let path = write(&dir, "unmarked.bin", &body);

        let head = read_start(&path, 1).unwrap();
        assert_eq!(
            head,
            body[..7].to_vec(),
            "up to the newline byte, and no further"
        );
        assert!(head.contains(&0), "half of it is NULs");

        let tail = read_end(&path, 1).unwrap();
        assert_eq!(
            tail,
            body[15..].to_vec(),
            "the byte after the last separator"
        );
        assert!(tail.contains(&0), "and the last byte is a NUL too");
    }

    #[test]
    fn a_mark_in_front_of_a_binary_body_is_refused() {
        let dir = temp_dir();
        // A mark, then code units that decode to NULs: the decoder cannot read
        // the body as UTF-16 and calls the payload binary, so neither window is
        // handed out as text.
        let path = write(
            &dir,
            "marked-blob.bin",
            &[0xFF, 0xFE, 0x00, 0x00, 0x41, 0x00],
        );
        for error in [
            read_start(&path, 2).unwrap_err(),
            read_end(&path, 2).unwrap_err(),
        ] {
            let message = error.to_string();
            assert!(message.contains("marked-blob.bin"), "names it: {message}");
            assert!(message.contains("looks like a binary file"), "{message}");
        }
    }

    // ---- the tail of a file --------------------------------------------

    #[test]
    fn the_tail_of_a_file_is_its_last_lines() {
        let dir = temp_dir();
        let path = write(&dir, "a.txt", b"one\ntwo\nthree\n");
        assert_eq!(read_end(&path, 2).unwrap(), b"two\nthree\n".to_vec());
        assert_eq!(
            read_end(&path, 10).unwrap(),
            b"one\ntwo\nthree\n".to_vec(),
            "a count past the file reads the whole file"
        );
        assert!(read_end(&path, 0).unwrap().is_empty());
    }

    #[test]
    fn the_tail_of_an_empty_file_is_nothing() {
        let dir = temp_dir();
        let path = write(&dir, "empty.txt", b"");
        assert!(read_end(&path, 10).unwrap().is_empty());
        assert!(read_end(&path, 0).unwrap().is_empty());
    }

    #[test]
    fn a_newline_at_the_end_is_not_an_extra_line() {
        let dir = temp_dir();
        let path = write(&dir, "a.txt", b"a\nb\n");
        assert_eq!(
            read_end(&path, 1).unwrap(),
            b"b\n".to_vec(),
            "the last line's own newline must not count as a separator"
        );
        assert_eq!(read_end(&path, 2).unwrap(), b"a\nb\n".to_vec());

        // A file that is nothing but a newline is one empty line.
        let only = write(&dir, "only.txt", b"\n");
        assert_eq!(read_end(&only, 1).unwrap(), b"\n".to_vec());

        // And a file ending in two newlines ends with an empty line.
        let blank = write(&dir, "blank.txt", b"x\n\n");
        assert_eq!(read_end(&blank, 1).unwrap(), b"\n".to_vec());
        assert_eq!(read_end(&blank, 2).unwrap(), b"x\n\n".to_vec());
    }

    #[test]
    fn the_tail_of_a_file_keeps_an_unterminated_last_line_and_its_crs() {
        let dir = temp_dir();
        let bare = write(&dir, "bare.txt", b"a\nb\nc");
        assert_eq!(read_end(&bare, 1).unwrap(), b"c".to_vec());
        assert_eq!(read_end(&bare, 2).unwrap(), b"b\nc".to_vec());

        let crlf = write(&dir, "crlf.txt", b"one\r\ntwo\r\n");
        assert_eq!(
            read_end(&crlf, 1).unwrap(),
            b"two\r\n".to_vec(),
            "the window is bytes, so a CRLF is not translated"
        );
        assert_eq!(read_end(&crlf, 2).unwrap(), b"one\r\ntwo\r\n".to_vec());

        let binary = write(&dir, "binary.bin", b"ab\0cd\nnox\n");
        assert_eq!(read_end(&binary, 2).unwrap(), b"ab\0cd\nnox\n".to_vec());
    }

    #[test]
    fn the_tail_of_a_long_file_walks_back_over_blocks() {
        let dir = temp_dir();
        let body = lines_body(3000);
        let path = write(&dir, "many.txt", body.as_bytes());
        let expected: String = (2991..=3000).map(|i| format!("line {i}\n")).collect();
        assert_eq!(text_of(&read_end(&path, 10).unwrap()), expected);
        assert_eq!(
            read_end(&path, 3000).unwrap(),
            body.as_bytes().to_vec(),
            "the whole file, across many blocks"
        );
        let expected: String = (2..=3000).map(|i| format!("line {i}\n")).collect();
        assert_eq!(
            text_of(&read_end(&path, 2999).unwrap()),
            expected,
            "one line short of the whole file"
        );
        let expected: String = (1..=10).map(|i| format!("line {i}\n")).collect();
        assert_eq!(
            text_of(&read_start(&path, 10).unwrap()),
            expected,
            "the other end of the same file"
        );
    }

    #[test]
    fn the_tail_of_a_file_reads_a_line_wider_than_a_block() {
        let dir = temp_dir();
        let line = "y".repeat(60_000);
        let body = format!("first\n{line}\nline three\n");
        let path = write(&dir, "wide.txt", body.as_bytes());
        assert_eq!(
            text_of(&read_end(&path, 3).unwrap()),
            body,
            "a window whose first line sits inside a block"
        );
        assert_eq!(
            text_of(&read_end(&path, 2).unwrap()),
            format!("{line}\nline three\n")
        );

        let huge = write(&dir, "huge.txt", "z".repeat(200_000).as_bytes());
        assert_eq!(
            text_of(&read_end(&huge, 1).unwrap()),
            "z".repeat(200_000),
            "one unterminated line longer than a block"
        );
        let newline_ended = format!("{}\n", "z".repeat(200_000));
        let with_lf = write(&dir, "huge-lf.txt", newline_ended.as_bytes());
        assert_eq!(text_of(&read_end(&with_lf, 1).unwrap()), newline_ended);
    }

    #[test]
    fn the_tail_of_a_file_keeps_wide_characters() {
        let dir = temp_dir();
        let body = "Một\nHai\nBa\nBốn\n";
        let path = write(&dir, "vi.txt", body.as_bytes());
        assert_eq!(text_of(&read_end(&path, 2).unwrap()), "Ba\nBốn\n");
        assert_eq!(text_of(&read_end(&path, 4).unwrap()), body);
    }

    #[test]
    fn the_tail_of_a_missing_file_names_it_at_any_count() {
        let dir = temp_dir();
        let path = dir.path().join("gone.txt");
        let error = read_end(&path, 3).unwrap_err().to_string();
        assert!(error.contains("gone.txt"), "names the path: {error}");
        let error = read_end(&path, 0).unwrap_err().to_string();
        assert!(
            error.contains("gone.txt"),
            "a count of zero still opens the file: {error}"
        );
    }

    #[test]
    fn the_tail_of_a_marked_utf16_file_is_the_tail_of_its_text() {
        let dir = temp_dir();
        let body = "Một\nHai\nBa\nBốn\nNăm\n";
        for big_endian in [false, true] {
            let path = write(
                &dir,
                &format!("tail-mark-{big_endian}.txt"),
                &utf16_payload(body, big_endian),
            );
            assert_eq!(text_of(&read_end(&path, 1).unwrap()), "Năm\n");
            assert_eq!(text_of(&read_end(&path, 2).unwrap()), "Bốn\nNăm\n");
            assert_eq!(
                text_of(&read_end(&path, 9).unwrap()),
                body,
                "a count past the file reads the whole file"
            );
            assert!(read_end(&path, 0).unwrap().is_empty());
        }
    }

    #[test]
    fn the_tail_of_a_payload_in_hand_uses_the_same_accounting() {
        // The path a stream takes, exercised on a buffer: nothing to seek back
        // from, so the window is cut out of what came back.
        let body: &[u8] = b"one\ntwo\nthree\n";
        assert_eq!(tail_offset(body, 2), 4);
        assert_eq!(&body[tail_offset(body, 2)..], b"two\nthree\n");
        assert_eq!(tail_offset(body, 0), 0);
        assert_eq!(tail_offset(body, 9), 0);
        assert_eq!(tail_offset(b"", 3), 0);
        assert_eq!(tail_offset(b"\n", 1), 0, "one empty line");
        assert_eq!(tail_offset(b"a\n\n", 1), 2, "the last line is empty");
        assert_eq!(&b"a\n\n"[tail_offset(b"a\n\n", 1)..], b"\n");
    }

    // ---- numbering -----------------------------------------------------

    #[test]
    fn numbering_a_file_puts_a_right_aligned_number_before_each_line() {
        let dir = temp_dir();
        let path = write(&dir, "a.txt", b"one\ntwo\nthree\n");
        let text = fs::read_to_string(&path).expect("the fixture decodes");
        assert_eq!(
            read_numbered(&text, 6, "\t", 1, false),
            "     1\tone\n     2\ttwo\n     3\tthree\n"
        );
        assert_eq!(
            read_numbered(&text, 2, " ", 10, false),
            "10 one\n11 two\n12 three\n",
            "the field is the width asked for and the count starts at first"
        );
        assert_eq!(
            read_numbered(&text, 2, ": ", 1, false),
            " 1: one\n 2: two\n 3: three\n",
            "the separator is verbatim"
        );
    }

    #[test]
    fn numbering_nothing_is_nothing() {
        assert_eq!(read_numbered("", 6, "\t", 1, false), "");
        assert_eq!(read_numbered("", 6, "\t", 1, true), "");
    }

    #[test]
    fn numbering_gives_a_line_the_newline_it_needs() {
        assert_eq!(
            read_numbered("one\ntwo", 6, "\t", 1, false),
            "     1\tone\n     2\ttwo\n"
        );
        // A newline on its own is one empty line, and an empty line is blank.
        assert_eq!(
            read_numbered("\n", 2, "\t", 1, false),
            "  \t\n",
            "a blank line keeps its columns"
        );
        assert_eq!(read_numbered("\n", 2, "\t", 1, true), " 1\t\n");
    }

    #[test]
    fn numbering_drops_carriage_returns() {
        assert_eq!(
            read_numbered("one\r\ntwo\r\n", 6, "\t", 1, false),
            "     1\tone\n     2\ttwo\n"
        );
        assert_eq!(
            read_numbered("one\r\r\n", 6, "\t", 1, false),
            "     1\tone\n",
            "every trailing carriage return of the line goes"
        );
    }

    #[test]
    fn numbering_a_blank_line_depends_on_being_asked() {
        let text = "one\n\n   \ntwo\n";
        assert_eq!(
            read_numbered(text, 3, "\t", 1, false),
            "  1\tone\n   \t\n   \t   \n  2\ttwo\n",
            "a blank line keeps its columns and takes no number"
        );
        assert_eq!(
            read_numbered(text, 3, "\t", 1, true),
            "  1\tone\n  2\t\n  3\t   \n  4\ttwo\n"
        );
    }

    #[test]
    fn numbering_clamps_the_field_width() {
        let narrow = read_numbered("x\n", 0, "\t", 1, false);
        assert_eq!(narrow, "1\tx\n", "a width below one is one column");

        let wide = read_numbered("x\n", usize::MAX, "\t", 1, false);
        assert_eq!(wide, format!("{}1\tx\n", " ".repeat(MAX_FORMAT_WIDTH - 1)));
        assert_eq!(wide.len(), MAX_FORMAT_WIDTH + 3);

        // A number wider than the field is printed whole, never cut.
        let long = read_numbered("x\n", 1, "\t", 1234, false);
        assert_eq!(long, "1234\tx\n");
    }

    #[test]
    fn numbering_saturates_at_the_largest_number() {
        let text: String = (0..3).map(|_| "x\n").collect();
        let numbered = read_numbered(&text, 4, "\t", usize::MAX - 1, false);
        assert_eq!(
            numbered,
            format!(
                "{}\tx\n{}\tx\n{}\tx\n",
                usize::MAX - 1,
                usize::MAX,
                usize::MAX
            )
        );
    }

    #[test]
    fn numbering_keeps_wide_characters() {
        let text = "Tôi đang làm việc ở đây\nDòng thứ hai\n";
        assert_eq!(
            read_numbered(text, 2, "\t", 1, false),
            " 1\tTôi đang làm việc ở đây\n 2\tDòng thứ hai\n"
        );
    }

    // ---- counting ------------------------------------------------------

    #[test]
    fn counting_reports_every_column() {
        let dir = temp_dir();
        let path = write(&dir, "a.txt", b"hello world\nsecond line here\n");
        assert_eq!(
            count_file(&path).unwrap(),
            Counts {
                lines: 2,
                words: 5,
                bytes: 29,
                chars: 29,
                ends_with_newline: true,
            }
        );
    }

    #[test]
    fn counting_an_empty_file_reports_zeroes() {
        let dir = temp_dir();
        let path = write(&dir, "empty.txt", b"");
        assert_eq!(count_file(&path).unwrap(), Counts::default());
        assert!(!count_file(&path).unwrap().ends_with_newline);
    }

    #[test]
    fn counting_does_not_add_an_unterminated_last_line() {
        let dir = temp_dir();
        let path = write(&dir, "bare.txt", b"a\nb");
        let counts = count_file(&path).unwrap();
        assert_eq!(counts.lines, 1, "only the newline byte is counted");
        assert_eq!(counts.words, 2);
        assert_eq!(counts.bytes, 3);
        assert_eq!(counts.chars, 3);
        assert!(!counts.ends_with_newline);
    }

    #[test]
    fn counting_treats_a_carriage_return_as_a_word_break() {
        let dir = temp_dir();
        let path = write(&dir, "crlf.txt", b"a\r\nb\r\n");
        let counts = count_file(&path).unwrap();
        assert_eq!(counts.lines, 2);
        assert_eq!(counts.words, 2);
        assert_eq!(counts.bytes, 6);
        assert_eq!(counts.chars, 6);
        assert!(counts.ends_with_newline);
    }

    #[test]
    fn counting_takes_the_byte_count_from_the_files_length() {
        let dir = temp_dir();
        let body = "Tôi đang làm việc ở đây\nDòng thứ hai có dấu\n";
        let path = write(&dir, "vi.txt", body.as_bytes());
        let counts = count_file(&path).unwrap();
        assert_eq!(
            counts.bytes,
            usize::try_from(fs::metadata(&path).unwrap().len()).unwrap(),
            "the byte column is the file's own length"
        );
        assert_eq!(counts.lines, 2);
        assert_eq!(counts.words, 11);
        assert_eq!(counts.chars, body.chars().count());
        assert!(counts.chars < counts.bytes, "diacritics cost more bytes");
    }

    #[test]
    fn counting_a_line_wider_than_a_block() {
        let dir = temp_dir();
        let line = "q".repeat(60_000);
        let path = write(&dir, "wide.txt", format!("{line}\n").as_bytes());
        let counts = count_file(&path).unwrap();
        assert_eq!(counts.lines, 1);
        assert_eq!(counts.words, 1);
        assert_eq!(counts.bytes, 60_001);
        assert_eq!(counts.chars, 60_001);
        assert!(counts.ends_with_newline);

        let bare = write(&dir, "wide-bare.txt", line.as_bytes());
        let counts = count_file(&bare).unwrap();
        assert_eq!((counts.lines, counts.words, counts.bytes), (0, 1, 60_000));
        assert!(!counts.ends_with_newline);
    }

    #[test]
    fn counting_keeps_a_wide_character_across_a_block_boundary() {
        let dir = temp_dir();
        // Plain bytes up to the last byte of the first block, then a three-byte
        // character whose first byte is that last byte.
        let mut body = vec![b'a'; BLOCK_BYTES - 1];
        body.extend_from_slice("\u{1ebf}".as_bytes());
        assert_eq!(body[BLOCK_BYTES - 1], 0xe1, "the character must straddle");
        let path = write(&dir, "straddle.txt", &body);
        let counts = count_file(&path).unwrap();
        assert_eq!(counts.chars, BLOCK_BYTES, "the block's letters and one");
        assert_eq!(counts.words, 1, "the split word is still one word");
        assert_eq!(counts.bytes, BLOCK_BYTES + 2);
        assert_eq!(counts.lines, 0);
        assert!(!counts.ends_with_newline);
    }

    #[test]
    fn counting_a_cut_short_character_is_one_character() {
        let dir = temp_dir();
        let path = write(&dir, "cut.txt", &[b'a', 0xe1]);
        let counts = count_file(&path).unwrap();
        assert_eq!(counts.chars, 2, "a letter and one cut-short character");
        assert_eq!(counts.bytes, 2);
        assert_eq!(counts.words, 1);
    }

    #[test]
    fn counting_charges_one_character_per_bad_run() {
        let dir = temp_dir();
        let path = write(&dir, "bad.txt", &[0xff, 0xfe, b'\n']);
        let counts = count_file(&path).unwrap();
        assert_eq!(counts.chars, 3, "two bad runs and the newline");
        assert_eq!(counts.lines, 1);
        assert_eq!(counts.words, 1);
        assert!(counts.ends_with_newline);
    }

    #[test]
    fn counting_refuses_a_binary_sample() {
        let dir = temp_dir();
        // The wording and the length every other reader uses: the file's own.
        let body = b"\x7fELF\x00\x01\x02\n";
        let path = write(&dir, "blob.bin", body);
        let error = count_file(&path).unwrap_err().to_string();
        assert_eq!(
            error,
            format!(
                "{} looks like a binary file ({} bytes)",
                path.display(),
                body.len()
            )
        );

        // One NUL on the last byte of the sample is enough.
        let mut inside = vec![b'a'; BINARY_PROBE_BYTES - 1];
        inside.push(0);
        let path = write(&dir, "nul-inside.bin", &inside);
        assert_eq!(
            count_file(&path).unwrap_err().to_string(),
            format!(
                "{} looks like a binary file ({} bytes)",
                path.display(),
                inside.len()
            )
        );

        // A NUL past the sample is not sampled, so the file is counted as text.
        let mut outside = vec![b'a'; BINARY_PROBE_BYTES];
        outside.push(0);
        let path = write(&dir, "nul-outside.txt", &outside);
        let counts = count_file(&path).expect("a NUL past the sample is not sampled");
        assert_eq!(counts.bytes, outside.len());
        assert_eq!(counts.chars, outside.len(), "the NUL is one character");
    }

    #[test]
    fn counting_a_marked_utf16_file_is_not_a_binary_refusal() {
        let dir = temp_dir();
        // Half of this payload's bytes are NULs and it is text: the mark decides,
        // so the counter counts it instead of refusing it.
        let mut body = vec![0xFF, 0xFE];
        for unit in "Một hai\nba\n".encode_utf16() {
            body.extend_from_slice(&unit.to_le_bytes());
        }
        let path = write(&dir, "utf16-marked.txt", &body);

        let counts = count_file(&path).expect("a marked payload is text");
        assert_eq!(counts.lines, 2);
        assert_eq!(counts.chars, "Một hai\nba\n".chars().count());
        assert_eq!(counts.words, 3);
        assert!(counts.ends_with_newline);
        assert_eq!(counts.bytes, body.len());

        // A mark in front of a body that is not UTF-16 text is still refused, with
        // the length of what was read.
        let marked_blob = [0xFF, 0xFE, 0x00, 0x00, 0x41, 0x00];
        let path = write(&dir, "marked-blob.bin", &marked_blob);
        assert_eq!(
            count_file(&path).unwrap_err().to_string(),
            format!(
                "{} looks like a binary file ({} bytes)",
                path.display(),
                marked_blob.len()
            )
        );
    }

    #[test]
    fn counting_a_marked_utf16_file_counts_its_text() {
        let dir = temp_dir();
        let body: String = (1..=30)
            .map(|i| format!("Dòng số {i}: tiếng Việt có dấu\n"))
            .collect();
        let payload = utf16_payload(&body, false);
        let path = write(&dir, "utf16.txt", &payload);

        let counts = count_file(&path).unwrap();
        let (lines, words, chars, ends) = decoded_columns(&payload);
        assert_eq!(counts.lines, lines, "the text's newlines");
        assert_eq!(counts.words, words, "the text's words");
        assert_eq!(counts.chars, chars, "the text's scalars");
        assert_eq!(counts.ends_with_newline, ends, "the text's last character");
        assert!(
            counts.ends_with_newline,
            "every line of the fixture is terminated, half-newline bytes or not"
        );
        assert_eq!(
            counts.bytes,
            usize::try_from(fs::metadata(&path).unwrap().len()).unwrap(),
            "the byte column is the file's own length"
        );

        // What a caller that adds one for an unterminated last line must report.
        let reported = counts.lines + usize::from(counts.bytes > 0 && !counts.ends_with_newline);
        assert_eq!(reported, 30);
    }

    #[test]
    fn counting_counts_every_bad_run_across_a_block_boundary() {
        let dir = temp_dir();
        // A run that looks like the start of a character, cut short by a byte
        // inside the same block, and a continuation byte at the start of the next
        // block. Carrying the run over the boundary would let those bytes join
        // into one character, which would lose a repair.
        let mut body = vec![b'a'; BLOCK_BYTES - 3];
        body.extend_from_slice(&[0xE1, 0x80]);
        body.push(b'A');
        body.push(0x80);
        body.extend_from_slice("Dòng cuối\n".as_bytes());
        let path = write(&dir, "boundary.txt", &body);

        let counts = count_file(&path).unwrap();
        let (lines, words, chars, ends) = decoded_columns(&body);
        assert_eq!(counts.chars, chars, "every bad run costs one character");
        assert_eq!(counts.lines, lines);
        assert_eq!(counts.words, words);
        assert_eq!(counts.ends_with_newline, ends);
    }

    #[test]
    fn a_bad_run_cut_inside_its_block_is_not_carried_over() {
        // The same boundary, driven straight at the scan: `0xE1 0x80` is openable
        // but the `A` after it cuts it short, so the continuation byte that opens
        // the next block must not join it.
        let mut scan = TextScan::default();
        scan.feed(&[b'x', 0xE1, 0x80, b'A']);
        scan.feed(&[0x80, b'y']);
        let counts = scan.finish();

        let truth = crate::decode::decode(&[b'x', 0xE1, 0x80, b'A', 0x80, b'y']).text;
        assert_eq!(counts.chars, truth.chars().count());
        assert_eq!(counts.chars, 5, "x, two repairs, A, a repair, y");
        assert_eq!(counts.words, 1, "nothing here is whitespace");
    }

    #[test]
    fn a_character_split_by_a_block_boundary_is_still_one_character() {
        let mut scan = TextScan::default();
        scan.feed(&[b'a', 0xE1, 0xBA]);
        scan.feed(&[0xBF, b'b']);
        let counts = scan.finish();

        let truth = crate::decode::decode(&[b'a', 0xE1, 0xBA, 0xBF, b'b']).text;
        assert_eq!(counts.chars, truth.chars().count());
        assert_eq!(counts.chars, 3, "a, ế, b");
    }

    #[test]
    fn every_column_agrees_with_the_decoded_text() {
        let dir = temp_dir();
        let cases: [(&str, Vec<u8>); 5] = [
            ("plain.txt", b"one two\nthree\n".to_vec()),
            ("crlf.txt", b"a\r\nb\r\n\r\n".to_vec()),
            ("bare.txt", b"no terminator here".to_vec()),
            (
                "latin1.txt",
                vec![b'c', b'a', b'f', 0xE9, b' ', 0xFF, b'\n'],
            ),
            ("utf16.txt", utf16_payload("Một hai\nba\n", true)),
        ];
        for (name, bytes) in cases {
            let path = write(&dir, name, &bytes);
            let counts = count_file(&path).unwrap();
            let (lines, words, chars, ends) = decoded_columns(&bytes);
            assert_eq!(counts.lines, lines, "lines of {name}");
            assert_eq!(counts.words, words, "words of {name}");
            assert_eq!(counts.chars, chars, "chars of {name}");
            assert_eq!(counts.ends_with_newline, ends, "end of {name}");
            assert_eq!(counts.bytes, bytes.len(), "bytes of {name}");
        }
    }

    #[test]
    fn a_count_of_a_utf16_file_does_not_need_the_text_decoded_by_the_caller() {
        // The byte column is the metadata's, so it is available without a decode;
        // this pins the number a caller that never reads the file would take.
        let dir = temp_dir();
        let body = "Một\nHai\n";
        let payload = utf16_payload(body, false);
        let path = write(&dir, "length.txt", &payload);
        assert_eq!(
            count_file(&path).unwrap().bytes,
            usize::try_from(fs::metadata(&path).unwrap().len()).unwrap()
        );
        assert_eq!(
            count_file(&path).unwrap().bytes,
            payload.len(),
            "the mark and the code units, not the characters"
        );
    }

    #[test]
    fn counting_a_missing_file_names_it() {
        let dir = temp_dir();
        let path = dir.path().join("gone.txt");
        let error = count_file(&path).unwrap_err().to_string();
        assert!(error.contains("gone.txt"), "names the path: {error}");
    }

    // ---- reading as text -----------------------------------------------

    #[test]
    fn text_reading_returns_the_files_text() {
        let dir = temp_dir();
        let path = write(&dir, "a.txt", b"one\ntwo\n");
        let text = read_text(&path).unwrap();
        assert_eq!(text.text, "one\ntwo\n");
        assert_eq!(text.lossy_sequences, 0);

        let empty = write(&dir, "empty.txt", b"");
        let text = read_text(&empty).unwrap();
        assert!(text.text.is_empty(), "empty is an answer, not an error");
        assert_eq!(text.lossy_sequences, 0);
    }

    #[test]
    fn text_reading_keeps_bytes_it_has_no_reason_to_change() {
        let dir = temp_dir();
        let bare = write(&dir, "bare.txt", b"one\ntwo");
        assert_eq!(read_text(&bare).unwrap().text, "one\ntwo");
        let crlf = write(&dir, "crlf.txt", b"one\r\ntwo\r\n");
        assert_eq!(
            read_text(&crlf).unwrap().text,
            "one\r\ntwo\r\n",
            "the decoder keeps the bytes; only the printers drop a CR"
        );
        let wide = write(&dir, "vi.txt", "Tôi ở đây\n".as_bytes());
        assert_eq!(read_text(&wide).unwrap().text, "Tôi ở đây\n");
    }

    #[test]
    fn text_reading_repairs_a_file_that_is_not_utf8_instead_of_failing() {
        let dir = temp_dir();
        // "café" written in a single-byte encoding: the é is one lone 0xE9.
        let path = write(&dir, "latin1.txt", &[b'c', b'a', b'f', 0xE9, b'\n']);
        let text = read_text(&path).unwrap();
        assert_eq!(text.text, "caf\u{fffd}\n");
        assert_eq!(text.lossy_sequences, 1, "one repair, not an error");
    }

    #[test]
    fn text_reading_refuses_a_binary_file() {
        let dir = temp_dir();
        let body = vec![b'a', b'b', 0x00, 0xff, b'\n'];
        let path = write(&dir, "binary.bin", &body);
        let error = read_text(&path).unwrap_err().to_string();
        assert_eq!(
            error,
            format!("{} looks like a binary file (5 bytes)", path.display())
        );

        // A NUL past the sample is not in the sample, so this payload is a text
        // file with an odd byte in it rather than a refused blob: one window
        // decides, and it is the window the whole crate samples.
        let late = write(&dir, "late.txt", &{
            let mut body = vec![b'a'; BINARY_PROBE_BYTES];
            body.push(0);
            body
        });
        let text = read_text(&late).unwrap();
        assert_eq!(text.text.chars().count(), BINARY_PROBE_BYTES + 1);
        assert!(text.text.contains('\u{0}'));
    }

    #[test]
    fn text_reading_accepts_a_marked_utf16_file() {
        let dir = temp_dir();
        let mut body = vec![0xFF, 0xFE];
        for unit in "hello\n".encode_utf16() {
            body.extend_from_slice(&unit.to_le_bytes());
        }
        let path = write(&dir, "utf16.txt", &body);
        let text = read_text(&path).unwrap();
        assert_eq!(text.text, "hello\n");
        assert_eq!(text.lossy_sequences, 0);
    }

    #[test]
    fn text_reading_of_a_missing_file_says_so() {
        let dir = temp_dir();
        let path = dir.path().join("gone.txt");
        let error = read_text(&path).unwrap_err().to_string();
        assert!(
            error.starts_with(&format!("cannot read {}: ", path.display())),
            "the caller prefixes its tool name: {error}"
        );
    }

    #[test]
    fn a_file_is_one_line_per_newline() {
        // The splitting rule the numbered printer and the range reader share.
        let cases: [(&str, &[&str]); 6] = [
            ("", &[]),
            ("\n", &[""]),
            ("a", &["a"]),
            ("a\n", &["a"]),
            ("a\nb", &["a", "b"]),
            ("a\n\nb\n", &["a", "", "b"]),
        ];
        for (text, wanted) in cases {
            let got: Vec<&str> = lines_of(text).collect();
            assert_eq!(got, wanted, "for {text:?}");
        }
        assert_eq!(
            lines_of("a\r\nb\r\r\n").collect::<Vec<_>>(),
            vec!["a", "b"],
            "carriage returns go, however many"
        );
    }
}
