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

/// Keep the tail of `text` within budget (used by `shell`, where the
/// interesting part is usually at the end). Returns the kept text
/// plus whether anything was dropped, so the caller can spill the
/// full output to a file and name it in the notice.
pub fn truncate_tail(text: &str, max_bytes: usize, max_lines: usize) -> (String, bool) {
    if text.len() <= max_bytes && count_lines(text) <= max_lines {
        return (text.to_string(), false);
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut start = lines.len();
    let mut bytes = 0usize;
    while start > 0 {
        let line = lines[start - 1];
        if lines.len() - (start - 1) > max_lines || bytes + line.len() > max_bytes {
            break;
        }
        bytes += line.len();
        start -= 1;
    }
    if start == lines.len() {
        // Last line alone exceeds the budget: keep its final bytes.
        let tail = cut_bytes_tail(text, max_bytes);
        return (tail.to_string(), true);
    }
    (lines[start..].concat(), true)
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
