//! Shared model-facing output budget. Every tool result that can be
//! large passes through here so one call cannot flood the context.
//! Truncation is always announced in-band, with a hint on how to
//! narrow the next call.

/// Hard caps for a single tool result sent back to the model.
pub const MAX_BYTES: usize = 50_000;
pub const MAX_LINES: usize = 2_000;

/// Keep the head of `text` within budget (used by `read_file`, the line
/// readers, `list_symbols`, the discovery tools and `update_todos`:
/// everything whose useful part is the start).
/// `hint` tells the model how to ask for less next time.
pub fn truncate_head(text: &str, hint: &str) -> String {
    if fits(text) {
        return text.to_string();
    }
    let total_lines = count_lines(text);
    let mut kept = String::new();
    let mut kept_lines = 0usize;
    for line in text.split_inclusive('\n') {
        if kept_lines >= MAX_LINES || kept.len() + line.len() > MAX_BYTES {
            break;
        }
        kept.push_str(line);
        kept_lines += 1;
    }
    if kept.is_empty() {
        // A single line longer than the whole budget: cut it by bytes.
        kept = cut_bytes(text, MAX_BYTES).to_string();
        kept_lines = 1;
    }
    if !kept.ends_with('\n') {
        kept.push('\n');
    }
    kept.push_str(&format!(
        "[truncated: showing first {} of {} lines ({} of {} bytes). {}]",
        kept_lines,
        total_lines,
        kept.len(),
        text.len(),
        hint
    ));
    kept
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
