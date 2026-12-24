//! Frame geometry: four tiers, one composer that grows with what is typed.
//!
//! The arithmetic lives here rather than inside `draw_app` because it is the
//! part with the awkward edges — a two-row terminal, a ten-line prompt, a
//! width of nine — and none of it needs a terminal to exercise. `draw_app`
//! only asks for the tiers and paints into them.

use ratatui::layout::{Constraint, Direction, Layout, Rect};

/// The composer's two rules, above and below its text. There are no side
/// borders any more, so these are rows and not columns.
pub(crate) const COMPOSER_BORDER: u16 = 2;
/// The `❯ ` marker the composer draws in its first column, before the text.
pub(crate) const COMPOSER_MARKER: u16 = 2;
/// The composer stops growing at this share of the frame, so a long prompt
/// never eats the transcript it is meant to be answering.
const COMPOSER_MAX_PERCENT: u16 = 40;
/// The footer is one line, and the loading tier keeps its row even when idle:
/// dropping it would make the composer jump up and down between turns.
pub(crate) const FOOTER_ROWS: u16 = 1;
/// What the approval panel needs: the tool, its arguments, a gap, the three
/// choices and the key hint, inside a border. Seven lines of content, so the
/// last one — the keys — is never the one that gets clipped.
pub(crate) const APPROVAL_ROWS: u16 = 9;

/// The four tiers, top to bottom: what happened, what is running, what you
/// type, and where you are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tiers {
    pub chat: Rect,
    pub loading: Rect,
    pub input: Rect,
    pub bottom: Rect,
}

/// Split `area` into the four tiers. The transcript is a `Min`, so a taller
/// terminal becomes more transcript rather than more chrome.
pub(crate) fn tiers(area: Rect, loading_rows: u16, input_rows: u16) -> Tiers {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(loading_rows),
            Constraint::Length(input_rows),
            Constraint::Length(FOOTER_ROWS),
        ])
        .split(area);
    Tiers {
        chat: rows[0],
        loading: rows[1],
        input: rows[2],
        bottom: rows[3],
    }
}

/// The rows the typed text needs at `width`, never zero: an empty composer is
/// still a line with a cursor on it.
pub(crate) fn input_rows(text: &str, width: u16) -> u16 {
    if text.is_empty() {
        return 1;
    }
    let body = width.saturating_sub(COMPOSER_MARKER);
    // The same wrapper the transcript uses, so the box the reader types into
    // breaks lines exactly where the page does.
    crate::transcript::wrap(text, body.max(1) as usize).len() as u16
}

/// The rows the `/context` dock takes: its own content between two rules,
/// never so tall that the transcript loses its last row.
pub(crate) fn context_rows(area_height: u16, content: u16) -> u16 {
    let room = area_height.saturating_sub(FOOTER_ROWS + 1).max(3);
    (content + COMPOSER_BORDER).min(room)
}

/// The composer's height: the wrapped input, clamped to the frame's share of
/// it, plus the two rows of border.
pub(crate) fn composer_height(text: &str, width: u16, area_height: u16) -> u16 {
    let cap = ((area_height as u32 * COMPOSER_MAX_PERCENT as u32 / 100) as u16).max(1);
    // The transcript keeps a row of its own, and the two bars keep one each.
    let room = area_height.saturating_sub(COMPOSER_BORDER + FOOTER_ROWS + 1);
    input_rows(text, width).min(cap).min(room) + COMPOSER_BORDER
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dock asks for its content plus two rules, and gives rows back to the
    /// transcript rather than pushing it off a short frame.
    #[test]
    fn the_context_dock_shrinks_before_the_transcript_does() {
        assert_eq!(context_rows(40, 11), 13);
        // A frame of twenty rows still has room for all of it.
        assert_eq!(context_rows(20, 11), 13);
        // A frame of ten: four rules and bars, the dock takes what is left
        // above the footer and one row of transcript.
        assert_eq!(context_rows(10, 11), 8);
        assert_eq!(context_rows(4, 11), 3);
        assert_eq!(context_rows(2, 11), 3);
    }

    /// The tiers stack in order and fill the frame exactly: the transcript
    /// gets everything the three bars do not need.
    #[test]
    fn the_tiers_stack_and_fill_the_frame() {
        let area = Rect::new(0, 0, 80, 24);
        let split = tiers(area, 1, 3);
        assert_eq!(split.chat, Rect::new(0, 0, 80, 19));
        assert_eq!(split.loading, Rect::new(0, 19, 80, 1));
        assert_eq!(split.input, Rect::new(0, 20, 80, 3));
        assert_eq!(split.bottom, Rect::new(0, 23, 80, 1));
        let used =
            split.chat.height + split.loading.height + split.input.height + split.bottom.height;
        assert_eq!(used, area.height, "no row is invented or lost");
    }

    /// The status row can be two lines when it has both a turn and a warning
    /// to report; the transcript gives the row up rather than the other way
    /// round.
    #[test]
    fn two_loading_rows_cost_the_transcript_one() {
        let area = Rect::new(0, 0, 80, 24);
        let one = tiers(area, 1, 3);
        let two = tiers(area, 2, 3);
        assert_eq!(two.chat.height, one.chat.height - 1);
        assert_eq!(two.loading.height, 2);
        assert_eq!(two.bottom.y, 23, "the footer stays on the last row");
    }

    /// An empty composer is one text row; a real prompt grows the box a row
    /// per wrapped line.
    #[test]
    fn the_composer_grows_one_row_per_line() {
        assert_eq!(composer_height("", 80, 40), 3, "border, line, border");
        assert_eq!(composer_height("một", 80, 40), 3);
        assert_eq!(composer_height("một\nhai", 80, 40), 4);
        assert_eq!(composer_height("một\nhai\nba", 80, 40), 5);
    }

    /// Growth stops at 40% of the frame plus the border, so the page never
    /// disappears behind the composer, and it never collapses below the
    /// border either.
    #[test]
    fn the_composer_stops_at_its_share_of_the_frame() {
        let wall = "dòng\n".repeat(40);
        // 40% of 40 rows is 16 text rows, plus the two border rows.
        assert_eq!(composer_height(&wall, 80, 40), 16 + COMPOSER_BORDER);
        // The same cap follows a shorter terminal down.
        assert_eq!(composer_height(&wall, 80, 24), 9 + COMPOSER_BORDER);
        // Even a frame with no room left keeps the box it can draw.
        assert_eq!(composer_height(&wall, 80, 3), COMPOSER_BORDER);
    }

    /// A narrow composer wraps sooner, which is the whole reason the count is
    /// measured at the real width.
    #[test]
    fn a_narrow_composer_wraps_sooner() {
        let text = "một hai ba bốn năm sáu";
        assert!(input_rows(text, 20) > input_rows(text, 80));
        assert_eq!(input_rows("", 20), 1, "an empty box is still a line");
    }
}
