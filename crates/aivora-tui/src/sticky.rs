//! The prompt of the section at the top of the page, pinned over the transcript.
//!
//! While the reader is scrolled up, the user message that opens the section
//! they are reading stays on the first row of the transcript, so the answer in
//! front of them cannot be mistaken for the answer to another question. It is
//! drawn *over* the page instead of inserted into it, so nothing below it
//! moves — the shape `mistral-vibe` uses in `ui/transcript/sticky.rs`.
//!
//! Nothing here knows about terminals or config: it maps the rows a frame drew
//! to a pin, and a pin to lines. The frame, the flag and the mouse live in
//! [`crate`].

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::transcript::Prompt;
use crate::{NOTE, PROMPT, RULE, USER_TEXT};

/// Under this many transcript rows nothing pins: the pin would cover the page
/// the reader is trying to read, which is worse than losing the context.
pub const MIN_HEIGHT: u16 = 15;
/// Under this many rows the pin leaves out the steer under it.
pub const MIN_STEER_HEIGHT: u16 = 24;
/// The tallest pin: the prompt, the newest steer under it, and the rule that
/// closes it off from the page.
pub const ROWS: u16 = 3;

/// The prompt marker, matching the one a prompt block in the transcript wears.
const MARK: &str = "> ";
/// The marker a steered message wears: it entered a turn already running.
const STEER_MARK: &str = "↳ ";

/// What the pin stands for, and how much of it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    /// Entry index of the prompt the pin stands for: what a click scrolls to.
    pub index: usize,
    /// Entry index of the newest steer scrolled past inside the section.
    pub steer: Option<usize>,
    /// Rows left once the next section's prompt pushes the pin up and out.
    pub shown: u16,
}

/// What the page knows about its own viewport when it asks for a pin.
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    /// The first page row on screen.
    pub top: usize,
    /// Rows the page can show.
    pub height: u16,
    /// The reader is at the tail, following the answer: nothing has scrolled
    /// away, so nothing is pinned.
    pub at_tail: bool,
    /// The `enable_sticky_prompt` config value.
    pub enabled: bool,
}

/// The pin for `view`, from the prompts the page drew, in page rows.
///
/// `None` at the tail, while the opening prompt is still on screen, and when
/// the page is too short to spare the rows.
pub fn measure(prompts: &[Prompt], view: Viewport) -> Option<Pin> {
    let Viewport {
        top,
        height,
        at_tail,
        enabled,
    } = view;
    if !enabled || at_tail || height < MIN_HEIGHT {
        return None;
    }
    // The prompts that start above the top edge; the last of them opens the
    // section the reader is in. A steer is not an opener, so it is skipped:
    // the pin always names the question, never a correction to it.
    let above = prompts.partition_point(|prompt| prompt.first < top);
    let opener = prompts[..above]
        .iter()
        .rposition(|prompt| !prompt.steered)?;
    let section = prompts[opener];
    // Its own text has to be gone. The rule that closes a prompt is its last
    // row, so the pin takes over on the row where only that rule is left: the
    // reader never lands on a row where the question is off screen and the page
    // says nothing about it. A prompt with its text still in view needs no
    // stand-in, and pinning it would draw it twice.
    if section.last > top {
        return None;
    }
    // The next section's prompt pushes the pin up and out, like a sticky
    // heading: whatever rows it has reached are the rows that still show.
    let next = prompts
        .get(above)
        .map(|prompt| prompt.first - top)
        .filter(|next| *next < height as usize);
    let steer = if height >= MIN_STEER_HEIGHT {
        prompts[opener + 1..above]
            .iter()
            .rev()
            .find(|prompt| prompt.steered && prompt.last < top + ROWS as usize)
            .map(|prompt| prompt.index)
    } else {
        None
    };
    let tall = 2 + u16::from(steer.is_some());
    let shown = next.map_or(tall, |next| (next as u16).min(tall));
    (shown > 0).then_some(Pin {
        index: section.index,
        steer,
        shown,
    })
}

/// The pin's rows: the prompt on one line, the newest steer under it, then the
/// rule that closes it off from the page below.
///
/// A message never wraps here. The pin costs the page either two rows or three,
/// and a pin that grew with its message would cover the answer it is naming.
pub fn lines(text: &str, steer: Option<&str>, width: u16) -> Vec<Line<'static>> {
    let width = width.max(1) as usize;
    let mut out = Vec::with_capacity(ROWS as usize);
    out.push(row(MARK, text_style(), text, width));
    if let Some(steer) = steer {
        out.push(row(STEER_MARK, steer_style(), steer, width));
    }
    out.push(Line::from(Span::styled(
        "─".repeat(width),
        Style::default().fg(RULE.color()),
    )));
    out
}

/// The prompt as the transcript draws it: bright, and weighted so it reads as
/// the question rather than as another line of the answer.
fn text_style() -> Style {
    Style::default()
        .fg(USER_TEXT.color())
        .add_modifier(Modifier::BOLD)
}

/// A steer is context, not the question: dim, like every other aside.
fn steer_style() -> Style {
    Style::default().fg(NOTE.color())
}

/// One row: the marker, then the message cut to what is left of the width.
fn row(marker: &'static str, style: Style, text: &str, width: usize) -> Line<'static> {
    let room = width.saturating_sub(marker.width()).max(1);
    Line::from(vec![
        Span::styled(marker, Style::default().fg(PROMPT.color())),
        Span::styled(one_row(text, room), style),
    ])
}

/// `text` on one row of at most `width` cells, cut with a trailing `…`.
///
/// A message that spans lines is flattened first: the pin answers "which
/// question is this", and a wrapped question would cost the page the rows it is
/// there to name. The cut is measured in cells, not bytes or chars, so a wide
/// character never overflows the row and a multi-byte one is never split in
/// half.
fn one_row(text: &str, width: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.width() <= width {
        return flat;
    }
    if width == 0 {
        return String::new();
    }
    // One cell goes to the ellipsis, so a cut always announces itself.
    let room = width - 1;
    let mut out = String::new();
    let mut used = 0;
    for ch in flat.chars() {
        let cells = ch.width().unwrap_or(0);
        if used + cells > room {
            break;
        }
        used += cells;
        out.push(ch);
    }
    format!("{}…", out.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A prompt block: rows `first..=last`, the entry it came from, and whether
    /// it opened the turn or was steered into it.
    fn prompt(first: usize, last: usize, index: usize, steered: bool) -> Prompt {
        Prompt {
            first,
            last,
            index,
            steered,
        }
    }

    /// What the page knows about its viewport: where it starts, how tall it is,
    /// whether the reader is at the tail, and whether config asked for the pin.
    fn view(top: usize, height: u16, at_tail: bool, enabled: bool) -> Viewport {
        Viewport {
            top,
            height,
            at_tail,
            enabled,
        }
    }

    /// Two turns: the first opens on row 0 and runs to row 9, the second opens
    /// on row 12.
    fn two_turns() -> Vec<Prompt> {
        vec![prompt(0, 3, 0, false), prompt(12, 14, 7, false)]
    }

    /// Nothing pins at the tail: the page is already showing the section the
    /// reader is in.
    #[test]
    fn the_tail_pins_nothing() {
        // Following the answer, nothing has scrolled away: the prompt of the
        // section being answered is still the message on screen.
        assert_eq!(measure(&two_turns(), view(10, 20, true, true)), None);
        assert_eq!(
            measure(&[], view(10, 20, false, true)),
            None,
            "an empty page"
        );
    }

    /// The opener has to be off the top edge: a prompt still on screen is
    /// already saying what the section is about.
    #[test]
    fn a_prompt_still_on_screen_needs_no_stand_in() {
        // The first prompt occupies rows 0..=3; a viewport starting on row 2
        // still shows its text.
        assert_eq!(measure(&two_turns(), view(2, 20, false, true)), None);
        // The rule row is the last row of the block: on the row where only it
        // is left, the pin takes over rather than leaving a row where the
        // question is off screen and nothing stands in for it.
        let pin = measure(&two_turns(), view(3, 20, false, true)).expect("a pin");
        assert_eq!(pin.index, 0);
        let pin = measure(&two_turns(), view(4, 20, false, true)).expect("a pin");
        assert_eq!(pin.index, 0);
        assert_eq!(pin.shown, 2, "the prompt and its rule");
    }

    /// Crossing into the next section swaps the pin: the reader is reading a
    /// different question now.
    #[test]
    fn the_pin_follows_the_section_under_the_top_edge() {
        let pin = measure(&two_turns(), view(10, 20, false, true)).expect("a pin");
        assert_eq!(pin.index, 0, "the first turn is still on screen");
        // The second prompt has to be off the page, not merely near its edge:
        // while any of its own text shows, the page says it already.
        assert_eq!(measure(&two_turns(), view(13, 20, false, true)), None);
        // Its rule is its last row, and the pin takes over on that row.
        let pin = measure(&two_turns(), view(14, 20, false, true)).expect("a pin");
        assert_eq!(pin.index, 7);
        let pin = measure(&two_turns(), view(15, 20, false, true)).expect("a pin");
        assert_eq!(pin.index, 7, "the second turn owns the top edge now");
    }

    /// The next prompt pushes the pin out row by row, like a sticky heading.
    #[test]
    fn the_next_prompt_pushes_the_pin_out() {
        // Row 12 is the next prompt: with the viewport on row 9 it is three
        // rows down, so all three rows of a two-row pin still show.
        assert_eq!(
            measure(&two_turns(), view(9, 20, false, true)).map(|pin| pin.shown),
            Some(2)
        );
        // Two rows down: one row of the pin is left.
        assert_eq!(
            measure(&two_turns(), view(10, 20, false, true)).map(|pin| pin.shown),
            Some(2)
        );
        assert_eq!(
            measure(&two_turns(), view(11, 20, false, true)).map(|pin| pin.shown),
            Some(1),
            "the rule is the last row to go"
        );
        // On the row itself there is nothing left to show, and the prompt's
        // own text is in view anyway.
        assert_eq!(measure(&two_turns(), view(12, 20, false, true)), None);
    }

    /// A page too short to spare two rows keeps every row for the transcript.
    #[test]
    fn a_short_page_never_pins() {
        assert_eq!(
            measure(&two_turns(), view(4, MIN_HEIGHT - 1, false, true)),
            None
        );
        assert!(measure(&two_turns(), view(4, MIN_HEIGHT, false, true)).is_some());
    }

    /// `enable_sticky_prompt = false` turns it off completely.
    #[test]
    fn the_flag_turns_the_pin_off() {
        assert_eq!(measure(&two_turns(), view(4, 40, false, false)), None);
        assert!(measure(&two_turns(), view(4, 40, false, true)).is_some());
    }

    /// A steer is never the pin's own line — the question is — and it only
    /// joins the pin once its text has slid under it, on a page tall enough to
    /// carry three rows.
    #[test]
    fn a_steer_joins_the_pin_only_below_the_pin_and_only_when_tall() {
        // Turn 1 opens on row 0 and runs long; a steer lands on row 20.
        let prompts = vec![prompt(0, 3, 0, false), prompt(20, 22, 4, true)];
        // Scrolled so the steer is still below the pin: the pin names the
        // question and nothing else.
        let pin = measure(&prompts, view(10, MIN_STEER_HEIGHT, false, true)).expect("a pin");
        assert_eq!(pin.index, 0);
        assert_eq!(
            pin.steer, None,
            "the steer is still on screen below the pin"
        );
        // Scrolled past it: the steer has slid under the pin, so it rides in
        // the pin's second row.
        let pin = measure(&prompts, view(23, MIN_STEER_HEIGHT, false, true)).expect("a pin");
        assert_eq!(pin.index, 0);
        assert_eq!(pin.steer, Some(4));
        assert_eq!(pin.shown, 3, "prompt, steer, rule");
        // A page under the steer threshold keeps two rows.
        let pin = measure(&prompts, view(23, MIN_STEER_HEIGHT - 1, false, true)).expect("a pin");
        assert_eq!(pin.steer, None);
        assert_eq!(pin.shown, 2);
    }

    /// The pin's own rows: the marker and the message, the steer under it, and
    /// the rule — with nothing painted behind any of them.
    #[test]
    fn the_pin_is_a_prompt_row_a_steer_row_and_a_rule() {
        let rows = lines("quét dự án", None, 20);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].spans[0].content, "> ");
        assert_eq!(rows[0].spans[1].content, "quét dự án");
        assert_eq!(rows[1].spans[0].content, "─".repeat(20));

        let rows = lines("quét dự án", Some("và cả tests"), 20);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].spans[0].content, "↳ ");
        assert_eq!(rows[1].spans[1].content, "và cả tests");
        assert_eq!(rows[2].spans[0].content, "─".repeat(20));
    }

    /// A long message stays on one row and says it was cut. The count is in
    /// cells, so a two-cell character cannot push the row past the width.
    #[test]
    fn a_long_message_is_cut_to_one_row_in_cells() {
        let row = one_row("một hai ba bốn năm sáu bảy tám chín mười", 20);
        assert!(row.width() <= 20, "{row:?} is {} wide", row.width());
        assert!(row.ends_with('…'), "{row:?}");
        // A message that spans lines is flattened onto the one row.
        assert_eq!(one_row("một\nhai", 20), "một hai");
        // Wide characters are counted as the cells they take, not as chars.
        let wide = one_row("漢字漢字漢字漢字漢字", 10);
        assert!(wide.width() <= 10, "{wide:?} is {} wide", wide.width());
        // Nothing to cut: the text comes back untouched.
        assert_eq!(one_row("ngắn", 20), "ngắn");
        // A width of one is still a row, not a panic.
        assert_eq!(one_row("dài", 1), "…");
    }

    /// Vietnamese survives the cut: the ellipsis never lands mid-character and
    /// no combining mark is left behind on its own.
    #[test]
    fn vietnamese_is_never_cut_mid_character() {
        let text = "đọc dự án và đảm nhận phần TUI của bạn";
        for width in 1..=text.len() * 2 {
            let row = one_row(text, width);
            assert!(row.width() <= width.max(1), "width {width}: {row:?}");
            // A trailing ellipsis means it was cut; either way every char is
            // whole, which `chars()` guarantees and the assertion pins.
            if let Some(head) = row.strip_suffix('…') {
                assert!(text.starts_with(head), "width {width}: {row:?}");
            }
        }
    }
}
