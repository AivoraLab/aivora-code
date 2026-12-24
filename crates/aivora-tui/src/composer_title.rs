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

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::{CYAN, ERR, NOTE, OK, PROMPT, USER_TEXT};

/// Between the model and the mode.
const SEP: &str = " · ";
/// The model's name shrinks to this many cells before it gives the line up.
const MODEL_FLOOR: usize = 12;

/// Which part of the title a run of cells belongs to.
///
/// Each of the three facts is a target of its own: the name opens the model
/// panel, the effort turns the thinking level, the mode turns the gate. The
/// surface cannot know that from the line alone, because the ladder drops one
/// of them at a narrow width and cuts another, so which span is which shifts
/// with the box. Carrying the part with the span is what makes the answer exact
/// at every width.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Part {
    /// The model's name, which is also the way into its panel.
    Model,
    /// The thinking level in brackets after the name.
    Thinking,
    /// The approval mode at the right of the line.
    Mode,
}

/// The cell the title closes with: the composer's own rule, so the border runs on
/// past the last label instead of stopping on a gap.
const RULE_CELL: &str = "─";

/// A drawn title and where each of its clickable parts landed: `(part, start,
/// width)`, counted in cells from the line's first cell.
///
/// One alias rather than the tuple spelled out in three places: the pair travels
/// together everywhere it goes, and a signature that has to be read twice to be
/// trusted is a signature somebody will get wrong.
pub(crate) type Titled = Option<(Line<'static>, Vec<(Part, u16, u16)>)>;

/// The title, plus the columns each part that answers a click owns, counted
/// from the first cell of the line.
///
/// A run is `(part, start, width)`: `start` is the column of the part's first
/// cell within the line as drawn — the line opens with one cell of padding, so
/// no part ever starts at zero — and `width` is how many cells the part covers.
/// Both are cells, not chars: a name written in two-cell characters covers two
/// columns per character, and the caller turns these numbers into a rectangle on
/// the border, where a rectangle one cell short is a target a reader can miss by
/// pointing at its last letter.
///
/// A part the ladder gave up, and a part that was empty to begin with, is not in
/// the list at all: a rectangle over cells that were never drawn would be a
/// target with nothing under it. The list is in the order the parts are drawn,
/// left to right, taken from the spans that really went to the line, so a name
/// cut to its floor reports the width of the cut name rather than of the whole
/// one.
pub(crate) fn title_parts(model: &str, thinking: &str, mode: &str, width: u16) -> Titled {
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

/// The line built from one rung of the ladder, with the columns the parts on it
/// own, or `None` when it is wider than the `room` the border spares.
///
/// The model is the bright thing on the border — bold and lit — and everything
/// beside it is quieter, so the reader's eye lands on the name first. The effort
/// sits in brackets right against it in a muted grey: it is a reading, not
/// something to act on, and the panel is where it changes. The mode wears its own
/// tone, because it is the one thing on the line that says what the gate will let
/// through.
///
/// Every span is built together with the part it speaks for, when it speaks for
/// one: the padding, the single cell that keeps `model[high]` from reading as
/// part of the model's id, and the separator answer for nothing and come back
/// with no part beside them.
fn assemble(model: &str, thinking: &str, mode: &str, room: usize) -> Titled {
    let mut spans: Vec<(Option<Part>, Span<'static>)> = vec![(None, Span::raw(" "))];
    if !model.is_empty() {
        spans.push((
            Some(Part::Model),
            Span::styled(
                model.to_string(),
                Style::default()
                    .fg(USER_TEXT.color())
                    .add_modifier(Modifier::BOLD),
            ),
        ));
    }
    if !thinking.is_empty() {
        // A cell between the name and its bracket, because `model[high]` reads
        // as part of the model's id.
        if !model.is_empty() {
            spans.push((None, Span::raw(" ")));
        }
        spans.push((
            Some(Part::Thinking),
            Span::styled(
                format!("[{}]", thinking.trim()),
                Style::default().fg(NOTE.color()),
            ),
        ));
    }
    let named = !model.is_empty() || !thinking.is_empty();
    // The separator only parts two things; on its own it would be a stray dot.
    if named && !mode.is_empty() {
        spans.push((None, Span::styled(SEP, Style::default().fg(NOTE.color()))));
    }
    if !mode.is_empty() {
        spans.push((
            Some(Part::Mode),
            Span::styled(mode.to_string(), mode_style(mode)),
        ));
    }
    // The row closes with a cell of the rule it sits on rather than a space, so
    // the border runs to the right edge exactly as it does on the left: a title
    // that stopped on a blank left the box looking cut. It is the same one cell
    // of padding, worn in the row's own colour.
    spans.push((
        None,
        Span::styled(RULE_CELL, Style::default().fg(NOTE.color())),
    ));
    // A rung that does not fit is not the caller's to trim: it is skipped, and
    // the next one down is measured instead.
    let used: usize = spans.iter().map(|(_, span)| span.content.width()).sum();
    if used > room {
        return None;
    }
    // One walk over the spans in the order they are drawn, carrying the running
    // column, is what makes the geometry exact: the column a part starts in is
    // the width of everything drawn before it, whichever rung of the ladder
    // built the line. Reading it back off the finished line instead would mean
    // hardcoding which span holds which part, and that changes with the box.
    // A span of no cells owns no column, so it is not worth a target.
    let mut parts: Vec<(Part, u16, u16)> = Vec::new();
    let mut column = 0u16;
    for (part, span) in &spans {
        let cells = span.content.width() as u16;
        if let Some(part) = part {
            if cells > 0 {
                parts.push((*part, column, cells));
            }
        }
        column = column.saturating_add(cells);
    }
    let line = Line::from(
        spans
            .into_iter()
            .map(|(_, span)| span)
            .collect::<Vec<Span<'static>>>(),
    );
    Some((line, parts))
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
        // The quiet postures: one lets nothing through, the other asks first.
        "read-only" => OK,
        "ask" => NOTE,
        // Planning is read-only with a purpose, and blue says so without warning.
        "plan" => CYAN,
        // The two that approve on the reader's behalf wear a warning: amber for
        // edits, red for everything.
        "accept-edits" => PROMPT,
        "full-access" => ERR,
        _ => NOTE,
    };
    Style::default().fg(colour.color())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The drawn line on its own, for the tests that read the border as one
    /// string: [`title_parts`] with the columns dropped. The surface wants both
    /// halves, which is why the wrapper lives here and not in the module.
    fn title(model: &str, thinking: &str, mode: &str, width: u16) -> Option<Line<'static>> {
        title_parts(model, thinking, mode, width).map(|(line, _)| line)
    }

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
        assert_eq!(text(&line), " mistral-medium-3.5 · accept-edits─");
        assert_eq!(line.width(), 35);
        // The model is the bright thing and the separator is muted, so the
        // name is what the eye lands on — and it is bold, so a reader picks it
        // out of a row that also carries two states.
        assert_eq!(line.spans[1].style.fg, Some(USER_TEXT.color()));
        assert!(
            line.spans[1].style.add_modifier.contains(Modifier::BOLD),
            "the name is the loudest thing on the border"
        );
        assert!(
            !line.spans[3].style.add_modifier.contains(Modifier::BOLD),
            "the effort is a reading, not a heading"
        );
        assert_eq!(line.spans[2].content.as_ref(), SEP);
        assert_eq!(line.spans[2].style.fg, Some(NOTE.color()));
    }

    /// The name gives the line up before the mode does: once the whole title
    /// is wider than the box, the mode survives on its own, still padded.
    #[test]
    fn a_narrow_box_keeps_the_mode_and_drops_the_model() {
        let line = title(MODEL, "", "read-only", 20).expect("a title");
        assert_eq!(text(&line), " read-only─");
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
        assert_eq!(text(&line), " mistral-med… · read-only─");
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

        // The effort rides right after the name, in brackets and in a quieter
        // tone than the name, and the name keeps the cells a click target needs:
        // one cell of padding, then the model.
        let line = title(MODEL, "medium", "accept-edits", 46).expect("a title");
        assert_eq!(text(&line), " mistral-medium-3.5 [medium] · accept-edits─");
        assert_eq!(line.spans[1].content.as_ref(), MODEL);
        assert_eq!(line.spans[1].style.fg, Some(USER_TEXT.color()));
        assert_eq!(line.spans[2].content.as_ref(), " ");
        assert_eq!(line.spans[3].content.as_ref(), "[medium]");
        assert_eq!(
            line.spans[3].style.fg,
            Some(NOTE.color()),
            "the effort is muted: it is read, not acted on"
        );

        // A profile that thinks not at all has no bracket: the title is the two
        // things it did have, exactly as before.
        let quiet = title(MODEL, "", "accept-edits", 46).expect("a title");
        assert_eq!(text(&quiet), " mistral-medium-3.5 · accept-edits─");

        // The effort is given up before the mode is: the gate is state the
        // reader cannot read anywhere else on the frame, the effort is not.
        let tight = title(MODEL, "medium", "read-only", 20).expect("the mode survives");
        assert_eq!(text(&tight), " read-only─");
    }

    /// The run of `line` that covers the columns `start..start + width`, found
    /// by walking the drawn text a character at a time.
    ///
    /// The walk is in cells rather than chars, because that is what a reported
    /// column is counted in: a two-cell character covers two columns, and a
    /// character only counts as inside the run when all of its cells are. This
    /// is the independent second opinion on the geometry — it reads the line
    /// the way a reader does, instead of trusting the same numbers that produced
    /// the report.
    fn columns(line: &Line<'static>, start: u16, width: u16) -> String {
        let end = start + width;
        let mut column = 0u16;
        let mut out = String::new();
        for ch in text(line).chars() {
            let cells = ch.width().unwrap_or(0) as u16;
            if column >= start && column + cells <= end {
                out.push(ch);
            }
            column += cells;
        }
        out
    }

    /// The part of `parts` that speaks for one of the three facts, if it was
    /// drawn at all.
    fn part(parts: &[(Part, u16, u16)], wanted: Part) -> Option<(u16, u16)> {
        parts
            .iter()
            .find(|(part, _, _)| *part == wanted)
            .map(|(_, start, width)| (*start, *width))
    }

    /// On a box with room to spare all three parts are reported, in the order
    /// they are drawn, at the columns their text really occupies: one cell of
    /// padding, then the name, one cell of gap, the bracket, the separator, and
    /// the mode. The numbers are the border's, not the spans': a caller that
    /// gets a column one cell off puts its target over the wrong cell, which
    /// here would be the separator rather than the gate.
    #[test]
    fn a_wide_title_reports_where_each_part_lands() {
        let (line, parts) = title_parts(MODEL, "medium", "accept-edits", 46).expect("a title");
        assert_eq!(text(&line), " mistral-medium-3.5 [medium] · accept-edits─");
        let order: Vec<Part> = parts.iter().map(|(part, _, _)| *part).collect();
        assert_eq!(
            order,
            vec![Part::Model, Part::Thinking, Part::Mode],
            "the parts come back left to right"
        );

        let flat = text(&line);
        let (start, width) = part(&parts, Part::Model).expect("the name is drawn");
        assert_eq!(start, 1, "the name follows the one cell of padding");
        assert_eq!(width, 18, "the name is eighteen cells: {start} + {width}");
        // The column just past the name holds the gap, so the run the reader
        // sees under the pointer is exactly the name.
        assert_eq!(
            &flat[start as usize..(start + width) as usize],
            MODEL,
            "the columns under the name hold the name"
        );

        let (start, width) = part(&parts, Part::Thinking).expect("the bracket is drawn");
        assert_eq!(start, 20, "the bracket starts after the name and its gap");
        assert_eq!(width, 8, "the bracket is eight cells: {start} + {width}");
        assert_eq!(
            columns(&line, start, width),
            "[medium]",
            "the columns under the bracket hold the bracket"
        );

        let (start, width) = part(&parts, Part::Mode).expect("the mode is drawn");
        assert_eq!(width, 12, "the mode is twelve cells");
        assert_eq!(
            columns(&line, start, width),
            "accept-edits",
            "the columns under the mode hold the mode"
        );
        // The line ends on its trailing padding, so the mode stops one cell
        // short of the border's own width.
        assert_eq!(
            start + width,
            line.width() as u16 - 1,
            "the mode stops where the trailing padding starts"
        );
    }

    /// A box too narrow for anything but the gate reports the gate alone. The
    /// mode still starts at column one, because the padding is drawn either
    /// way: a target that assumed the mode had the line to itself would sit one
    /// cell to the left of it.
    #[test]
    fn a_narrow_title_reports_the_mode_alone() {
        let (line, parts) = title_parts(MODEL, "", "read-only", 20).expect("the mode survives");
        assert_eq!(text(&line), " read-only─");
        assert_eq!(
            parts,
            vec![(Part::Mode, 1, 9)],
            "only the gate answers here, at column one"
        );
        assert_eq!(columns(&line, 1, 9), "read-only", "the padded gate line");
        assert_eq!(line.width(), 11, "nine cells of mode, a space either side");
    }

    /// A name cut to its floor reports the columns the cut name takes, not the
    /// ones the whole name would: the width a caller gets is a width it can put
    /// under the pointer, and four characters of a version nobody can see are
    /// not part of the line.
    #[test]
    fn a_cut_name_reports_the_columns_it_really_takes() {
        let (line, parts) = title_parts(MODEL, "", "read-only", 33).expect("a title");
        assert_eq!(text(&line), " mistral-med… · read-only─");
        let (start, width) = part(&parts, Part::Model).expect("the name is drawn");
        assert_eq!(start, 1, "a cut name still follows the padding");
        assert_eq!(width, MODEL_FLOOR as u16, "the cut name stops at the floor");
        assert!(
            width < MODEL.width() as u16,
            "the reported width is the cut name's, not the whole one's"
        );
        let shown = columns(&line, start, width);
        assert!(shown.ends_with('…'), "the cut is announced: {shown:?}");
        assert_eq!(
            UnicodeWidthStr::width(shown.as_str()) as u16,
            width,
            "the columns under the name hold everything it shows"
        );
        // The mode keeps its nine cells beside the cut name.
        assert_eq!(part(&parts, Part::Mode), Some((16, 9)));
    }

    /// The effort is reported only when its bracket is really on the line: a
    /// profile that sends no effort has no cells for a target to sit on, and
    /// giving it one would be a target over the separator.
    #[test]
    fn the_effort_is_reported_only_when_its_bracket_is_drawn() {
        let (drawn, parts) = title_parts(MODEL, "high", "accept-edits", 46).expect("a title");
        let (start, width) = part(&parts, Part::Thinking).expect("the bracket is drawn");
        assert_eq!(
            columns(&drawn, start, width),
            "[high]",
            "the bracket's text"
        );

        let (quiet, parts) = title_parts(MODEL, "", "accept-edits", 46).expect("a title");
        assert_eq!(text(&quiet), " mistral-medium-3.5 · accept-edits─");
        assert_eq!(
            part(&parts, Part::Thinking),
            None,
            "no bracket, no target for it"
        );
        // The two facts left are still reported, and the gate has moved left by
        // the bracket and its gap that are no longer drawn.
        assert_eq!(part(&parts, Part::Model), Some((1, 18)));
        assert_eq!(part(&parts, Part::Mode), Some((22, 12)));

        // The effort is the one the ladder gives up first, so the narrow box
        // reports the gate alone even with a level to show.
        let (tight, parts) = title_parts(MODEL, "medium", "read-only", 20).expect("a title");
        assert_eq!(text(&tight), " read-only─");
        assert_eq!(parts, vec![(Part::Mode, 1, 9)]);
    }

    /// A name written in two-cell characters is reported in cells, and the
    /// parts after it keep their columns: a run measured in chars would leave
    /// the gate's target twelve cells short of the gate on a name like this one.
    #[test]
    fn two_cell_characters_do_not_shift_the_parts_after_them() {
        let wide = "漢字漢字漢字漢字漢字漢字";
        let (line, parts) = title_parts(wide, "", "read-only", 40).expect("a title");
        assert_eq!(text(&line), format!(" {wide} · read-only─"));
        let (start, width) = part(&parts, Part::Model).expect("the name is drawn");
        assert_eq!(start, 1, "the padding is one cell whatever the name holds");
        assert_eq!(
            width, 24,
            "six two-cell characters cover twenty-four columns"
        );
        assert_eq!(columns(&line, start, width), wide, "the name's own columns");
        let (start, width) = part(&parts, Part::Mode).expect("the mode is drawn");
        assert_eq!(
            start, 28,
            "the gate starts after the name and the separator"
        );
        assert_eq!(
            columns(&line, start, width),
            "read-only",
            "the gate's columns"
        );
        assert_eq!(line.width(), 38, "the line is measured in cells too");
    }
}
