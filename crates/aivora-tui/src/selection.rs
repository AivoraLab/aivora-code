//! Drag selection and the clipboard.
//!
//! The app reports the mouse, so the terminal will not paint a selection for
//! it: a drag is tracked here, drawn over the painted cells, and turned into
//! text when it is released. The cells are screen coordinates, so a selection
//! covers what was on screen when it was made (a scroll moves the transcript
//! under it, not the selection).
//!
//! Anchoring a selection to document rows would survive scrolling, at the price
//! of an off-screen re-render to extract it. Screen cells are the smaller
//! machine: enough to copy what the reader is looking at, and honest about it —
//! the selection covers the cells that were on screen when it was made.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::{SELECT_BG, SELECT_TEXT};

/// A drag: where it started, where the pointer is now, both in screen cells.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Selection {
    anchor: (u16, u16),
    head: (u16, u16),
}

impl Selection {
    pub fn new(x: u16, y: u16) -> Self {
        Self {
            anchor: (x, y),
            head: (x, y),
        }
    }

    pub fn extend(&mut self, x: u16, y: u16) {
        self.head = (x, y);
    }

    /// Nothing a reader would call a selection: a click, or a one-cell twitch.
    pub fn collapsed(&self) -> bool {
        self.anchor == self.head
    }

    /// Top-left and bottom-right corners, whichever way the drag went.
    pub fn bounds(&self) -> ((u16, u16), (u16, u16)) {
        let (anchor, head) = (self.anchor, self.head);
        if (anchor.1, anchor.0) <= (head.1, head.0) {
            (anchor, head)
        } else {
            (head, anchor)
        }
    }

    /// The text under the drag: whole rows between the corners, cut to the
    /// columns on the first and last, trailing padding dropped.
    pub fn text(&self, rows: &[String], top: u16) -> String {
        let (from, to) = self.bounds();
        let mut out: Vec<String> = Vec::new();
        for y in from.1..=to.1 {
            // A row above the view has no index here; folding it onto row 0
            // would copy the wrong line.
            let Some(relative) = y.checked_sub(top) else {
                continue;
            };
            let Some(row) = rows.get(relative as usize) else {
                continue;
            };
            let chars: Vec<char> = row.chars().collect();
            let start = if y == from.1 { from.0 as usize } else { 0 };
            let end = if y == to.1 {
                (to.0 as usize + 1).min(chars.len())
            } else {
                chars.len()
            };
            if start >= chars.len() {
                continue;
            }
            let piece: String = chars[start..end.max(start)].iter().collect();
            out.push(piece.trim_end().to_string());
        }
        out.join("\n").trim_end().to_string()
    }

    /// Paint the highlight over the cells the drag covers.
    pub fn paint(&self, buffer: &mut Buffer, area: Rect) {
        let (from, to) = self.bounds();
        let style = Style::default()
            .bg(SELECT_BG.color())
            .fg(SELECT_TEXT.color());
        for y in from.1..=to.1 {
            if y < area.y || y >= area.bottom() {
                continue;
            }
            let start = if y == from.1 { from.0 } else { area.x };
            let end = if y == to.1 {
                to.0
            } else {
                area.right().saturating_sub(1)
            };
            for x in start..=end {
                if let Some(cell) = buffer.cell_mut((x, y)) {
                    cell.set_style(style);
                }
            }
        }
    }
}

/// Put `text` on the system clipboard.
///
/// A helper process first, then OSC 52 through the terminal: the escape works
/// over SSH and in terminals that own the clipboard, and costs nothing when a
/// helper already succeeded. No clipboard crate, no background task.
pub fn copy(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    if helper_copy(text) {
        return true;
    }
    osc52(text)
}

/// The platform's own tool, whatever is installed.
fn helper_copy(text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[cfg(windows)]
    let helpers: &[&[&str]] = &[&["clip"]];
    #[cfg(target_os = "macos")]
    let helpers: &[&[&str]] = &[&["pbcopy"]];
    #[cfg(all(unix, not(target_os = "macos")))]
    let helpers: &[&[&str]] = &[
        &["wl-copy"],
        &["xclip", "-selection", "clipboard"],
        &["xsel", "--clipboard", "--input"],
    ];

    for helper in helpers {
        let (program, args) = match helper.split_first() {
            Some(parts) => parts,
            None => continue,
        };
        let spawned = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = spawned else { continue };
        if let Some(stdin) = child.stdin.as_mut() {
            if stdin.write_all(text.as_bytes()).is_err() {
                continue;
            }
        }
        // Closing stdin first, or the helper waits for more input.
        drop(child.stdin.take());
        if child.wait().map(|status| status.success()).unwrap_or(false) {
            return true;
        }
    }
    false
}

/// OSC 52: base64 the text into an escape the terminal copies for us.
fn osc52(text: &str) -> bool {
    use std::io::Write;

    let encoded = base64(text.as_bytes());
    let mut out = std::io::stdout();
    // ST rather than BEL as the terminator: tmux and Windows Terminal both
    // accept it, and BEL can ring the bell when a terminal does not.
    let ok = out
        .write_all(format!("\x1b]52;c;{encoded}\x1b\\").as_bytes())
        .and_then(|()| out.flush())
        .is_ok();
    ok
}

/// Standard base64 with padding, small enough to keep inline.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|line| line.to_string()).collect()
    }

    #[test]
    fn a_drag_becomes_the_text_it_covers() {
        let rows = rows(&["  hello world  ", "  second line", "third"]);
        // From column 2 of the first row to column 7 of the second.
        let mut selection = Selection::new(2, 0);
        selection.extend(7, 1);
        assert_eq!(selection.text(&rows, 0), "hello world\n  second");
        // One row, no trailing padding.
        let mut selection = Selection::new(0, 0);
        selection.extend(4, 0);
        assert_eq!(selection.text(&rows, 0), "  hel");
    }

    #[test]
    fn a_drag_reads_in_whichever_direction_it_went() {
        let rows = rows(&["abcdef", "ghijkl"]);
        let forward = {
            let mut s = Selection::new(1, 0);
            s.extend(3, 1);
            s
        };
        let backward = {
            let mut s = Selection::new(3, 1);
            s.extend(1, 0);
            s
        };
        assert_eq!(forward.bounds(), backward.bounds());
        assert_eq!(forward.text(&rows, 0), backward.text(&rows, 0));
    }

    #[test]
    fn a_selection_above_the_view_contributes_nothing() {
        let rows = rows(&["only row"]);
        let mut selection = Selection::new(0, 4);
        selection.extend(3, 4);
        assert_eq!(selection.text(&rows, 6), "", "row 4 is off this view");
        assert_eq!(selection.text(&rows, 0), "", "and this view has one row");
    }

    #[test]
    fn a_click_is_collapsed_and_a_drag_is_not() {
        let mut selection = Selection::new(3, 3);
        assert!(selection.collapsed());
        selection.extend(3, 4);
        assert!(!selection.collapsed());
    }

    #[test]
    fn base64_matches_the_reference_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"hello\n"), "aGVsbG8K");
        // A Vietnamese letter is two bytes, so it must not be split badly.
        assert_eq!(base64("ế".as_bytes()), "4bq/");
    }
}
