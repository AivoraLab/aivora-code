//! Shared model-facing output budget. Every tool result that can be
//! large passes through here so one call cannot flood the context.
//! Truncation is always announced in-band, with a hint on how to
//! narrow the next call.
//!
//! The budget is the same sixteen kibibytes `shell` gives a command, for the same
//! reason: whatever a tool shows is sent again with every request that follows,
//! so a result the model did not need costs tokens for the rest of the session.
//! What does not fit is not lost — it is written to the state directory and the
//! notice says where, so the next call can read the part it wants.

use crate::state;

/// Hard caps for a single tool result sent back to the model.
///
/// The same size as `shell`'s output budget, so one rule covers every tool that
/// can answer with a lot of text.
pub const MAX_BYTES: usize = 16 * 1024;
pub const MAX_LINES: usize = 2_000;
/// The longest line a result carries. A file of one long line — a minified
/// bundle, a single JSON dump — would otherwise spend the whole budget on text
/// nobody reads line by line.
pub const MAX_LINE_CHARS: usize = 2_000;
/// Room inside [`MAX_BYTES`] for the notice that reports the cut. A spill path is
/// about a hundred characters and the sentence around it another two hundred, so
/// this is a comfortable ceiling rather than a measured one: a state directory
/// whose path is longer than the reserve lets a cut result pass the budget by the
/// difference, which is the right way round — the model should learn where the
/// rest of its output is.
const NOTICE_RESERVE: usize = 400;

/// Keep the head of `text` within budget (used by the line readers and the job
/// output: everything whose useful part is the start).
///
/// What does not fit is cut at the head, and the whole of the original is written
/// to a spill file whose path goes in the notice, next to the tool that reads a
/// range of it. `hint` tells the model how to ask for less next time.
pub fn truncate_head(text: &str, hint: &str) -> String {
    bounded_head(text, hint, None)
}

/// [`truncate_head`] with every line longer than [`MAX_LINE_CHARS`] clipped
/// first.
///
/// The pass a tool uses when it shows what it found rather than answering a
/// question: `read_file`, a listing, a search result. One minified line must not
/// be able to spend the whole budget on text nobody reads line by line, and a
/// tool that legitimately shows one long line on purpose — `read_lines`, asked
/// for that line — keeps [`truncate_head`] and its own per-line cut.
pub fn truncate_head_clipped(text: &str, hint: &str) -> String {
    bounded_head(text, hint, clip_long_lines(text))
}

fn bounded_head(text: &str, hint: &str, clipped: Option<(String, usize)>) -> String {
    if clipped.is_none() && fits(text) {
        return text.to_string();
    }
    let (bounded, clipped_lines) = match clipped {
        Some((bounded, clipped_lines)) => (bounded, clipped_lines),
        None => (text.to_string(), 0usize),
    };
    let total_lines = count_lines(text);
    let room = MAX_BYTES.saturating_sub(NOTICE_RESERVE);
    let mut kept = String::new();
    let mut kept_lines = 0usize;
    for line in bounded.split_inclusive('\n') {
        if kept_lines >= MAX_LINES || kept.len() + line.len() > room {
            break;
        }
        kept.push_str(line);
        kept_lines += 1;
    }
    if kept.is_empty() {
        // A single line longer than the whole budget, after clipping: cut it by
        // bytes.
        kept = cut_bytes(&bounded, room).to_string();
        kept_lines = 1;
    }
    if !kept.ends_with('\n') {
        kept.push('\n');
    }

    let mut notice = format!(
        "[truncated: showing first {} of {} lines ({} of {} bytes).",
        kept_lines,
        total_lines,
        kept.len(),
        text.len()
    );
    if clipped_lines > 0 {
        notice.push_str(&format!(
            " {clipped_lines} line(s) longer than {MAX_LINE_CHARS} characters were clipped."
        ));
    }
    if let Some(path) = state::spill(text.as_bytes()) {
        notice.push_str(&format!(
            " The whole of it is saved to {}; the read_lines tool reads any range of it, \
             given that path and the line numbers.",
            path.display()
        ));
    }
    notice.push(' ');
    notice.push_str(hint);
    notice.push(']');
    kept.push_str(&notice);
    kept
}

/// Clip every line longer than [`MAX_LINE_CHARS`], and answer how many were
/// clipped. `None` means the text has no such line and does not need copying at
/// all, which is the common case.
fn clip_long_lines(text: &str) -> Option<(String, usize)> {
    if !text
        .split('\n')
        .any(|line| line.chars().count() > MAX_LINE_CHARS)
    {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut clipped = 0usize;
    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        if body.chars().count() <= MAX_LINE_CHARS {
            out.push_str(line);
            continue;
        }
        // Counted in characters, so a Vietnamese line or one with an emoji is cut
        // where a reader would cut it and never inside a character.
        out.extend(body.chars().take(MAX_LINE_CHARS));
        out.push_str(" ... [line clipped]");
        if line.ends_with('\n') {
            out.push('\n');
        }
        clipped += 1;
    }
    Some((out, clipped))
}

/// A text too long for the budget, cut into the two parts of it a caller keeps.
///
/// Both parts are cut on a line boundary where one falls inside the budget, so
/// neither starts nor ends mid-line: a head that stopped half-way through a line
/// would read as a line the command never printed, and a tail that started
/// half-way through one reads the same way.
pub(crate) struct HeadAndTail {
    /// The beginning of the text, at most the head budget.
    pub head: String,
    /// The end of the text, at most the tail budget.
    pub tail: String,
    /// Bytes removed between the two, which no longer reach the model.
    pub cut_bytes: usize,
    /// Lines removed between the two, for the notice.
    pub cut_lines: usize,
}

/// Split `text` into a head of at most `head_max` bytes and a tail of at most
/// `tail_max`, or answer `None` when the whole of it fits in both halves.
///
/// This is the shape `shell` uses: a command's answer is usually at its end — the
/// error, the count, the summary — but the start says what ran and what the
/// command was working on, so both ends are kept and the middle is what gets
/// spilled. The caller keeps its own byte budget for the line that reports the
/// cut, which is why the two maxima are passed in rather than being one number.
pub(crate) fn head_and_tail(text: &str, head_max: usize, tail_max: usize) -> Option<HeadAndTail> {
    if text.len() <= head_max + tail_max {
        return None;
    }
    let head = head_at_line(text, head_max);
    let tail = tail_at_line(text, tail_max);
    let middle = &text[head.len()..text.len() - tail.len()];
    Some(HeadAndTail {
        head: head.to_string(),
        tail: tail.to_string(),
        cut_bytes: middle.len(),
        cut_lines: middle.bytes().filter(|byte| *byte == b'\n').count(),
    })
}

/// The longest prefix of `text` within `max` bytes that ends at a line ending,
/// or a plain byte cut when the window holds no line ending at all.
fn head_at_line(text: &str, max: usize) -> &str {
    let cut = cut_bytes(text, max);
    match cut.rfind('\n') {
        Some(end) => &cut[..=end],
        None => cut,
    }
}

/// The longest suffix of `text` within `max` bytes that starts at a line
/// beginning, or a plain byte cut when the window holds no line beginning.
fn tail_at_line(text: &str, max: usize) -> &str {
    let cut = cut_bytes_tail(text, max);
    match cut.find('\n') {
        Some(start) => &cut[start + 1..],
        None => cut,
    }
}

fn fits(text: &str) -> bool {
    text.len() <= MAX_BYTES && count_lines(text) <= MAX_LINES
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let n = text.matches('\n').count();
    if text.ends_with('\n') {
        n
    } else {
        n + 1
    }
}

/// Longest prefix of `text` within `max` bytes, on a char boundary.
///
/// Shared with `lines::read_lines`, which cuts a single over-long line
/// that no line budget can hold, so the cut there cannot split a
/// character either.
pub(crate) fn cut_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Longest suffix of `text` within `max` bytes, on a char boundary.
fn cut_bytes_tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}
