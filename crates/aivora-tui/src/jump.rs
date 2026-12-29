//! The chip that takes a scrolled-away reader back to the tail.
//!
//! Scrollback is somewhere a reader goes on purpose and then has to come back
//! from. `End` is the key, and this is the same request with a pointer:
//! `↓ Jump to bottom End`, centred on the last row of the loading tier, directly
//! above the composer's own top rule.
//!
//! It lives beside the running line rather than inside the page, because a
//! reader who has scrolled up must not have the answer under the pointer move
//! when the chip appears: a row of the tier is spent instead of a row of the
//! transcript. And it is drawn only while the tail is off screen — at the tail
//! there is nowhere to jump to, so it takes no row at all.

use super::*;

/// The rows the chip takes from the loading tier while the reader is scrolled
/// away. While the tail is in view it costs nothing.
pub(crate) const ROWS: u16 = 1;

/// The words on the chip: the direction of the trip and what it means.
const LABEL: &str = " Jump to bottom";
/// The key that makes the same trip without the pointer.
const KEY: &str = "End";
/// One cell of air inside each end of the chip, so the words never touch the
/// edge of the fill.
const PAD: &str = " ";

/// The chip's cells on a frame: where it is painted and where a press answers,
/// decided in one place.
///
/// `tier` is the loading tier, `row` the row of it the chip belongs on, and the
/// answer covers that row only — the chip is one row high wherever it lands. What
/// is left of the row once the chip has its cells is split evenly, so the chip
/// sits in the middle of the tier and reads as a control for the composer box
/// below it rather than as a line of the page above it.
///
/// The drawing and the hit test both come from what this returns, for the reason
/// the queue's strip reports its slots: the cells a press answers in and the
/// cells the words were drawn on have to be one answer, and working out the
/// centring a second time beside the drawing is how the two drift apart.
///
/// A tier narrower than the words gets a chip as wide as the tier rather than an
/// overflowing one, so the chip stays inside the frame. The words are not
/// re-laid for a narrow row: the frame cuts the line at the cells it was given,
/// the same way it cuts every other row, so a short terminal loses the right end
/// of the chip and keeps the arrow and the start of the trip that names it. A
/// tier with no width at all is nothing to paint and nothing to press, which is
/// the one case that answers `None`.
///
/// `hovered` lifts the fill and the two tones instead of adding a glyph, so the
/// chip cannot move under the pointer that is about to press it.
pub(crate) fn chip(tier: Rect, row: u16, hovered: bool) -> Option<(Rect, Line<'static>)> {
    let (line, width) = pill(hovered);
    let width = width.min(tier.width);
    if width == 0 {
        return None;
    }
    let x = tier.x + (tier.width - width) / 2;
    Some((Rect::new(x, row, width, 1), line))
}

/// The words on the chip and how many cells they take.
///
/// The width comes back with the line so nothing downstream measures the words a
/// second time: `chip` places them with this number and never counts the glyphs
/// again. The chip is as wide as its words and no wider — the rest of the row
/// belongs to the frame, not to it.
///
/// `hovered` picks the fill and the two tones, and touches nothing else: the
/// width is the same either way.
fn pill(hovered: bool) -> (Line<'static>, u16) {
    let (fill, key) = if hovered {
        (PILL_BG_HOVER, CYAN)
    } else {
        (PILL_BG, HINT_KEY)
    };
    let chip = Style::default().bg(fill.color());
    let line = Line::from(vec![
        Span::styled(PAD, chip),
        Span::styled("↓", chip.fg(key.color())),
        Span::styled(LABEL, chip.fg(PILL_TEXT.color())),
        Span::styled(PAD, chip),
        Span::styled(KEY, chip.fg(key.color())),
        Span::styled(PAD, chip),
    ]);
    let width = UnicodeWidthStr::width(line_text(&line).as_str()) as u16;
    (line, width)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The chip is its words with one cell of air at each end, and the key it
    /// names is the only thing on it that is not the fill's white.
    #[test]
    fn the_chip_is_as_wide_as_its_words_and_names_the_key() {
        let (line, width) = pill(false);
        assert_eq!(line_text(&line), " ↓ Jump to bottom End ");
        assert_eq!(width, 22, "air, the arrow, the words, the key, air");
        assert_eq!(
            usize::from(width),
            line_text(&line).chars().count(),
            "every glyph on the chip is one cell wide"
        );
        for span in &line.spans {
            assert_eq!(
                span.style.bg,
                Some(PILL_BG.color()),
                "{:?} carries the fill",
                span.content
            );
        }
        let key = line
            .spans
            .iter()
            .find(|span| span.content.as_ref() == KEY)
            .expect("the key is on the chip");
        assert_eq!(key.style.fg, Some(HINT_KEY.color()), "the key in soft blue");
        let arrow = line
            .spans
            .iter()
            .find(|span| span.content.as_ref() == "↓")
            .expect("the arrow is on the chip");
        assert_eq!(arrow.style.fg, Some(HINT_KEY.color()));
        let words = line
            .spans
            .iter()
            .find(|span| span.content.as_ref() == LABEL)
            .expect("the words are on the chip");
        assert_eq!(
            words.style.fg,
            Some(PILL_TEXT.color()),
            "the words in white"
        );
    }

    /// Under the pointer the fill lifts and the key brightens: the same change
    /// the footer's links make, and no cell of the chip moves.
    #[test]
    fn the_pill_lifts_under_the_pointer() {
        let (plain, plain_width) = pill(false);
        let (hovered, hovered_width) = pill(true);
        assert_eq!(plain_width, hovered_width, "the chip does not change size");
        assert_eq!(line_text(&plain), line_text(&hovered), "nor its words");
        assert_ne!(
            hovered.spans[0].style.bg, plain.spans[0].style.bg,
            "the fill is a different grey under the hand"
        );
        assert_eq!(hovered.spans[0].style.bg, Some(PILL_BG_HOVER.color()));
        let key = hovered
            .spans
            .iter()
            .find(|span| span.content.as_ref() == KEY)
            .expect("the key is on the chip");
        assert_eq!(
            key.style.fg,
            Some(CYAN.color()),
            "the key takes the accent while the pointer is on it"
        );
    }
}
