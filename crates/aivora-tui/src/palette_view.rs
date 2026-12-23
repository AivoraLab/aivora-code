//! How the slash-command palette is drawn.
//!
//! Rendering only: it takes the window `palette` decided on and returns the
//! lines for a `Paragraph`, so no key, no `App` and no terminal is involved.
//!
//! The popup is drawn above the composer, over the bottom of the transcript, so
//! it cannot lean on anything already on screen: it brings its own rounded
//! frame, its own two columns and its own scrollbar, and it fills exactly the
//! rect the layout handed it. A terminal is resized through sizes with no room
//! for a frame at all, so every measurement here is saturating and the
//! degenerate sizes give their space back as blanks.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::palette::{PaletteView, RowView};
use crate::transcript::{clip, wrap};

/// The popup, exactly `area.height` lines tall and never wider than
/// `area.width`.
pub(crate) fn block(view: &PaletteView<'_>, area: Rect) -> Vec<Line<'static>> {
    let width = area.width as usize;
    let height = area.height as usize;

    // Two rows and two columns are the least a frame can be drawn in. Below
    // that there is nowhere to put a rule, let alone a name, so the popup hands
    // its space back untouched rather than indexing into a frame that is not
    // there.
    if width < 2 || height < 2 {
        return (0..height)
            .map(|_| Line::from(Span::raw(" ".repeat(width))))
            .collect();
    }

    let inner_w = width - 2;
    let inner_h = height - 2;
    // The bar borrows the last inner column, so the two text columns share what
    // the border leaves once the bar has taken its cell. A popup too narrow to
    // have an inner column draws no bar: the frame wins over the hint.
    let bar = view.overflow && inner_w > 0;
    let columns = Columns::new(view, inner_w.saturating_sub(usize::from(bar)));
    let border = Style::default().fg(crate::GROUP_BAR.color());
    let thumb = thumb_row(view.offset, inner_h);
    // `palette` hands over a window no taller than the popup, so this is inert
    // for it. A window longer than its popup is scrolled up to the selection
    // instead of drawing the highlight off the bottom, where nobody would see
    // which entry `Tab` is about to type.
    let first = view.selected.saturating_add(1).saturating_sub(inner_h);

    let mut lines = Vec::with_capacity(height);
    lines.push(rule('╭', '╮', width, border));
    for row in 0..inner_h {
        let at = first + row;
        let style = if at == view.selected {
            // The transcript paints a drag selection with this pair, so the
            // chosen row reads as the same kind of mark rather than a fifth
            // colour nobody has seen before.
            Style::default()
                .fg(crate::SELECT_TEXT.color())
                .bg(crate::SELECT_BG.color())
        } else {
            // Anything else is left to the caller's style, so the popup sits on
            // whatever the frame is painting behind it.
            Style::default()
        };
        let mut spans = Vec::with_capacity(5);
        spans.push(Span::styled("│", border));
        match view.rows.get(at) {
            Some(entry) => spans.extend(columns.spans(entry, style)),
            // Rows past the end of the list are the empty part of the box: it
            // keeps its shape instead of growing a lid over the last entry.
            None => spans.push(Span::styled(" ".repeat(columns.body()), style)),
        }
        if bar {
            // Half a block is a thumb narrow enough to live in one column of a
            // popup that is otherwise all thin rules.
            let glyph = if row == thumb { '▐' } else { '│' };
            spans.push(Span::styled(glyph.to_string(), style));
        }
        spans.push(Span::styled("│", border));
        lines.push(Line::from(spans));
    }
    lines.push(rule('╰', '╯', width, border));
    lines
}

/// A horizontal rule of `width` cells, cornered at both ends.
fn rule(left: char, right: char, width: usize, style: Style) -> Line<'static> {
    let fill = "─".repeat(width.saturating_sub(2));
    Line::from(Span::styled(format!("{left}{fill}{right}"), style))
}

/// How much of the inner width each column gets, worked out once for the whole
/// popup so that every row lines up under the one above it.
struct Columns {
    /// A blank before the name, when the popup is wide enough to spare one, so
    /// the names are not glued to the rule.
    lead: usize,
    /// The name column, which every row clips its name to.
    name: usize,
    /// The blanks between the columns, so the popup reads as two columns rather
    /// than as one run of words.
    gap: usize,
    /// What is left for the source label and the summary.
    right: usize,
}

impl Columns {
    /// Split `body_w` cells: about two fifths for the name, widened to the
    /// longest name the list holds so that a column of short names does not
    /// starve the summaries, and never past half so the summary always keeps the
    /// wider half of the popup.
    fn new(view: &PaletteView<'_>, body_w: usize) -> Columns {
        let share = body_w * 2 / 5;
        let half = body_w / 2;
        let longest = view
            .rows
            .iter()
            .map(|row| row.name.chars().count())
            .max()
            .unwrap_or(0);
        let lead = usize::from(body_w > 0);
        let name = share
            .max(longest.min(half))
            .min(body_w.saturating_sub(lead));
        let gap = 2.min(body_w.saturating_sub(lead + name));
        let right = body_w.saturating_sub(lead + name + gap);
        Columns {
            lead,
            name,
            gap,
            right,
        }
    }

    /// Every cell the columns share, so that an empty row can be padded to the
    /// same width as a written one.
    fn body(&self) -> usize {
        self.lead + self.name + self.gap + self.right
    }

    /// One row between the borders: blank, name, gap, then the label and the
    /// summary. Each piece is padded out to the column it was given, because a
    /// styled span paints its background behind every cell it covers and the
    /// highlight has to reach both rules.
    fn spans(&self, row: &RowView<'_>, style: Style) -> Vec<Span<'static>> {
        let mut spans = Vec::with_capacity(4);
        if self.lead > 0 {
            spans.push(Span::styled(" ", style));
        }
        if self.name > 0 {
            let name = fit(row.name, self.name);
            spans.push(Span::styled(padded(&name, self.name), style));
        }
        if self.gap > 0 {
            spans.push(Span::styled(" ".repeat(self.gap), style));
        }
        if self.right > 0 {
            let right = right_column(row.label, row.summary, self.right);
            spans.push(Span::styled(padded(&right, self.right), style));
        }
        spans
    }
}

/// The right column: where the entry came from, a middle dot, then what it
/// does, cut to one line.
///
/// One entry is one row of a popup, so a summary that wraps further is cut
/// rather than allowed to push the next entry down. The wrap comes first so
/// that a friendly break can be found, and `clip` marks a summary that carries
/// on with an ellipsis so it is not mistaken for one that ends there.
fn right_column(label: &str, summary: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let text = format!("{label} · {summary}");
    let pieces = wrap(&text, width);
    let mut cut = if pieces.len() <= 1 || width < 2 {
        // Either it fits on the row, or the column is a single cell wide and
        // there is no room to say that it does not.
        pieces.first().cloned().unwrap_or_default()
    } else {
        clip(&text, width)
    };
    // An emoji is one character over two cells, so a character count is not yet
    // a cell count: trim until the column really does hold the text.
    while cell_width(&cut) > width {
        cut.pop();
    }
    cut
}

/// `text` in at most `width` cells, marked with an ellipsis when something was
/// lost.
///
/// The cut itself goes through the transcript's own `clip`, which counts
/// characters, so a Vietnamese letter is never split across its bytes. `clip`
/// widens itself to two cells to fit its mark, which a one-cell column has no
/// room for, so the narrowest column takes the first character and no more.
fn fit(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut cut = if width == 1 {
        text.chars().next().map(String::from).unwrap_or_default()
    } else {
        clip(text, width)
    };
    while cell_width(&cut) > width {
        cut.pop();
    }
    cut
}

/// `text` followed by the blanks that fill `width` cells.
fn padded(text: &str, width: usize) -> String {
    format!(
        "{text}{}",
        " ".repeat(width.saturating_sub(cell_width(text)))
    )
}

/// Cells, not bytes or characters: what the terminal charges the text for, which
/// is what the widths above are counted in.
fn cell_width(text: &str) -> usize {
    Span::raw(text).width()
}

/// Which cell of the bar holds the thumb.
///
/// `PaletteView` carries no total length, so the thumb cannot be sized or placed
/// against the whole list: the only facts here are how many rows were scrolled
/// past and how tall the track is. The window is therefore treated as a slice of
/// a list that ends just past it, which moves the thumb down as the reader
/// scrolls and keeps it inside the track. A real bar needs the total, so that
/// the thumb can shrink as the list grows; that is a change to the contract
/// between `palette` and this module, not something to invent here.
fn thumb_row(offset: usize, track: usize) -> usize {
    if track < 2 {
        return 0;
    }
    offset.saturating_mul(track - 1) / offset.saturating_add(track)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::widgets::Paragraph;
    use ratatui::Terminal;

    /// Three entries, one per source, with a name long enough to want a column
    /// of its own.
    fn rows() -> Vec<RowView<'static>> {
        vec![
            RowView {
                name: "/model [id]",
                label: "builtin",
                summary: "pick the model this session talks to",
            },
            RowView {
                name: "/help",
                label: "builtin",
                summary: "list what this build answers",
            },
            RowView {
                name: "commit",
                label: "project",
                summary: "write the message from the real diff",
            },
        ]
    }

    /// A window over those rows, the way `palette` builds one.
    fn view<'a>(rows: &[RowView<'a>], selected: usize, overflow: bool) -> PaletteView<'a> {
        PaletteView {
            rows: rows.to_vec(),
            selected,
            offset: 0,
            overflow,
        }
    }

    /// The popup drawn into a fixed-size frame, so that the assertions read the
    /// same cells a reader would see.
    fn draw(view: &PaletteView<'_>, width: u16, height: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        let lines = block(view, Rect::new(0, 0, width, height));
        terminal
            .draw(|frame| frame.render_widget(Paragraph::new(lines), frame.area()))
            .expect("draw");
        terminal
    }

    /// The screen as rows of glyphs, one string per line.
    fn screen(terminal: &Terminal<TestBackend>) -> Vec<String> {
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect()
            })
            .collect()
    }

    /// The popup is drawn into a rect the layout chose, so it has to fill it
    /// exactly: a line short leaves a hole in the frame and a line over runs
    /// into the composer.
    #[test]
    fn the_popup_is_exactly_as_tall_as_its_area() {
        let rows = rows();
        for height in [1u16, 2, 3, 5, 12] {
            let lines = block(&view(&rows, 0, false), Rect::new(0, 0, 40, height));
            assert_eq!(lines.len(), height as usize, "height {height}");
        }
    }

    /// A line that is one cell too wide pushes the closing rule out of the
    /// popup, so the frame has to close at every width it is asked for.
    #[test]
    fn no_line_is_wider_than_the_area() {
        let rows = rows();
        for width in [1u16, 2, 3, 4, 12, 40, 120] {
            for overflow in [false, true] {
                let view = view(&rows, 1, overflow);
                for line in block(&view, Rect::new(0, 0, width, 6)) {
                    assert!(
                        line.width() <= width as usize,
                        "{width} wide, overflow {overflow}: {line:?}"
                    );
                }
            }
        }
    }

    /// A drag selection in the transcript is painted this way, so the chosen row
    /// is the same highlight, across the whole line rather than under the
    /// letters alone: a row lit up to the last glyph reads as broken in two.
    #[test]
    fn the_selected_row_is_highlighted_between_the_borders() {
        let rows = rows();
        let terminal = draw(&view(&rows, 1, false), 40, 5);
        let buffer = terminal.backend().buffer();
        // Row 0 is the top rule, rows 1 to 3 the entries, row 4 the bottom one,
        // so the second entry is the selected row here.
        for x in 1..39u16 {
            assert_eq!(
                buffer[(x, 2)].bg,
                crate::SELECT_BG.color(),
                "column {x} of the row"
            );
        }
        assert_eq!(
            buffer[(2, 2)].fg,
            crate::SELECT_TEXT.color(),
            "the text is the highlight's"
        );
        // The rules keep their own colour, and the rows either side of the
        // chosen one are not painted at all.
        assert_ne!(buffer[(0, 2)].bg, crate::SELECT_BG.color(), "left rule");
        assert_ne!(buffer[(39, 2)].bg, crate::SELECT_BG.color(), "right rule");
        assert_ne!(buffer[(2, 1)].bg, crate::SELECT_BG.color(), "the row above");
    }

    /// The frame is the rounded one the composer already uses, its rules are the
    /// soft rail colour, and the two columns read left to right: the name that
    /// is typed, then where it came from and what it does.
    #[test]
    fn the_popup_frames_a_name_and_a_summary() {
        let rows = rows();
        let terminal = draw(&view(&rows, 0, false), 60, 5);
        let screen = screen(&terminal);
        assert!(
            screen[0].starts_with('╭') && screen[0].ends_with('╮'),
            "{:?}",
            screen[0]
        );
        assert!(
            screen[4].starts_with('╰') && screen[4].ends_with('╯'),
            "{:?}",
            screen[4]
        );
        assert_eq!(
            terminal.backend().buffer()[(0, 0)].fg,
            crate::GROUP_BAR.color(),
            "the frame is the soft rail colour"
        );
        assert!(screen[1].contains("/model [id]"), "{:?}", screen[1]);
        assert!(screen[1].contains("builtin ·"), "{:?}", screen[1]);
        let name = screen[1].find("/model").expect("a name");
        let label = screen[1].find("builtin").expect("a label");
        assert!(name < label, "the name is on the left: {:?}", screen[1]);
        // The entry's summary ends in the row rather than running into the rule.
        assert!(screen[1].ends_with('│'), "row one closes: {:?}", screen[1]);
    }

    /// The bar is the only hint that the list carries on, so it is drawn for a
    /// window that is short of rows and left out when the whole list fits.
    #[test]
    fn the_bar_carries_a_thumb_only_when_rows_are_out_of_view() {
        let rows = rows();
        let scrolled = screen(&draw(&view(&rows, 0, true), 30, 6));
        assert!(
            scrolled.iter().any(|row| row.contains('▐')),
            "a thumb: {scrolled:?}"
        );
        // The bar owns the last inner column, and the thumb sits at its top
        // while nothing has been scrolled past.
        assert_eq!(
            scrolled[1].chars().nth(28),
            Some('▐'),
            "the thumb starts at the top: {:?}",
            scrolled[1]
        );
        assert_eq!(scrolled[2].chars().nth(28), Some('│'), "the track");

        let whole = screen(&draw(&view(&rows, 0, false), 30, 6));
        assert!(!whole.iter().any(|row| row.contains('▐')), "{whole:?}");
        assert!(
            !whole[1]
                .chars()
                .nth(28)
                .is_some_and(|glyph| glyph == '│' || glyph == '▐'),
            "no bar at all: {:?}",
            whole[1]
        );
    }

    /// A resize walks through sizes with no room for a frame, and the popup must
    /// not be the first thing on screen to panic.
    #[test]
    fn a_tiny_area_still_draws() {
        let rows = rows();
        for (width, height) in [(1u16, 1u16), (12, 3), (2, 2), (3, 2), (1, 8), (12, 1)] {
            let view = view(&rows, 2, true);
            let lines = block(&view, Rect::new(0, 0, width, height));
            assert_eq!(lines.len(), height as usize, "{width}x{height}");
            for line in &lines {
                assert!(line.width() <= width as usize, "{width}x{height}: {line:?}");
            }
            let screen = screen(&draw(&view, width, height));
            assert_eq!(screen.len(), height as usize, "{width}x{height} drawn");
        }
    }

    /// Vietnamese is several bytes a letter, so a summary measured in bytes
    /// would walk past the rule and push the frame apart. It is measured in
    /// characters, and the row still closes.
    #[test]
    fn a_long_vietnamese_summary_stays_inside_the_popup() {
        let rows = vec![RowView {
            name: "/model [id]",
            label: "builtin",
            summary: "chọn mô hình mà phiên này trò chuyện cùng, đổi giữa chừng cũng được 🌊",
        }];
        let view = view(&rows, 0, false);
        let screen = screen(&draw(&view, 30, 3));
        assert_eq!(screen.len(), 3);
        for row in &screen {
            assert_eq!(row.chars().count(), 30, "a full row: {row:?}");
        }
        assert!(screen[1].starts_with('│'), "it opens: {:?}", screen[1]);
        assert!(screen[1].ends_with('│'), "it closes: {:?}", screen[1]);
        assert!(screen[1].contains("builtin"), "{:?}", screen[1]);
        assert!(
            screen[1].contains('…'),
            "the cut is marked: {:?}",
            screen[1]
        );
    }

    /// A summary short enough to fit is drawn whole, accents and all, rather
    /// than clipped for the sake of the column.
    #[test]
    fn a_vietnamese_summary_that_fits_is_drawn_whole() {
        let rows = vec![RowView {
            name: "/model",
            label: "builtin",
            summary: "chọn mô hình cho phiên này",
        }];
        let view = view(&rows, 0, false);
        let screen = screen(&draw(&view, 90, 3));
        assert!(
            screen[1].contains("builtin · chọn mô hình cho phiên này"),
            "{:?}",
            screen[1]
        );
        assert!(!screen[1].contains('…'), "{:?}", screen[1]);
    }
}
