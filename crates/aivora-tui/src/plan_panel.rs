//! The plan the agent offered: its words, its steps, and the three answers.
//!
//! A planning turn ends in something to approve rather than in work done, and this
//! is where the reader approves it. The panel docks where the composer would be,
//! for the reason every other panel here does: one slot, one thing asking for it.
//! Top to bottom it is the title, the plan's own words, the steps it recorded, and
//! then the foot — run it, revise it, or drop it — with the keys under it.
//!
//! Two halves, in this order. [`Panel`] is the state machine: it turns one key at a
//! time into an [`Action`] the caller carries out, and while the middle answer's
//! composer is open it takes the typed letters instead. Nothing here sends
//! anything — this is the last crate in the chain, so "run this plan" is a request
//! for the caller, never something this file performs.
//!
//! [`drawn`] is the other half, and it answers twice from one reading: the rows to
//! paint and the cells each of the three choices is pressed on. They are one
//! function because a press and a hover both have to ask what was drawn — the same
//! bargain the jump chip makes — so the three answer areas cannot drift from the
//! words they stand for when a status word, a count or a narrow frame moves a
//! column.
//!
//! The plan is a reading and the choices are the answer, so a frame too short for
//! both gives its rows to the choices: the head is cut, never the foot.

use super::*;

use unicode_width::UnicodeWidthChar;

/// The three answers, in the order they are drawn and numbered.
pub const CHOICES: usize = 3;

/// The most rows the plan's own words take, before the rest is a count.
const MAX_PLAN_ROWS: usize = 5;

/// The most rows the checklist takes, for the same reason the plan bar caps its
/// own: a plan of forty steps would take the whole frame and leave the reader no
/// page to read it beside.
const MAX_STEP_ROWS: usize = 6;

/// One cell of air on each side of the separator between two choices.
const SEPARATOR: &str = " · ";

/// The air in front of every row of the plan and of its steps: two cells, so the
/// plan reads as a block held by the foot below it rather than as lines of the
/// page that happen to start at its left edge.
const INDENT: &str = "  ";

/// What one key or one press asked the surface to do.
///
/// The three lead to three different turns, which is why this is not an approval:
/// running a plan executes it, revising it plans again, and dropping it runs
/// nothing at all.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// Execute the plan.
    Run,
    /// Plan again, with the reader's words in front of the model.
    Revise { feedback: String },
    /// Drop it: nothing runs, and the posture the session is in stands.
    Cancel,
}

/// What one cell of the foot asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// One of the three choices, by index into [`CHOICES`] order.
    Choice(u8),
}

/// The panel as the frame sees it: everything [`drawn`] needs, and nothing that
/// can change under the borrow.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct View {
    /// The plan in the words the model used.
    pub plan: String,
    /// The steps it recorded, in the order it wrote them.
    pub steps: Vec<TodoItem>,
    /// The chosen choice, an index into [`CHOICES`] order.
    pub selected: usize,
    /// The reader's words, while the middle answer's composer is open.
    pub draft: Option<String>,
    /// The language the panel's own words are drawn in.
    pub lang: Lang,
}

/// The panel's state machine: the offer it is showing and what the reader has
/// done with it so far.
#[derive(Clone)]
pub struct Panel {
    plan: String,
    steps: Vec<TodoItem>,
    selected: usize,
    /// The composer's contents, while the middle answer is being written. `None`
    /// while the three choices are the only thing on screen.
    draft: Option<String>,
    lang: Lang,
}

impl Panel {
    /// A panel over the plan the agent offered, with the first choice chosen.
    ///
    /// The first choice rather than none: a foot with no selection is a foot
    /// `Enter` cannot answer, and a reader who opened this to run the plan is one
    /// key away from it.
    pub fn new(plan: String, steps: Vec<TodoItem>, lang: Lang) -> Panel {
        Panel {
            plan,
            steps,
            selected: 0,
            draft: None,
            lang,
        }
    }

    /// Draw this panel in `lang` from the next frame on: `/lang` moves the words
    /// of a panel that is already asking for an answer.
    pub fn set_lang(&mut self, lang: Lang) {
        self.lang = lang;
    }

    /// Whether the reader is writing the words the middle answer carries. The
    /// event loop reads this to know the letters are the composer's.
    pub fn typing(&self) -> bool {
        self.draft.is_some()
    }

    /// The panel as the frame draws it.
    pub fn view(&self) -> View {
        View {
            plan: self.plan.clone(),
            steps: self.steps.clone(),
            selected: self.selected.min(CHOICES - 1),
            draft: self.draft.clone(),
            lang: self.lang,
        }
    }

    /// One key while the panel is up.
    ///
    /// While the composer is open it takes every printable letter: the reader is
    /// writing the words the next plan starts from, and a letter that also moved
    /// the choice would be two answers to one key. `Esc` there goes back to the
    /// three choices rather than dropping the plan, because a reader who has
    /// started typing means to say something, not to leave.
    pub fn key(&mut self, code: KeyCode, ctrl: bool) -> Option<Action> {
        if let Some(draft) = self.draft.as_mut() {
            match code {
                KeyCode::Esc => self.draft = None,
                // Nothing typed is nothing to send: an empty revision would be a
                // planning turn with no words in front of the model, which is the
                // one turn this answer exists to avoid.
                KeyCode::Enter => {
                    let words = draft.trim().to_string();
                    if !words.is_empty() {
                        return Some(Action::Revise { feedback: words });
                    }
                }
                KeyCode::Backspace => {
                    draft.pop();
                }
                // A control character is refused for the reason a paste drops
                // one: the frame prints what the box holds, so an escape
                // sequence would be read by the terminal rather than drawn.
                KeyCode::Char(character) if !ctrl && !character.is_control() => {
                    draft.push(character)
                }
                _ => {}
            }
            return None;
        }
        match code {
            KeyCode::Esc => Some(Action::Cancel),
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
                None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected = (self.selected + 1).min(CHOICES - 1);
                None
            }
            KeyCode::Enter | KeyCode::Char(' ') => self.choose(self.selected),
            KeyCode::Char('1') => self.choose(0),
            KeyCode::Char('2') | KeyCode::Char('r') => self.choose(1),
            KeyCode::Char('3') => self.choose(2),
            _ => None,
        }
    }

    /// A press on one of the three answer areas [`drawn`] named.
    pub fn press(&mut self, act: Act) -> Option<Action> {
        match act {
            Act::Choice(at) => self.choose(usize::from(at)),
        }
    }

    /// The one door a choice leaves by, whether it came from a key or a press.
    ///
    /// The middle choice is not an answer until the reader has said what to
    /// change, so reaching it opens the composer and returns nothing: the action
    /// leaves on `Enter`, with the words.
    fn choose(&mut self, at: usize) -> Option<Action> {
        match at {
            0 => Some(Action::Run),
            1 => {
                self.selected = 1;
                self.draft = Some(String::new());
                None
            }
            _ => Some(Action::Cancel),
        }
    }
}

/// What one frame of the panel is: the rows it drew and the cells each choice is
/// pressed on, worked out together.
#[derive(Default)]
pub struct Drawn {
    /// The rows to paint, top to bottom.
    pub lines: Vec<Line<'static>>,
    /// One rectangle per choice the frame could draw, in screen cells.
    pub cells: Vec<(Rect, Act)>,
}

/// The panel at `area`, and the cells its three answers answer on.
///
/// `hovered` is the choice the pointer is resting on, by index into [`CHOICES`]
/// order: it takes the tint every click target takes and nothing else moves, so a
/// choice cannot shift out from under the hand about to press it.
///
/// A frame narrower than the words draws what fits rather than a wider frame — the
/// rule every row of this surface follows — and a choice the width cut off whole is
/// not a target at all: a press may only land on cells the frame really drew.
pub fn drawn(view: &View, area: Rect, hovered: Option<usize>) -> Drawn {
    if area.width == 0 || area.height == 0 {
        return Drawn::default();
    }
    let width = area.width as usize;
    let head = head_lines(view, width);
    let (foot, presses) = foot_row(view, hovered);
    let mut tail = vec![foot, keys_line(view, width)];
    if let Some(draft) = view.draft.as_deref() {
        tail.push(draft_line(draft, width, view.lang));
    }
    // The choices are the whole point of the panel, so they keep their rows and
    // the reading above them is cut to what is left.
    let mut lines = head;
    lines.truncate((area.height as usize).saturating_sub(tail.len()));
    let foot_at = lines.len() as u16;
    lines.extend(tail);
    lines.truncate(area.height as usize);
    let cells = if foot_at < area.height {
        presses
            .into_iter()
            .filter_map(|(column, wide, act)| {
                let wide = usize::from(wide).min(width.saturating_sub(usize::from(column)));
                (wide > 0).then(|| {
                    (
                        Rect::new(
                            area.x.saturating_add(column),
                            area.y.saturating_add(foot_at),
                            wide as u16,
                            1,
                        ),
                        act,
                    )
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    Drawn { lines, cells }
}

/// The rows the panel wants at `width`, which is what a dock asks for before it is
/// given its height. The cells are the same arithmetic and are not read here.
pub fn lines(view: &View, width: u16, height: u16) -> Vec<Line<'static>> {
    drawn(view, Rect::new(0, 0, width, height), None).lines
}

/// The head: the title, the plan's words and the steps it recorded, with a blank
/// row before the foot at the end.
///
/// The plan's own text is wrapped at this width and cut to [`MAX_PLAN_ROWS`], and
/// the checklist to [`MAX_STEP_ROWS`]; what is cut is said rather than dropped, so
/// a plan that continues below reads as a plan that continues rather than as one
/// that ends here.
fn head_lines(view: &View, width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![title_line(view, width), Line::default()];
    lines.extend(plan_lines(view, width));
    if !view.steps.is_empty() {
        lines.push(Line::default());
        for item in view.steps.iter().take(MAX_STEP_ROWS) {
            lines.push(step_line(item, width));
        }
        if view.steps.len() > MAX_STEP_ROWS {
            lines.push(more_line(
                view.steps.len() - MAX_STEP_ROWS,
                width,
                view.lang,
            ));
        }
    }
    lines.push(Line::default());
    lines
}

/// What the panel calls itself, and how many steps it is offering.
fn title_line(view: &View, width: usize) -> Line<'static> {
    let steps = view.steps.len();
    let title = if steps == 0 {
        lang::plan::TITLE.of(view.lang).to_string()
    } else {
        lang::plan::TITLE_STEPS
            .of(view.lang)
            .replace("{steps}", &steps.to_string())
    };
    Line::from(vec![
        Span::styled(INDENT.to_string(), Style::default()),
        Span::styled(
            clip(&title, width.saturating_sub(INDENT.len())),
            Style::default()
                .fg(CYAN.color())
                .add_modifier(Modifier::BOLD),
        ),
    ])
}

/// The plan in the model's own words, wrapped and capped.
fn plan_lines(view: &View, width: usize) -> Vec<Line<'static>> {
    let body = width.saturating_sub(INDENT.len()).max(1);
    let mut rows: Vec<Line<'static>> = transcript::wrap(view.plan.trim(), body)
        .into_iter()
        .map(|row| {
            Line::from(Span::styled(
                format!("{INDENT}{row}"),
                Style::default().fg(USER_TEXT.color()),
            ))
        })
        .collect();
    if rows.len() > MAX_PLAN_ROWS {
        let hidden = rows.len() - (MAX_PLAN_ROWS - 1);
        rows.truncate(MAX_PLAN_ROWS - 1);
        rows.push(more_line(hidden, width, view.lang));
    }
    rows
}

/// One step of the plan, under the mark its state earns: the same three marks the
/// plan bar above the composer uses, so a checklist reads the same in both places.
fn step_line(item: &TodoItem, width: usize) -> Line<'static> {
    let (mark, tone) = match item.status {
        TodoStatus::Completed => (todo_bar::COMPLETED_MARK, NOTE),
        TodoStatus::InProgress => (todo_bar::IN_PROGRESS_MARK, CYAN),
        TodoStatus::Pending => (todo_bar::PENDING_MARK, NOTE),
    };
    let words = width.saturating_sub(INDENT.len() + mark.len() + 1);
    Line::from(vec![
        Span::styled(INDENT.to_string(), Style::default()),
        Span::styled(format!("{mark} "), Style::default().fg(tone.color())),
        Span::styled(
            clip(&item.content, words),
            Style::default().fg(USER_TEXT.color()),
        ),
    ])
}

/// What was cut, said in one row: `… 3 more rows`.
fn more_line(hidden: usize, width: usize, lang: Lang) -> Line<'static> {
    let words = lang::plan::MORE
        .of(lang)
        .replace("{n}", &hidden.to_string());
    Line::from(vec![
        Span::styled(INDENT.to_string(), Style::default()),
        Span::styled(
            clip(&words, width.saturating_sub(INDENT.len())),
            Style::default().fg(NOTE.color()),
        ),
    ])
}

/// The three choices, as one row of buttons, and where each of them sits.
///
/// A button is its number, a space and its words — the space between the two
/// belongs to the button — while the ` · ` separators between buttons belong to
/// neither. That is what a hover covers: the buttons, and nothing else. The chosen
/// one wears the band a chosen row wears in the docks, so the answer `Enter` would
/// give is readable at a glance.
fn foot_row(view: &View, hovered: Option<usize>) -> (Line<'static>, Vec<(u16, u16, Act)>) {
    let quiet = Style::default().fg(NOTE.color());
    let keyed = Style::default()
        .fg(CYAN.color())
        .add_modifier(Modifier::BOLD);
    let mut spans = vec![Span::styled(INDENT.to_string(), Style::default())];
    let mut presses = Vec::with_capacity(CHOICES);
    let mut used = INDENT.len();
    for (at, words) in lang::plan::CHOICES.iter().enumerate() {
        if at > 0 {
            spans.push(Span::styled(SEPARATOR, quiet));
            used += UnicodeWidthStr::width(SEPARATOR);
        }
        let (number_style, words_style) = if hovered == Some(at) {
            (mouse::hover_accent(), mouse::hover_style())
        } else if view.selected == at {
            (
                Style::default()
                    .bg(SELECT_BG.color())
                    .fg(CYAN.color())
                    .add_modifier(Modifier::BOLD),
                Style::default()
                    .bg(SELECT_BG.color())
                    .fg(SELECT_TEXT.color())
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            (keyed, quiet)
        };
        let number = format!("[{}]", at + 1);
        let words = format!(" {}", words.of(view.lang));
        let wide = UnicodeWidthStr::width(number.as_str()) + UnicodeWidthStr::width(words.as_str());
        spans.push(Span::styled(number, number_style));
        spans.push(Span::styled(words, words_style));
        presses.push((used as u16, wide as u16, Act::Choice(at as u8)));
        used += wide;
    }
    (Line::from(spans), presses)
}

/// The keys under the foot, in the words of what the panel is doing: choosing
/// between three answers, or sending the words the middle one waits for.
fn keys_line(view: &View, width: usize) -> Line<'static> {
    let words = if view.draft.is_some() {
        lang::plan::KEYS_TYPING.of(view.lang)
    } else {
        lang::plan::KEYS.of(view.lang)
    };
    Line::from(Span::styled(
        clip(words, width),
        Style::default().fg(NOTE.color()),
    ))
}

/// The composer the middle answer opens: the reader's words, with the caret at the
/// end of them.
///
/// The words are read from their tail when they outgrow the row, because the
/// reader's eye is where they are typing: the start of a long sentence scrolling
/// out is the ordinary behaviour of a composer, and a caret off screen is not.
fn draft_line(draft: &str, width: usize, lang: Lang) -> Line<'static> {
    let lead = lang::plan::DRAFT.of(lang);
    let room = width
        .saturating_sub(UnicodeWidthStr::width(lead) + 1)
        .max(1);
    Line::from(vec![
        Span::styled(lead.to_string(), Style::default().fg(PROMPT.color())),
        Span::styled(tail(draft, room), Style::default().fg(USER_TEXT.color())),
        Span::styled("▌", Style::default().fg(PROMPT.color())),
    ])
}

/// `text` cut to `width` cells, ending in an ellipsis when anything was lost.
fn clip(text: &str, width: usize) -> String {
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for character in text.chars() {
        let wide = UnicodeWidthChar::width(character).unwrap_or(0);
        if used + wide > width - 1 {
            break;
        }
        out.push(character);
        used += wide;
    }
    out.push('…');
    out
}

/// The last `width` cells of `text`, whole characters only.
fn tail(text: &str, width: usize) -> String {
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    let mut kept: Vec<char> = Vec::new();
    let mut used = 0;
    for character in text.chars().rev() {
        let wide = UnicodeWidthChar::width(character).unwrap_or(0);
        if used + wide > width {
            break;
        }
        kept.push(character);
        used += wide;
    }
    kept.into_iter().rev().collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream_blocks::{app, drawn as screen};

    /// A plan in the words a planning turn ends with, and the two steps it
    /// recorded: one done and one in hand, so the checklist is drawn with both.
    fn steps() -> Vec<TodoItem> {
        vec![
            TodoItem {
                content: "read the layout".to_string(),
                status: TodoStatus::Completed,
            },
            TodoItem {
                content: "draw the panel".to_string(),
                status: TodoStatus::InProgress,
            },
        ]
    }

    /// An app offered that plan, with the answer channel in reach: the panel is
    /// opened the way the event loop opens it, and the frame is drawn the way the
    /// surface draws it, so a press can be measured against what is on screen.
    fn offered() -> (App, std::sync::mpsc::Receiver<Decision>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut a = app();
        a.answers = Some(tx);
        a.open_plan(
            "Add a plan panel above the composer and answer it with three choices.".to_string(),
            steps(),
        );
        (a, rx)
    }

    /// The frame as the reader sees it, so an assertion reads the screen back
    /// rather than the model that produced it.
    fn frame(a: &mut App) -> String {
        screen(a, 100, 30).join("\n")
    }

    /// The middle of the cells one choice answers on, which is where a reader
    /// aiming at a word lands.
    fn middle(a: &App, at: usize) -> (u16, u16) {
        let (rect, _) = a
            .plan_hits
            .iter()
            .find(|(_, act)| *act == Act::Choice(at as u8))
            .expect("the choice was drawn");
        (rect.x + rect.width / 2, rect.y)
    }

    /// The words of the panel's rows, for the assertions that read them rather
    /// than the frame they landed in.
    fn text(rows: &[Line<'static>]) -> String {
        rows.iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<String>>()
            .join("\n")
    }

    /// (a) The plan the agent offered is drawn with its three answers and the steps
    /// it came with: the words the model used, and the checklist under them, so the
    /// reader approves a plan rather than an answer.
    #[test]
    fn the_panel_draws_three_choices_and_the_plans_steps() {
        let (mut a, _answers) = offered();
        let shown = frame(&mut a);
        assert!(
            shown.contains("Plan ready"),
            "the panel names itself: {shown}"
        );
        assert!(shown.contains("2 steps"), "and counts them: {shown}");
        assert!(
            shown.contains("Add a plan panel above the composer"),
            "the plan in the model's own words: {shown}"
        );
        assert!(
            shown.contains("✓ read the layout"),
            "a step it says is done: {shown}"
        );
        assert!(
            shown.contains("▸ draw the panel"),
            "and the one it is working on: {shown}"
        );
        for choice in lang::plan::CHOICES {
            assert!(
                shown.contains(choice.en),
                "the answer «{}»: {shown}",
                choice.en
            );
        }
        assert_eq!(
            a.plan_hits.len(),
            3,
            "three answer areas, one per choice: {:?}",
            a.plan_hits
        );
    }

    /// (b) A press in the middle of a choice is that choice, and a press one cell
    /// outside the panel is nothing at all: the geometry a press is measured
    /// against is the one the words were painted with.
    #[test]
    fn a_press_on_a_choice_answers_and_a_press_outside_answers_nothing() {
        // `Run the plan`, from the middle of its cells.
        let (mut a, answers) = offered();
        frame(&mut a);
        let (x, y) = middle(&a, 0);
        a.press(x, y);
        a.release(x, y);
        assert_eq!(answers.try_recv().ok(), Some(Decision::Run), "first choice");

        // `Cancel`, the same way.
        let (mut a, answers) = offered();
        frame(&mut a);
        let (x, y) = middle(&a, 2);
        a.press(x, y);
        a.release(x, y);
        assert_eq!(
            answers.try_recv().ok(),
            Some(Decision::Cancel),
            "the third drops it"
        );

        // One cell left of the panel's answer areas is outside all of them: a
        // press on the frame around them answers nothing.
        let (mut a, answers) = offered();
        frame(&mut a);
        let (rect, _) = a.plan_hits[0];
        let (x, y) = (rect.x.saturating_sub(1), rect.y);
        a.press(x, y);
        a.release(x, y);
        assert!(
            answers.try_recv().is_err(),
            "a cell outside the panel sent nothing"
        );
        assert!(a.plan_offer.is_some(), "and the offer is still waiting");
    }

    /// (c) The middle answer is not an answer until it has the reader's words: the
    /// press opens the composer, what is typed lands in it, and `Enter` sends
    /// exactly that and nothing more.
    #[test]
    fn revise_opens_the_composer_and_sends_what_was_typed() {
        let (mut a, answers) = offered();
        frame(&mut a);
        let (x, y) = middle(&a, 1);
        a.press(x, y);
        a.release(x, y);
        assert!(
            answers.try_recv().is_err(),
            "the press only opens the composer"
        );
        assert!(
            a.plan_offer.as_ref().is_some_and(|panel| panel.typing()),
            "and the panel is taking the reader's words"
        );
        for character in "add tests".chars() {
            a.plan_key(KeyCode::Char(character), false);
        }
        let shown = frame(&mut a);
        assert!(shown.contains("add tests"), "the words are drawn: {shown}");
        a.plan_key(KeyCode::Enter, false);
        assert_eq!(
            answers.try_recv().ok(),
            Some(Decision::Revise {
                feedback: "add tests".to_string()
            }),
            "the reader's own words travel with the decision"
        );
    }

    /// The three choices are answerable from the keyboard too, and the numbers are
    /// the ones drawn beside them: a reader who reads `[1]` and types `1` gets the
    /// answer the button would have given.
    #[test]
    fn the_numbers_and_the_arrows_answer_the_same_three_choices() {
        let panel = Panel::new("p".to_string(), steps(), Lang::En);
        let mut first = panel.clone();
        assert_eq!(first.key(KeyCode::Char('1'), false), Some(Action::Run));
        let mut third = panel.clone();
        assert_eq!(third.key(KeyCode::Char('3'), false), Some(Action::Cancel));
        let mut escape = panel.clone();
        assert_eq!(escape.key(KeyCode::Esc, false), Some(Action::Cancel));
        // Down then Enter is the second choice, which opens the composer.
        let mut middle = panel.clone();
        assert_eq!(middle.key(KeyCode::Down, false), None);
        assert_eq!(middle.key(KeyCode::Enter, false), None);
        assert!(middle.typing(), "the middle answer waits for words");
        // And `Esc` there goes back to the choices rather than dropping the plan.
        let mut back = panel.clone();
        back.key(KeyCode::Char('2'), false);
        assert!(back.typing());
        back.key(KeyCode::Esc, false);
        assert!(!back.typing(), "back to the three choices");
        // The choice the reader was on is still the one chosen, so the composer
        // opens again rather than the panel answering something nobody picked.
        assert_eq!(back.key(KeyCode::Enter, false), None);
        assert!(back.typing());
    }

    /// The panel speaks both languages: a table that lost its Vietnamese half would
    /// draw English to a reader who chose Vietnamese and fail nothing anywhere else.
    #[test]
    fn the_same_panel_speaks_vietnamese() {
        let view = View {
            plan: "sửa bảng".to_string(),
            steps: steps(),
            selected: 0,
            draft: None,
            lang: Lang::Vi,
        };
        let shown = text(&lines(&view, 80, 20));
        assert!(shown.contains("Kế hoạch đã sẵn sàng"), "{shown}");
        for choice in lang::plan::CHOICES {
            assert!(shown.contains(choice.vi), "{shown}");
        }
        assert!(shown.contains("↑↓ chọn"), "the keys too: {shown}");
    }

    /// A frame too short for the plan keeps its answers: the reading above them is
    /// cut, never the foot, because a plan nobody can answer is worse than a plan
    /// whose steps the reader has to scroll for.
    #[test]
    fn a_short_panel_keeps_its_answers() {
        let view = View {
            plan: "một kế hoạch dài ".repeat(20),
            steps: steps(),
            selected: 0,
            draft: None,
            lang: Lang::En,
        };
        let short = drawn(&view, Rect::new(0, 0, 60, 5), None);
        assert_eq!(short.lines.len(), 5, "the panel is as tall as its room");
        assert!(
            text(&short.lines).contains("Run the plan"),
            "the answers survive a short frame: {:?}",
            text(&short.lines)
        );
        assert_eq!(short.cells.len(), 3, "and all three are pressable");
    }

    /// A panel with no room at all is nothing to paint and nothing to press, which
    /// is the one case that answers no cells.
    #[test]
    fn a_panel_with_no_room_answers_nothing() {
        let view = View {
            plan: "p".to_string(),
            steps: steps(),
            selected: 0,
            draft: None,
            lang: Lang::En,
        };
        for area in [Rect::new(0, 0, 0, 8), Rect::new(0, 0, 40, 0)] {
            let nothing = drawn(&view, area, None);
            assert!(nothing.lines.is_empty(), "no room to paint in: {area:?}");
            assert!(nothing.cells.is_empty(), "and none to press: {area:?}");
        }
    }

    /// A plan longer than the panel can spare says how much is below rather than
    /// stopping as though it ended: the count is the reader's only warning that
    /// the offer continues.
    #[test]
    fn a_plan_too_long_to_draw_says_how_much_is_below() {
        let view = View {
            plan: "one ".repeat(60),
            steps: (0..10)
                .map(|at| TodoItem {
                    content: format!("step {at}"),
                    status: TodoStatus::Pending,
                })
                .collect(),
            selected: 0,
            draft: None,
            lang: Lang::En,
        };
        let shown = text(&lines(&view, 60, 40));
        assert!(shown.contains("more rows"), "the cut is said: {shown}");
        assert!(
            !shown.contains("step 9"),
            "and the rows below the cap are not drawn: {shown}"
        );
    }
}
