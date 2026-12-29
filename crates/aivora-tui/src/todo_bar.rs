//! The plan bar: `≡ 3/7` and the step being worked on, above the composer.
//!
//! A turn that runs for twenty minutes needs one line that says where it is. The
//! counts on the status row answer "how far", and this answers "at what": the bar
//! is one row at the top of the loading tier, and a press — or `Ctrl+T` — opens
//! the checklist under it, one row per step, so the reader can see all three
//! states at once instead of counting boxes in their head.
//!
//! It lives in the loading tier rather than in the transcript for the reason the
//! chip does: a plan that changed must not reflow the answer the reader is
//! reading. A session with no plan draws nothing at all — not an empty bar — so a
//! run that never wrote a list has the frame it always had, row for row.
//!
//! The tier reads top to bottom as the widest thing to the narrowest: the
//! session's plan first, then what the turn is doing, then the messages waiting
//! their turn, and last the way back to the tail, which is a control for the box
//! below it. The bar therefore takes the rows above the running line, and the
//! chip keeps the row it always had, directly above the composer's own rule.

use super::*;

/// The mark the bar opens with: three stacked lines, the usual sign for a list.
const MARK: &str = "≡";
/// The marks of the three states, in the column left of every step's words.
pub(crate) const COMPLETED_MARK: &str = "✓";
pub(crate) const IN_PROGRESS_MARK: &str = "▸";
pub(crate) const PENDING_MARK: &str = "·";
/// One cell of air on each side of the separator between the count and the step.
const SEPARATOR: &str = " · ";
/// The air in front of every step's mark in the checklist: two cells, so the
/// steps read as a list held by the bar above them rather than as rows of the
/// page that happen to start at its left edge.
const INDENT: &str = "  ";
/// The most item rows the open checklist spends.
///
/// A plan of forty steps would otherwise take the whole frame and leave the
/// transcript a row; eight keeps the list readable beside the turn it describes.
/// The bar still names the step being worked on, so a list longer than the cap
/// loses nothing it was the only place to read: the count and the step in hand
/// are on the row above.
const MAX_ITEM_ROWS: usize = 8;

/// The session's plan: the list itself, and whether the reader has the
/// checklist open.
///
/// The two travel together because they are one view's state: a list that
/// changed under an open checklist stays open — the reader asked for it — and a
/// list emptied of every step closes it, because there is nothing left to fold
/// out under a bar that is no longer drawn.
#[derive(Clone, Default, Debug)]
pub(crate) struct Plan {
    pub(crate) items: Vec<TodoItem>,
    pub(crate) open: bool,
}

impl Plan {
    /// Take the list the agent wrote, keeping the reader's choice about folding
    /// it while there is still something to fold.
    pub(crate) fn set(&mut self, items: Vec<TodoItem>) {
        self.open = self.open && !items.is_empty();
        self.items = items;
    }

    /// Whether the run holds a list at all. Nothing is drawn, and no row is
    /// spent, when it holds none.
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// How many steps are done.
    pub(crate) fn done(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.status == TodoStatus::Completed)
            .count()
    }

    /// The step the agent said it is working on: the first one marked
    /// `in_progress`, because the tool asks for exactly one and a second would be
    /// a list that cannot say where it is.
    pub(crate) fn in_hand(&self) -> Option<&str> {
        self.items
            .iter()
            .find(|item| item.status == TodoStatus::InProgress)
            .map(|item| item.content.as_str())
    }

    /// Open the checklist, or fold it away. Nothing happens without a list: the
    /// bar is not on screen, so there is nothing the press could have meant.
    pub(crate) fn toggle(&mut self) {
        if !self.is_empty() {
            self.open = !self.open;
        }
    }
}

/// The rows the bar spends, and the cells of it a press answers in.
pub(crate) struct Drawn {
    /// The bar, then one row per step while the checklist is open.
    pub(crate) lines: Vec<Line<'static>>,
    /// The width of the bar row, which is the only press target here: the
    /// checklist is a reading, not a set of buttons.
    pub(crate) width: u16,
}

/// The bar and the checklist it opens, at `width` cells.
///
/// Both come back clipped to the width they were measured at, so a narrow
/// terminal is a shorter line rather than a wider frame — the rule every other
/// row of the frame follows.
pub(crate) fn drawn(plan: &Plan, hovered: bool, width: u16, lang: Lang) -> Drawn {
    if plan.is_empty() {
        return Drawn {
            lines: Vec::new(),
            width: 0,
        };
    }
    let bar = bar(plan, hovered, lang);
    let mut lines = Vec::with_capacity(1 + MAX_ITEM_ROWS);
    lines.push(bottom_bar::clip_line(&bar, width as usize));
    if plan.open {
        for item in plan.items.iter().take(MAX_ITEM_ROWS) {
            let row = item_row(item);
            lines.push(bottom_bar::clip_line(&row, width as usize));
        }
    }
    // The target is the cells the words were drawn in, never the whole row: a
    // press on the page to the right of them is a press on nothing, the way it
    // is beside the chip.
    let drawn = UnicodeWidthStr::width(line_text(&bar).as_str());
    Drawn {
        width: u16::try_from(drawn).unwrap_or(u16::MAX).min(width),
        lines,
    }
}

/// `≡ 3/7 · viết test cho layout`, or `≡ 7/7 · xong` when every step is done.
fn bar(plan: &Plan, hovered: bool, lang: Lang) -> Line<'static> {
    let done = plan.done();
    let total = plan.items.len();
    let count = Style::default().fg(if done == total {
        OK.color()
    } else {
        ASSIST_TEXT.color()
    });
    let mut spans = vec![
        Span::styled(MARK, Style::default().fg(CYAN.color())),
        Span::raw(" "),
        Span::styled(format!("{done}/{total}"), count),
        Span::styled(SEPARATOR, Style::default().fg(GROUP.color())),
    ];
    match plan.in_hand() {
        Some(step) => spans.push(Span::styled(
            step.to_string(),
            Style::default().fg(ASSIST_TEXT.color()),
        )),
        // Nothing in hand with every step done is a finished plan, and it says
        // so in as many words: a bar left reading `7/7` alone would look like a
        // count that stopped rather than a turn that is through.
        None if done == total => spans.push(Span::styled(
            lang::todo::DONE.of(lang),
            Style::default().fg(OK.color()),
        )),
        None => {}
    }
    let line = Line::from(spans);
    if !hovered {
        return line;
    }
    // Under the hand the bar lifts the way the chip does, with the accent kept on
    // the mark: the row is a target before it is a reading, and it must not move
    // under the pointer that is about to press it.
    Line::from(
        line.spans
            .into_iter()
            .enumerate()
            .map(|(index, mut span)| {
                span.style = if index == 0 {
                    mouse::hover_accent()
                } else {
                    mouse::hover_style()
                };
                span
            })
            .collect::<Vec<Span<'static>>>(),
    )
}

/// One step of the open checklist: its mark, then its words. The three states
/// differ by glyph, by colour and by word, so the list reads without colour too.
fn item_row(item: &TodoItem) -> Line<'static> {
    let (mark, style) = match item.status {
        TodoStatus::Completed => (
            COMPLETED_MARK,
            Style::default().fg(OK.color()).add_modifier(Modifier::DIM),
        ),
        TodoStatus::InProgress => (
            IN_PROGRESS_MARK,
            Style::default()
                .fg(CYAN.color())
                .add_modifier(Modifier::BOLD),
        ),
        TodoStatus::Pending => (PENDING_MARK, Style::default().fg(GROUP.color())),
    };
    // A done step is dimmed including its words — it is behind the run — while a
    // waiting step is muted and the step in hand is the brightest thing on the
    // row.
    let words = match item.status {
        TodoStatus::Completed => Style::default()
            .fg(GROUP.color())
            .add_modifier(Modifier::DIM),
        TodoStatus::InProgress => Style::default().fg(ASSIST_TEXT.color()),
        TodoStatus::Pending => Style::default().fg(NOTE.color()),
    };
    Line::from(vec![
        Span::styled(INDENT, Style::default()),
        Span::styled(mark, style),
        Span::raw(" "),
        Span::styled(item.content.clone(), words),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(content: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            content: content.to_string(),
            status,
        }
    }

    fn plan(items: Vec<TodoItem>) -> Plan {
        Plan { items, open: false }
    }

    /// The bar counts the steps and names the one in hand, and a plan with
    /// nothing left names its own end instead of a step.
    #[test]
    fn the_bar_counts_the_steps_and_names_the_one_in_hand() {
        let mut p = plan(vec![
            item("đọc layout", TodoStatus::Completed),
            item("vẽ thanh", TodoStatus::InProgress),
            item("viết test", TodoStatus::Pending),
        ]);
        assert_eq!(p.done(), 1);
        assert_eq!(p.in_hand(), Some("vẽ thanh"));
        assert_eq!(line_text(&bar(&p, false, Lang::Vi)), "≡ 1/3 · vẽ thanh");

        p.items[1].status = TodoStatus::Completed;
        p.items[2].status = TodoStatus::Completed;
        assert_eq!(p.in_hand(), None);
        assert_eq!(line_text(&bar(&p, false, Lang::Vi)), "≡ 3/3 · xong");
    }

    /// No plan is no rows: the frame spends nothing on a bar it cannot fill.
    #[test]
    fn a_session_with_no_plan_draws_nothing() {
        let empty = plan(Vec::new());
        let drawn = drawn(&empty, false, 80, Lang::Vi);
        assert!(drawn.lines.is_empty());
        assert_eq!(drawn.width, 0, "and nothing to press");
        // A step in hand with no list cannot happen, and it draws nothing either.
        let mut p = plan(Vec::new());
        p.toggle();
        assert!(!p.open, "a press on a bar that is not there folds nothing");
    }

    /// The open checklist is one row per step, with three marks for three states,
    /// and it stays capped so a long plan cannot take the transcript's rows.
    #[test]
    fn the_open_checklist_marks_the_three_states() {
        let mut p = plan(vec![
            item("đọc layout", TodoStatus::Completed),
            item("vẽ thanh", TodoStatus::InProgress),
            item("viết test", TodoStatus::Pending),
        ]);
        p.open = true;
        let rows: Vec<String> = drawn(&p, false, 80, Lang::Vi)
            .lines
            .iter()
            .map(line_text)
            .collect();
        assert_eq!(rows.len(), 4, "the bar and three steps: {rows:?}");
        assert_eq!(rows[0], "≡ 1/3 · vẽ thanh");
        assert!(rows[1].starts_with("  ✓ đọc layout"), "{rows:?}");
        assert!(rows[2].starts_with("  ▸ vẽ thanh"), "{rows:?}");
        assert!(rows[3].starts_with("  · viết test"), "{rows:?}");

        // A plan longer than the cap keeps the bar and eight steps.
        let mut long = plan(
            (0..20)
                .map(|at| item(&format!("bước {at}"), TodoStatus::Pending))
                .collect(),
        );
        long.open = true;
        assert_eq!(
            drawn(&long, false, 80, Lang::Vi).lines.len(),
            1 + MAX_ITEM_ROWS
        );
    }

    /// The bar is clipped to the width it was measured at, and its target is the
    /// cells its words really cover.
    #[test]
    fn a_narrow_frame_cuts_the_bar_and_its_target() {
        let p = plan(vec![
            item("một bước rất dài để thử cắt dòng", TodoStatus::InProgress),
            item("bước nữa", TodoStatus::Pending),
        ]);
        let wide = drawn(&p, false, 80, Lang::Vi);
        assert_eq!(
            usize::from(wide.width),
            line_text(&wide.lines[0]).chars().count()
        );
        for width in [40u16, 20, 12, 6, 3, 1] {
            let drawn = drawn(&p, false, width, Lang::Vi);
            assert!(
                drawn.width <= width,
                "{width}: {:?} is wider than the frame",
                line_text(&drawn.lines[0])
            );
            assert!(
                UnicodeWidthStr::width(line_text(&drawn.lines[0]).as_str()) <= width as usize,
                "{width}: {:?}",
                line_text(&drawn.lines[0])
            );
        }
        assert_eq!(
            drawn(&p, false, 0, Lang::Vi).width,
            0,
            "no cells, no target"
        );
    }
}
