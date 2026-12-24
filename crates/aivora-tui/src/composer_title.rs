//! The composer's top border: which model answers, how much it thinks, and how
//! the gate is set.
//!
//! `mistral-vibe` spends the right of the box's top edge on the model, its
//! thinking level and the approval policy (`ui/composer_title.rs`), which frees
//! the line at the bottom of the screen for where you are. Aivora has the same
//! three facts, and the name of the model is also the way into the `/model`
//! panel, so it has to be findable on this line.
//!
//! A title that does not fit is worse than no title: it would eat the border it
//! sits on, so every form is measured against the width before it is used, and
//! the widest form that fits is the one that wins.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{CYAN, ERR, NOTE, OK, PROMPT, USER_TEXT};

/// Between the model and the mode.
const SEP: &str = " · ";
/// The model's name shrinks to this many cells before it gives the line up.
const MODEL_FLOOR: usize = 12;

/// The title at `width` cells, right-aligned on the composer's top border.
///
/// `model` is which profile answers, `thinking` how much it thinks (`low`,
/// `medium`, `high`, or empty for a profile that sends no effort at all), and
/// `mode` how the gate is set. `width` is the whole box, borders included, so
/// the space the title may use is two cells less: the corners belong to the
/// border. `None` when there is nothing to say or no room to say it: a narrow
/// box keeps its border instead of a name squeezed into it.
pub(crate) fn title(model: &str, thinking: &str, mode: &str, width: u16) -> Option<Line<'static>> {
    if model.is_empty() && thinking.is_empty() && mode.is_empty() {
        return None;
    }
    // The border keeps a corner of its own on each side of the title.
    let room = (width as usize).saturating_sub(2);
    // The ladder, widest form first: everything, then the name cut to its floor,
    // then the thinking level given up — the name says what answers and the
    // mode says what it may do, while the effort is the newest and least
    // load-bearing of the three — then the mode alone. Forms that would read the
    // same as the one above them are not tried twice, and a form that shows
    // nothing at all is never a candidate, so an empty side of the title cannot
    // leave a pair of spaces on the border.
    let elided = elide(model, MODEL_FLOOR);
    let cut = elided.width() < model.width();
    let mut forms: Vec<(String, String, String)> =
        vec![(model.to_string(), thinking.to_string(), mode.to_string())];
    if cut {
        forms.push((elided.clone(), thinking.to_string(), mode.to_string()));
    }
    if !thinking.is_empty() {
        forms.push((model.to_string(), String::new(), mode.to_string()));
        if cut {
            forms.push((elided, String::new(), mode.to_string()));
        }
    }
    if !mode.is_empty() {
        forms.push((String::new(), String::new(), mode.to_string()));
    }
    forms
        .into_iter()
        .find_map(|(model, thinking, mode)| assemble(&model, &thinking, &mode, room))
}

/// The line built from one rung of the ladder, or `None` when it is wider than
/// the `room` the border spares.
///
/// The model is the bright thing on the border and the separator is muted, so
/// the reader's eye lands on the name first; the effort sits in brackets right
/// after it, the way the panel's rows spell it, and the mode wears its own tone.
fn assemble(model: &str, thinking: &str, mode: &str, room: usize) -> Option<Line<'static>> {
    let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    if !model.is_empty() {
        spans.push(Span::styled(
            model.to_string(),
            Style::default().fg(USER_TEXT.color()),
        ));
    }
    if !thinking.is_empty() {
        // A cell between the name and its bracket, because `model[high]` reads
        // as part of the model's id.
        if !model.is_empty() {
            spans.push(Span::raw(" "));
        }
        spans.push(Span::styled(
            format!("[{}]", thinking.trim()),
            Style::default().fg(PROMPT.color()),
        ));
    }
    let named = !model.is_empty() || !thinking.is_empty();
    // The separator only parts two things; on its own it would be a stray dot.
    if named && !mode.is_empty() {
        spans.push(Span::styled(SEP, Style::default().fg(NOTE.color())));
    }
    if !mode.is_empty() {
        spans.push(Span::styled(mode.to_string(), mode_style(mode)));
    }
    // Padding on both sides, so the name does not touch the border's corners.
    spans.push(Span::raw(" "));
    let used: usize = spans.iter().map(|span| span.content.width()).sum();
    (used <= room).then(|| Line::from(spans))
}

/// `text` in at most `cells` cells, cut with a trailing `…` when it is longer.
///
/// The cut is counted in cells rather than chars, because a two-cell character
/// counted as one would push the title past the corner it has to leave alone.
/// The ellipsis trails rather than leads: the head of a model's name is what
/// tells two of them apart, and the tail of a version number is what does not.
fn elide(text: &str, cells: usize) -> String {
    if text.width() <= cells {
        return text.to_string();
    }
    if cells == 0 {
        return String::new();
    }
    // One cell goes to the ellipsis, so a cut always announces itself.
    let room = cells - 1;
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let cells = ch.width().unwrap_or(0);
        if used + cells > room {
            break;
        }
        used += cells;
        out.push(ch);
    }
    format!("{}…", out.trim_end())
}

/// The mode's tone, from how much it lets through: the quieter the gate, the
/// warmer the label. Nothing here is a warning on its own — it is state, and a
/// reader should be able to see a `full-access` session at a glance.
fn mode_style(mode: &str) -> Style {
    let colour = match mode {
        "read-only" => OK,
        "accept-edits" => PROMPT,
        "full-access" => ERR,
        "plan" => CYAN,
        _ => NOTE,
    };
    Style::default().fg(colour.color())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name long enough to need cutting, and a mode that always fits beside
    /// it once the name is cut.
    const MODEL: &str = "mistral-medium-3.5";

    /// The text of a title, for the assertions that read the border as one
    /// string.
    fn text(line: &Line<'static>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// The colour a title paints the mode, taken from the span that carries it.
    fn mode_colour(mode: &str) -> Option<ratatui::style::Color> {
        let line = title(MODEL, "", mode, 40).expect("a wide box holds the whole title");
        line.spans
            .iter()
            .find(|span| span.content.as_ref() == mode)
            .and_then(|span| span.style.fg)
    }

    /// A box with room to spare shows both sides whole: one space of padding,
    /// the model in bright text, the separator, then the mode.
    #[test]
    fn a_wide_box_shows_the_whole_model_and_mode() {
        let line = title(MODEL, "", "accept-edits", 40).expect("a title");
        assert_eq!(text(&line), " mistral-medium-3.5 · accept-edits ");
        assert_eq!(line.width(), 35);
        // The model is the bright thing and the separator is muted, so the
        // name is what the eye lands on.
        assert_eq!(line.spans[1].style.fg, Some(USER_TEXT.color()));
        assert_eq!(line.spans[2].content.as_ref(), SEP);
        assert_eq!(line.spans[2].style.fg, Some(NOTE.color()));
    }

    /// The name gives the line up before the mode does: once the whole title
    /// is wider than the box, the mode survives on its own, still padded.
    #[test]
    fn a_narrow_box_keeps_the_mode_and_drops_the_model() {
        let line = title(MODEL, "", "read-only", 20).expect("a title");
        assert_eq!(text(&line), " read-only ");
        assert!(!text(&line).contains(MODEL), "the name is gone");
        // The mode keeps the tone it wears on a wide box.
        assert_eq!(line.spans[1].style.fg, Some(OK.color()));
    }

    /// Before the name is dropped it is cut to its floor, and the mode stays
    /// whole beside it: a reader loses the tail of a version, not the gate.
    #[test]
    fn a_box_in_between_cuts_the_model_and_keeps_the_mode() {
        // Room for 31 cells at 33, while the whole title wants 32.
        let line = title(MODEL, "", "read-only", 33).expect("a title");
        assert_eq!(text(&line), " mistral-med… · read-only ");
        // The cut is announced, and it stops at the floor of 12 cells.
        let shown = &line.spans[1].content;
        assert!(shown.ends_with('…'), "{shown:?}");
        assert_eq!(shown.width(), MODEL_FLOOR);
        assert!(line.width() <= 31, "{} cells", line.width());
    }

    /// A box too narrow for even the mode alone keeps its border: a name
    /// squeezed into the corners would be unreadable and would eat them.
    #[test]
    fn a_box_too_narrow_for_anything_keeps_its_border() {
        // ` read-only ` is eleven cells, so it needs a box of thirteen.
        assert!(title(MODEL, "", "read-only", 12).is_none());
        assert!(title(MODEL, "", "read-only", 2).is_none());
        assert!(title(MODEL, "", "read-only", 0).is_none());
        // One cell wider and the mode does fit, so the ladder is not simply
        // giving up on every small box.
        assert!(title(MODEL, "", "read-only", 13).is_some());
    }

    /// Nothing to say means no title at all, rather than two spaces of padding
    /// sitting on the border.
    #[test]
    fn an_empty_model_and_mode_together_say_nothing() {
        assert!(title("", "", "", 40).is_none());
        assert!(title("", "", "", u16::MAX).is_none());
    }

    /// Each mode keeps its own tone, so the gate can be read at a glance: the
    /// quietest is green, plan is cyan, accept-edits is warm, full-access is
    /// red, and a name this build does not know stays neutral.
    #[test]
    fn each_mode_wears_its_own_tone() {
        assert_eq!(mode_colour("read-only"), Some(OK.color()));
        assert_eq!(mode_colour("plan"), Some(CYAN.color()));
        assert_eq!(mode_colour("accept-edits"), Some(PROMPT.color()));
        assert_eq!(mode_colour("full-access"), Some(ERR.color()));
        assert_eq!(mode_colour("some-future-mode"), Some(NOTE.color()));
    }

    /// At every width up to forty the title either fits inside the border with
    /// a corner left on each side, or it is not returned at all. Two-cell
    /// characters are counted as the cells they take, so a name written in
    /// them cannot overflow a row that counted chars.
    #[test]
    fn the_title_never_overflows_the_border_at_any_width() {
        let wide = "漢字漢字漢字漢字漢字漢字";
        for width in 0..=40u16 {
            for (model, thinking, mode) in [
                (MODEL, "", "accept-edits"),
                (MODEL, "medium", "accept-edits"),
                (wide, "high", "chỉ đọc"),
                (MODEL, "", ""),
                ("", "high", ""),
            ] {
                let Some(line) = title(model, thinking, mode, width) else {
                    continue;
                };
                // The corners of the border have to survive on both sides.
                assert!(
                    line.width() <= usize::from(width.saturating_sub(2)),
                    "width {width}: {:?} is {} cells",
                    text(&line),
                    line.width()
                );
                // Nothing empty is ever drawn as bare padding.
                assert!(!line.spans.is_empty(), "width {width}: no spans");
            }
        }

        // The effort rides right after the name, in brackets and in the tone
        // the panel's rows use for it, and the name keeps the cells a click
        // target needs: one cell of padding, then the model.
        let line = title(MODEL, "medium", "accept-edits", 46).expect("a title");
        assert_eq!(text(&line), " mistral-medium-3.5 [medium] · accept-edits ");
        assert_eq!(line.spans[1].content.as_ref(), MODEL);
        assert_eq!(line.spans[1].style.fg, Some(USER_TEXT.color()));
        assert_eq!(line.spans[2].content.as_ref(), " ");
        assert_eq!(line.spans[3].content.as_ref(), "[medium]");
        assert_eq!(line.spans[3].style.fg, Some(PROMPT.color()));

        // A profile that thinks not at all has no bracket: the title is the two
        // things it did have, exactly as before.
        let quiet = title(MODEL, "", "accept-edits", 46).expect("a title");
        assert_eq!(text(&quiet), " mistral-medium-3.5 · accept-edits ");

        // The effort is given up before the mode is: the gate is state the
        // reader cannot read anywhere else on the frame, the effort is not.
        let tight = title(MODEL, "medium", "read-only", 20).expect("the mode survives");
        assert_eq!(text(&tight), " read-only ");
    }
}
