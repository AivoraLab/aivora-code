//! Transcript model and its rendering.
//!
//! Blocks hold text, not pre-wrapped lines: the terminal width is only known
//! at draw time, and the scroll arithmetic has to agree with the wrapping, so
//! both happen here in one pass. Nothing in this module knows about events,
//! channels or the agent — it turns blocks into lines.
//!
//! The page reads in three registers, so a turn is legible at a glance:
//! a prompt in warm orange under a faint rule, everything the agent *did*
//! folded into one grey group with a bar down its children, and the reply in
//! plain light text with no marker at all.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::lang::{self, Lang};
use crate::spend;
use crate::{
    ASSIST_TEXT, CODE_TEXT, CYAN, ERR, GROUP, GROUP_BAR, NOTE, OK, PROMPT, RULE, THOUGHT_TEXT,
    TOOL_DETAIL, TOOL_NAME, USER_TEXT,
};

/// One entry in the transcript: a user prompt, a reply, reasoning, a tool
/// call, or a harness line.
pub enum Entry {
    /// A prompt the user sent, shown under `> `.
    User {
        text: String,
        /// Folded into a turn that was already running, which the page marks
        /// with `↳`: the reader can see where the conversation turned without
        /// mistaking it for a new question.
        steered: bool,
    },
    /// Assistant text; may contain minimal markdown.
    Assistant(String),
    /// Reasoning, shown dim under `┊`.
    Thought(String),
    /// A tool call and, once it finishes, its result.
    Tool {
        name: String,
        /// One-line summary of the arguments.
        detail: String,
        result: Option<ToolResult>,
    },
    /// A line from the harness: notices, slash-command output.
    Note(String),
    /// What the turn above it cost, drawn as the last row of that turn: the dim
    /// line a finished turn is closed with.
    ///
    /// It carries the numbers rather than the finished text, so a page told to
    /// speak another language redraws the row in it like every other row — and it
    /// is an entry rather than a row of the frame, because it belongs to the turn
    /// it closes and has to scroll away with it.
    Spend(spend::Spend),
}

/// What a tool call produced.
pub struct ToolResult {
    pub ok: bool,
    pub text: String,
}

impl Entry {
    /// A prompt that opens a turn.
    pub fn user(text: impl Into<String>) -> Entry {
        Entry::User {
            text: text.into(),
            steered: false,
        }
    }

    /// A prompt steered into a turn that was already running.
    pub fn steer(text: impl Into<String>) -> Entry {
        Entry::User {
            text: text.into(),
            steered: true,
        }
    }

    /// The text of a prompt, when this entry is one: what the pin over the top
    /// of the page writes, and what a click on it scrolls back to.
    pub fn prompt_text(&self) -> Option<&str> {
        match self {
            Entry::User { text, .. } => Some(text),
            _ => None,
        }
    }

    /// Append streamed text to this block when it can take one.
    pub fn append(&mut self, delta: &str) -> bool {
        match self {
            Entry::Assistant(text) | Entry::Thought(text) => {
                text.push_str(delta);
                true
            }
            _ => false,
        }
    }

    /// The block's visual lines, wrapped to `width` columns.
    ///
    /// `lang` is the page's, not the block's: every word a block draws comes from
    /// the tables at draw time, so a language changed mid-session reaches the rows
    /// that were already on screen.
    pub fn lines(&self, width: usize, lang: Lang) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        match self {
            Entry::User { text, steered } => {
                let mark = Style::default().fg(PROMPT.color());
                // A steered prompt keeps the shape of a prompt — marker, text,
                // rule — and changes only the marker, so it reads as the same
                // kind of thing, spoken mid-turn.
                let marker = if *steered { "↳ " } else { "> " };
                push_wrapped(&mut out, marker, mark, 2, text, user_style(), width);
                // A faint rule closes the prompt, so the asked question and
                // what followed it cannot be mistaken for each other.
                out.push(Line::from(Span::styled(
                    "─".repeat(width.max(1)),
                    Style::default().fg(RULE.color()),
                )));
            }
            // The reply carries no marker: it is the agent talking, not a
            // process step, and the plain text says so.
            Entry::Assistant(text) => push_markdown(&mut out, "", Style::default(), 0, text, width),
            Entry::Thought(text) => {
                push_thought(&mut out, "  ", text, width);
            }
            Entry::Tool {
                name,
                detail,
                result,
            } => {
                push_tool(&mut out, name, detail, width);
                if let Some(result) = result {
                    push_tool_result(&mut out, result, width);
                }
            }
            Entry::Note(text) => {
                push_wrapped(&mut out, "", Style::default(), 2, text, note_style(), width)
            }
            // No marker and no indent: the row closes the turn above it, and the
            // sentence it writes is one line however wide the page is, because a
            // wrapped count reads as two facts.
            Entry::Spend(cost) => {
                if let Some(line) = cost.line(lang) {
                    out.push(line);
                }
            }
        }
        out
    }

    /// Whether a blank line should precede this block, so turns are legible.
    pub fn wants_gap_before(&self) -> bool {
        matches!(self, Entry::User { .. } | Entry::Assistant(_))
    }
}

/// The whole transcript at `width`.
///
/// A run of reasoning and tool calls becomes one group, summarised on a single
/// grey line and opened into its children under a vertical bar. `groups_open`
/// is the reader's choice, so a finished turn can fold down to what it did in
/// one line.
/// A rendered transcript, and where each block's header sits, so a click can
/// be routed back to the block it landed on.
pub struct Rendered {
    pub lines: Vec<Line<'static>>,
    /// Every block of the page and the rows it owns.
    pub headers: Vec<Block>,
    /// Every prompt and the rows it covers, in page order. The pin over the
    /// top of the page is chosen from these rows.
    pub prompts: Vec<Prompt>,
}

/// A prompt on the page: the rows it covers, and whether it opens its turn or
/// was steered into one that was already running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub first: usize,
    /// Last row of the block, inclusive.
    pub last: usize,
    /// Entry index: what a click on the pin scrolls back to.
    pub index: usize,
    /// A steering message inside a section, never the section's opener.
    pub steered: bool,
}

/// The whole transcript at `width`.
///
/// A run of reasoning and tool calls becomes one group, summarised on a single
/// grey line and opened into its children under a vertical bar. A group whose
/// key is in `folded` shows only its summary, so a finished turn can be closed
/// down to what it did in one line.
pub fn transcript_lines(
    entries: &[Entry],
    width: usize,
    folded: &std::collections::BTreeSet<usize>,
    folded_items: &std::collections::BTreeSet<usize>,
    live: Option<Live>,
    durations: &std::collections::BTreeMap<usize, std::time::Duration>,
    lang: Lang,
) -> Rendered {
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut headers: Vec<Block> = Vec::new();
    let mut prompts: Vec<Prompt> = Vec::new();
    let mut at = 0usize;
    while at < entries.len() {
        let entry = &entries[at];
        if matches!(entry, Entry::Thought(_) | Entry::Tool { .. }) {
            // One turn is one group: everything it thought and ran, in order,
            // with the model's narration after it. A run per round made a
            // single request look like several.
            let start = at;
            let mut items: Vec<(usize, &Entry)> = Vec::new();
            let mut after: Vec<usize> = Vec::new();
            while at < entries.len() && !matches!(entries[at], Entry::User { .. }) {
                match &entries[at] {
                    Entry::Thought(_) | Entry::Tool { .. } => items.push((at, &entries[at])),
                    // The answer, and any note that landed during the turn —
                    // such as why it stopped — belongs below the tree, not
                    // inside it, and must not vanish. So does the line the turn
                    // is closed with, which is the last thing a turn has to say.
                    Entry::Assistant(_) | Entry::Note(_) | Entry::Spend(_) => after.push(at),
                    _ => {}
                }
                at += 1;
            }
            if !out.is_empty() {
                out.push(Line::default());
            }
            // The turn being written wears the pulse on its own line, so a
            // reader can tell "still working" from "done" without a clock.
            let running = live.is_some_and(|state| start >= state.turn_from);
            let pulse = live.map(|state| state.glyph).unwrap_or(PULSE_SOLID);
            if let [(index, entry)] = items[..] {
                // One thing done is not a tree: it is the block, so the page
                // never says `Thought` twice. It is one item, so it folds on
                // the item set — the same key a click writes — and never on a
                // second set the reader cannot see.
                let _ = folded;
                let open = !folded_items.contains(&index);
                push_item(
                    &mut out,
                    Frame::Bare,
                    width,
                    entry,
                    lang,
                    if running {
                        Marker::Live(pulse)
                    } else if open {
                        Marker::Open
                    } else {
                        Marker::Closed
                    },
                    open,
                    &mut headers,
                    Header {
                        key: index,
                        group: false,
                    },
                );
            } else {
                let open = !folded.contains(&start);
                push_group(
                    &mut out,
                    &items,
                    width,
                    if running {
                        Marker::Live(pulse)
                    } else if open {
                        Marker::Open
                    } else {
                        Marker::Closed
                    },
                    open,
                    folded_items,
                    live,
                    durations,
                    &mut headers,
                    lang,
                );
            }
            // What the model said in between follows, so the page reads as
            // "what it did" then "what it said".
            for index in after {
                // No air above the spend line: it closes the answer it sits
                // under rather than opening a paragraph of its own.
                if !matches!(entries[index], Entry::Spend(_)) {
                    out.push(Line::default());
                }
                out.extend(entries[index].lines(width, lang));
            }
            continue;
        }
        if entry.wants_gap_before() && !out.is_empty() {
            out.push(Line::default());
        }
        // A prompt is where a section starts, so its rows are what the pin over
        // the top of the page is chosen from. The gap row above it is not part
        // of the block: the pin stands for the question, not the air before it.
        let steered = matches!(entry, Entry::User { steered: true, .. });
        let opening = matches!(entry, Entry::User { .. });
        let first = out.len();
        out.extend(entry.lines(width, lang));
        if opening {
            prompts.push(Prompt {
                first,
                last: out.len().saturating_sub(1),
                index: at,
                steered,
            });
        }
        at += 1;
    }
    // Streamed replies carry their own blank lines; more than one in a row
    // only makes the page ragged. Rows are dropped here, so remember where each
    // original row landed and carry the block spans through it: a click must
    // land on the block that is on screen now, not on the row it had before.
    let mut tightened: Vec<Line<'static>> = Vec::with_capacity(out.len());
    let mut moved: Vec<Option<usize>> = vec![None; out.len()];
    for (index, line) in out.into_iter().enumerate() {
        if is_blank(&line) && tightened.last().is_some_and(is_blank) {
            continue;
        }
        moved[index] = Some(tightened.len());
        tightened.push(line);
    }
    let mut shown = tightened.len();
    while tightened.last().is_some_and(is_blank) {
        tightened.pop();
        shown = shown.saturating_sub(1);
    }
    let headers = headers
        .into_iter()
        .filter_map(|block| {
            let (first, last) = landed(&moved, block.first, block.last, shown)?;
            Some(Block {
                first,
                last,
                header: block.header,
            })
        })
        .collect();
    let prompts = prompts
        .into_iter()
        .filter_map(|prompt| {
            let (first, last) = landed(&moved, prompt.first, prompt.last, shown)?;
            Some(Prompt {
                first,
                last,
                index: prompt.index,
                steered: prompt.steered,
            })
        })
        .collect();
    Rendered {
        lines: tightened,
        headers,
        prompts,
    }
}

/// Where the raw row range `first..=last` landed once runs of blank rows were
/// collapsed and the page's tail was trimmed, or `None` when nothing of it is
/// left on screen.
///
/// A block whose tail was trimmed ends on the last row still shown, so a click
/// lands on the block that is on the page now instead of the row it had before.
fn landed(
    moved: &[Option<usize>],
    first: usize,
    last: usize,
    shown: usize,
) -> Option<(usize, usize)> {
    let first = moved.get(first).copied().flatten()?;
    if first >= shown {
        return None;
    }
    let last = moved
        .iter()
        .take(last + 1)
        .rev()
        .find_map(|row| *row)
        .unwrap_or(first)
        .min(shown.saturating_sub(1))
        .max(first);
    Some((first, last))
}

/// A line carrying nothing but padding. Markdown emits an empty span rather
/// than an empty line, so the spans are what has to be checked.
fn is_blank(line: &Line<'static>) -> bool {
    line.spans.iter().all(|span| span.content.trim().is_empty())
}

/// The pulse: a filled square, then a hollow one. The block being written
/// right now wears it instead of a fold handle, which is how a running turn
/// says so without a second kind of marker.
pub const PULSE_SOLID: char = '■';
pub const PULSE_HOLLOW: char = '□';

/// A row that a click can act on: which fold set it belongs to, and its key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    pub key: usize,
    /// `true` for the group's own summary line, `false` for one of its items.
    pub group: bool,
}

/// A block of the page and the rows it covers. The span is what a click lands
/// on: the summary row and every row under it belong to the same block, so a
/// reader does not have to hit one particular line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Block {
    pub first: usize,
    /// Last row of the block, inclusive.
    pub last: usize,
    pub header: Header,
}

/// The glyph in front of a row. A block that is happening right now wears the
/// pulse; a settled one shows whether a click would open it, and a row with
/// nothing behind it says so instead of pretending to open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    Open,
    Closed,
    Leaf,
    Live(char),
}

impl Marker {
    fn glyph(self) -> String {
        match self {
            Marker::Open => "▾ ".to_string(),
            Marker::Closed => "▸ ".to_string(),
            Marker::Leaf => "▪ ".to_string(),
            Marker::Live(frame) => format!("{frame} "),
        }
    }
}

/// The vertical run an item hangs from inside its turn.
///
/// A turn with one thing to show *is* that thing, so it has no bar. Inside an
/// open turn every row sits behind one `│ ` at column 0 — the bar lands under
/// the summary's arrow — and only the turn's very last row closes with `└ `.
/// The rule runs row by row rather than around the group, so a turn stays one
/// block without a box around it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame {
    Bare,
    Bar { last_child: bool },
}

impl Frame {
    /// The outer cells of a body row, closing the turn when it is the last one.
    fn lead(self, row_is_last: bool) -> &'static str {
        match self {
            Frame::Bare => "",
            Frame::Bar { last_child: true } if row_is_last => "└ ",
            Frame::Bar { .. } => "│ ",
        }
    }

    /// How many columns the bar takes from the text.
    fn width(self) -> usize {
        match self {
            Frame::Bare => 0,
            Frame::Bar { .. } => 2,
        }
    }
}

/// What a turn is doing right now, so the page can say so.
#[derive(Clone, Copy)]
pub struct Live {
    /// First entry of the turn still running: everything from here on is live.
    pub turn_from: usize,
    /// The entry being written; between steps there is none.
    pub entry: Option<usize>,
    /// Pulse glyph due this frame.
    pub glyph: char,
}

impl Live {
    fn at(self, index: usize) -> bool {
        self.entry == Some(index)
    }
}

/// One line for the turn — what it did, in one place — then one line per item
/// behind a bar.
///
/// ```text
/// ▾ Ran 2 commands and thought it over · 12s
/// │ ▸ Thought
/// │ ▸ edit /tmp/aivora-face-test/hello.txt
/// └ ▪ bash ls /nope
/// ```
///
/// A group and every item in it open and close on their own. The turn that is
/// running wears the pulse instead of a handle, so "working" and "done" never
/// share a glyph. The duration is the turn's wall clock, and once the turn is
/// over it joins the summary line, so the cost of a turn is written beside what
/// the turn did.
#[allow(clippy::too_many_arguments)]
fn push_group(
    out: &mut Vec<Line<'static>>,
    items: &[(usize, &Entry)],
    width: usize,
    own: Marker,
    expanded: bool,
    folded_items: &std::collections::BTreeSet<usize>,
    live: Option<Live>,
    durations: &std::collections::BTreeMap<usize, std::time::Duration>,
    headers: &mut Vec<Block>,
    lang: Lang,
) {
    let tools = items
        .iter()
        .filter(|(_, entry)| matches!(entry, Entry::Tool { .. }))
        .count();
    let thought = items
        .iter()
        .any(|(_, entry)| matches!(entry, Entry::Thought(_)));
    let label = lang::transcript::turn_label(lang, tools, thought);
    let Some((group_key, _)) = items.first() else {
        return;
    };
    let first = out.len();
    let mut head = vec![
        Span::styled(own.glyph(), Style::default().fg(GROUP.color())),
        Span::styled(label, Style::default().fg(GROUP.color())),
    ];
    if let Some(elapsed) = durations.get(group_key) {
        // The same spelling the line under the turn and the note the model reads
        // use, from one place: three durations in one page must not disagree.
        let span = spend::elapsed_text(*elapsed);
        if !span.is_empty() {
            head.push(Span::styled(
                format!(" · {span}"),
                Style::default().fg(NOTE.color()),
            ));
        }
    }
    out.push(Line::from(head));
    if expanded {
        let last = items.len().saturating_sub(1);
        for (position, (index, entry)) in items.iter().enumerate() {
            let open = !folded_items.contains(index);
            push_item(
                out,
                Frame::Bar {
                    last_child: position == last,
                },
                width,
                entry,
                lang,
                item_marker(entry, open, live.is_some_and(|state| state.at(*index))),
                open,
                headers,
                Header {
                    key: *index,
                    group: false,
                },
            );
        }
    }
    headers.push(Block {
        first,
        last: out.len().saturating_sub(1),
        header: Header {
            key: *group_key,
            group: true,
        },
    });
}

/// The marker one item wears, from whether it is open and whether it is the one
/// being written right now.
fn item_marker(entry: &Entry, open: bool, live: bool) -> Marker {
    if live {
        return Marker::Live(PULSE_SOLID);
    }
    if open {
        Marker::Open
    } else if has_body(entry) {
        Marker::Closed
    } else {
        Marker::Leaf
    }
}

/// Whether opening this item would show anything.
fn has_body(entry: &Entry) -> bool {
    match entry {
        Entry::Thought(text) => !text.trim().is_empty(),
        Entry::Tool { result, .. } => result
            .as_ref()
            .is_some_and(|done| !done.text.trim().is_empty()),
        _ => false,
    }
}

/// One item of a turn: its header row, then its body under its own branch.
#[allow(clippy::too_many_arguments)]
fn push_item(
    out: &mut Vec<Line<'static>>,
    frame: Frame,
    width: usize,
    entry: &Entry,
    lang: Lang,
    marker: Marker,
    open: bool,
    headers: &mut Vec<Block>,
    header: Header,
) {
    match entry {
        Entry::Thought(text) => {
            push_reasoning(out, frame, width, text, lang, marker, open, headers, header)
        }
        Entry::Tool {
            name,
            detail,
            result,
        } => push_call(
            out,
            frame,
            width,
            name,
            detail,
            result.as_ref(),
            marker,
            open,
            headers,
            header,
        ),
        _ => {}
    }
}

/// A reasoning item: `▸ Thought`, then its whole text in italic light blue when
/// it is opened. Nothing is cut: a reader who opened it asked for all of it.
#[allow(clippy::too_many_arguments)]
fn push_reasoning(
    out: &mut Vec<Line<'static>>,
    frame: Frame,
    width: usize,
    text: &str,
    lang: Lang,
    marker: Marker,
    open: bool,
    headers: &mut Vec<Block>,
    header: Header,
) {
    let first = out.len();
    let mut rows = Vec::new();
    if open {
        let body = width.saturating_sub(frame.width() + 2).max(8);
        rows = wrap(text, body);
        trim_trailing_blanks(&mut rows);
    }
    // The bar closes on the turn's last row: here, when the item brings none
    // of its own, so a folded item still closes the run it belongs to.
    let closes = rows.is_empty();
    out.push(block_row(
        frame.lead(closes),
        marker,
        lang::transcript::THOUGHT.of(lang),
        None,
    ));
    push_rows(out, rows, None, thought_style(), frame);
    headers.push(Block {
        first,
        last: out.len().saturating_sub(1),
        header,
    });
}

/// A tool item: `▸ bash ls /nope`, then its output under it.
#[allow(clippy::too_many_arguments)]
fn push_call(
    out: &mut Vec<Line<'static>>,
    frame: Frame,
    width: usize,
    name: &str,
    detail: &str,
    result: Option<&ToolResult>,
    marker: Marker,
    open: bool,
    headers: &mut Vec<Block>,
    header: Header,
) {
    let first = out.len();
    let used = frame.width() + marker.glyph().chars().count() + name.chars().count() + 1;
    let room = width.saturating_sub(used).max(8);
    // Opening an output means reading all of it: no line cap, no hidden count.
    let mut rows = Vec::new();
    let mut failed = false;
    if open {
        if let Some(result) = result {
            failed = !result.ok;
            rows = wrap(&result.text, width.saturating_sub(frame.width() + 2).max(8));
            trim_trailing_blanks(&mut rows);
        }
    }
    let closes = rows.is_empty();
    out.push(block_row(
        frame.lead(closes),
        marker,
        name,
        Some(clip(detail, room)),
    ));
    let style = if failed {
        Style::default().fg(ERR.color())
    } else {
        Style::default().fg(ASSIST_TEXT.color())
    };
    push_rows(out, rows, failed.then_some('✗'), style, frame);
    headers.push(Block {
        first,
        last: out.len().saturating_sub(1),
        header,
    });
}

/// A block row: the frame, the glyph, the name, then the arguments in a quieter
/// colour. One line, always: an item that has more says so by opening.
fn block_row(
    outer: &'static str,
    marker: Marker,
    name: &str,
    detail: Option<String>,
) -> Line<'static> {
    let mut spans = vec![
        Span::styled(outer, Style::default().fg(GROUP_BAR.color())),
        Span::styled(marker.glyph(), Style::default().fg(GROUP.color())),
        Span::styled(
            name.to_string(),
            Style::default()
                .fg(TOOL_NAME.color())
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(detail) = detail {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            detail,
            Style::default().fg(TOOL_DETAIL.color()),
        ));
    }
    Line::from(spans)
}

/// Drop blank rows from the end of a body, so the closing `└ ` sits on the last
/// row that has something on it instead of on an empty one.
fn trim_trailing_blanks(rows: &mut Vec<String>) {
    while rows.last().is_some_and(|row| row.trim().is_empty()) {
        rows.pop();
    }
}

/// Body rows under an item: `│ ` between them, `└ ` on the last, two cells in
/// from the outer bar so the block reads as one thing.
fn push_rows(
    out: &mut Vec<Line<'static>>,
    rows: Vec<String>,
    mark: Option<char>,
    style: Style,
    frame: Frame,
) {
    let last = rows.len().saturating_sub(1);
    for (index, row) in rows.into_iter().enumerate() {
        let item_last = index == last;
        let mut gutter = String::from(frame.lead(item_last));
        gutter.push_str(if item_last { "└ " } else { "│ " });
        let mut spans = vec![Span::styled(gutter, Style::default().fg(GROUP_BAR.color()))];
        if mark.is_some() && index == 0 {
            spans.push(Span::styled(
                format!("{} ", mark.unwrap_or(' ')),
                Style::default().fg(ERR.color()),
            ));
        }
        spans.push(Span::styled(row, style));
        out.push(Line::from(spans));
    }
}

/// A lone reasoning block, outside any group: wrapped, no glyph. Inside a
/// turn the reasoning renders as a tree child instead.
fn push_thought(out: &mut Vec<Line<'static>>, prefix: &'static str, text: &str, width: usize) {
    let indent = prefix.chars().count();
    let body = width.saturating_sub(indent).max(8);
    for piece in wrap(text, body) {
        let mut spans = vec![Span::raw(" ".repeat(indent))];
        spans.push(Span::styled(piece, thought_style()));
        out.push(Line::from(spans));
    }
}

fn user_style() -> Style {
    Style::default()
        .fg(USER_TEXT.color())
        .add_modifier(Modifier::BOLD)
}

fn thought_style() -> Style {
    Style::default()
        .fg(THOUGHT_TEXT.color())
        .add_modifier(Modifier::ITALIC)
}

fn note_style() -> Style {
    Style::default().fg(NOTE.color())
}

/// Emit one visual line: the block marker on its first line, `indent` spaces
/// on the continuation lines.
fn emit(
    out: &mut Vec<Line<'static>>,
    marker: &'static str,
    marker_style: Style,
    indent: usize,
    spans: Vec<Span<'static>>,
) {
    let mut line = Vec::with_capacity(spans.len() + 1);
    if marker.is_empty() {
        line.push(Span::raw(" ".repeat(indent)));
    } else {
        line.push(Span::styled(marker, marker_style));
    }
    line.extend(spans);
    out.push(Line::from(line));
}

/// A plain-text block: one style, wrapped, hanging indent under the marker.
fn push_wrapped(
    out: &mut Vec<Line<'static>>,
    marker: &'static str,
    marker_style: Style,
    indent: usize,
    text: &str,
    style: Style,
    width: usize,
) {
    let body = width.saturating_sub(indent).max(8);
    for (i, piece) in wrap(text, body).into_iter().enumerate() {
        let spans = if piece.is_empty() {
            Vec::new()
        } else {
            vec![Span::styled(piece, style)]
        };
        emit(
            out,
            if i == 0 { marker } else { "" },
            marker_style,
            indent,
            spans,
        );
    }
}

/// The assistant block: minimal markdown, wrapped.
/// Assistant text, one source line at a time: headings, fenced code, list
/// items and paragraphs. Inline markup is parsed into styled spans *before*
/// anything is wrapped, so a bold run that crosses a line break stays bold and
/// never leaks its `**` — the way loop treats a styled cell.
fn push_markdown(
    out: &mut Vec<Line<'static>>,
    marker: &'static str,
    marker_style: Style,
    indent: usize,
    text: &str,
    width: usize,
) {
    let body = width.saturating_sub(indent).max(8);
    let mut first = true;
    let mark = |first: &mut bool| -> &'static str {
        if *first {
            *first = false;
            marker
        } else {
            ""
        }
    };

    let lines: Vec<&str> = text.split('\n').map(|raw| raw.trim_end()).collect();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        at += 1;
        let trimmed = line.trim_start();

        // A fence opens a block that is drawn as one frame, so its lines are
        // gathered before anything is emitted.
        if trimmed.starts_with("```") {
            // The first token of the info string names the language, and it
            // goes in the top rule rather than inside the block, so the code
            // itself stays exactly as it was written.
            let lang = trimmed
                .trim_start_matches('`')
                .split([',', ' ', '\t'])
                .next()
                .unwrap_or("");
            let mut block: Vec<&str> = Vec::new();
            while at < lines.len() && !lines[at].trim_start().starts_with("```") {
                block.push(lines[at]);
                at += 1;
            }
            // A fence nobody closed still draws what it has.
            if at < lines.len() {
                at += 1;
            }
            push_fence(
                out,
                mark(&mut first),
                marker_style,
                indent,
                body,
                &block,
                lang,
            );
            continue;
        }

        // A GFM table: a row line, then a separator, then its body. Gathered
        // before anything is drawn, so the columns can be measured against
        // each other. This sits after the fence branch, so a table inside a
        // code block stays code.
        if is_table_row(line) && at < lines.len() && is_table_separator(lines[at]) {
            let mut rows = vec![table_cells(line)];
            at += 1; // the separator carries alignment, not text
            while at < lines.len() && is_table_row(lines[at]) {
                rows.push(table_cells(lines[at]));
                at += 1;
            }
            push_table(out, mark(&mut first), marker_style, indent, body, &rows);
            continue;
        }

        if let Some(rest) = heading(line) {
            // A heading is weight and colour, never an underline: under a line
            // it reads as a link, and the palette's cyan already lifts it off
            // the page.
            let style = Style::default()
                .fg(CYAN.color())
                .add_modifier(Modifier::BOLD);
            // One row of air above and below, so a heading is not glued to the
            // paragraph it belongs to. The tightening pass collapses a run of
            // blanks and trims the tail, so this cannot leave a gap behind.
            if out.last().is_some_and(|last| !is_blank(last)) {
                out.push(Line::default());
            }
            // A heading is markdown like any paragraph: `code` and **bold**
            // inside it are parsed, never printed.
            let pieces = inline(&rest, style);
            for row in wrap_pieces(&pieces, body) {
                emit(out, mark(&mut first), marker_style, indent, spans_of(row));
            }
            out.push(Line::default());
            continue;
        }

        if let Some((lead, bullet, rest)) = list_item(line) {
            // The marker and its hanging indent are plain; the item's own text
            // is markdown like any paragraph.
            let hang = format!("{lead}{}", " ".repeat(bullet.chars().count() + 1));
            let room = body.saturating_sub(hang.chars().count()).max(8);
            let pieces = inline(&rest, Style::default().fg(ASSIST_TEXT.color()));
            for (index, row) in wrap_pieces(&pieces, room).into_iter().enumerate() {
                let mut line = vec![Span::styled(
                    if index == 0 {
                        format!("{lead}{bullet} ")
                    } else {
                        hang.clone()
                    },
                    Style::default().fg(ASSIST_TEXT.color()),
                )];
                line.extend(spans_of(row));
                emit(out, mark(&mut first), marker_style, indent, line);
            }
            continue;
        }

        let pieces = inline(line, Style::default().fg(ASSIST_TEXT.color()));
        for row in wrap_pieces(&pieces, body) {
            emit(out, mark(&mut first), marker_style, indent, spans_of(row));
        }
    }
}

/// A fenced block as one thin frame across the available width: `┌───┐`,
/// `│ code │`, `└───┘`.
///
/// Nothing is painted behind the code. The page sits on a wallpaper often
/// enough that a highlight block reads as a hole in it, so the frame carries
/// the block and the text keeps its own colour.
fn push_fence(
    out: &mut Vec<Line<'static>>,
    marker: &'static str,
    marker_style: Style,
    indent: usize,
    width: usize,
    block: &[&str],
    lang: &str,
) {
    let frame = width.max(8);
    let inner = frame.saturating_sub(4).max(1);
    let border = Style::default().fg(GROUP_BAR.color());
    let code = Style::default().fg(CODE_TEXT.color());
    // `─ lang ` after the top-left corner, dropped when it would crowd the
    // rule: the box has to close on the full width either way.
    let label = format!("─ {lang} ");
    let label = if lang.is_empty() || label.chars().count() + 4 > frame {
        String::new()
    } else {
        label
    };
    let top = "─".repeat(frame.saturating_sub(2 + label.chars().count()));
    let bottom = "─".repeat(frame.saturating_sub(2));
    emit(
        out,
        marker,
        marker_style,
        indent,
        vec![Span::styled(format!("┌{label}{top}┐"), border)],
    );
    for raw in block {
        for piece in wrap(raw, inner) {
            let pad = inner.saturating_sub(piece.chars().count());
            emit(
                out,
                "",
                marker_style,
                indent,
                vec![
                    Span::styled("│ ", border),
                    Span::styled(piece, code),
                    Span::styled(format!("{} │", " ".repeat(pad)), border),
                ],
            );
        }
    }
    emit(
        out,
        "",
        marker_style,
        indent,
        vec![Span::styled(format!("└{bottom}┘"), border)],
    );
}

/// A GFM row: a line that opens with `|`, holds at least one cell, and is not
/// the separator under the header.
fn is_table_row(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') && t.matches('|').count() >= 2 && !is_table_separator(t)
}

/// `|---|:--:|` — what makes a row above it the header. Every cell is a run of
/// dashes and optional colons.
fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.starts_with('|') || !t.contains('-') {
        return false;
    }
    let inner = t.trim_matches('|');
    !inner.is_empty()
        && inner.split('|').all(|cell| {
            let c = cell.trim();
            !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' '))
        })
}

/// The cells of one row, with the outer pipes dropped.
fn table_cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    t.split('|').map(|cell| cell.trim().to_string()).collect()
}

/// Narrow the widest columns first, so a long trailing column is not crushed
/// to the floor while a short one keeps width it does not use.
fn balance_columns(natural: &[usize], available: usize, floor: usize) -> Vec<usize> {
    if natural.is_empty() {
        return Vec::new();
    }
    let floor = floor.max(1);
    let natural: Vec<usize> = natural.iter().map(|&width| width.max(1)).collect();
    if natural.iter().sum::<usize>() <= available {
        return natural;
    }
    let available = available.max(floor.saturating_mul(natural.len()));
    let mut widths: Vec<usize> = natural.iter().map(|&width| width.max(floor)).collect();
    let mut sum: usize = widths.iter().sum();
    while sum > available {
        let Some(index) = widths
            .iter()
            .enumerate()
            .filter(|(_, &width)| width > floor)
            .max_by_key(|(_, &width)| width)
            .map(|(index, _)| index)
        else {
            break;
        };
        widths[index] -= 1;
        sum -= 1;
    }
    widths
}

/// A GFM table as a thin frame: `┌─┬─┐`, `│ … │`, `├─┼─┤`, `└─┴─┘`.
///
/// Cells are parsed as inline markdown before the columns are measured, so
/// `**bold**` and a code span are counted at their rendered width and never
/// show their markers. A cell that does not fit wraps inside its own column.
fn push_table(
    out: &mut Vec<Line<'static>>,
    marker: &'static str,
    marker_style: Style,
    indent: usize,
    width: usize,
    rows: &[Vec<String>],
) {
    // Narrow enough to fit three readable columns in an 80 column page.
    const FLOOR: usize = 6;
    let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let border = Style::default().fg(GROUP_BAR.color());
    let body_style = Style::default().fg(ASSIST_TEXT.color());
    let header_style = body_style.add_modifier(Modifier::BOLD);
    let cells: Vec<Vec<Vec<Piece>>> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let base = if index == 0 { header_style } else { body_style };
            (0..columns)
                .map(|column| inline(row.get(column).map(String::as_str).unwrap_or(""), base))
                .collect()
        })
        .collect();
    let natural: Vec<usize> = (0..columns)
        .map(|column| {
            cells
                .iter()
                .map(|row| {
                    row[column]
                        .iter()
                        .map(|piece| piece.text.chars().count())
                        .sum()
                })
                .max()
                .unwrap_or(0)
                .max(1)
        })
        .collect();
    // One border per column plus the closing one, and one space of padding
    // either side of every cell.
    let overhead = columns * 3 + 1;
    let available = width.saturating_sub(overhead).max(columns * FLOOR);
    let widths = balance_columns(&natural, available, FLOOR);
    let rule = |left: char, middle: char, right: char| -> Vec<Span<'static>> {
        let mut spans = vec![Span::styled(left.to_string(), border)];
        for (column, column_width) in widths.iter().enumerate() {
            if column > 0 {
                spans.push(Span::styled(middle.to_string(), border));
            }
            spans.push(Span::styled("─".repeat(column_width + 2), border));
        }
        spans.push(Span::styled(right.to_string(), border));
        spans
    };

    emit(out, marker, marker_style, indent, rule('┌', '┬', '┐'));
    for (index, row) in cells.iter().enumerate() {
        let wrapped: Vec<Vec<Vec<Piece>>> = row
            .iter()
            .enumerate()
            .map(|(column, cell)| wrap_pieces(cell, widths[column]))
            .collect();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(1).max(1);
        for line in 0..height {
            let mut spans: Vec<Span<'static>> = vec![Span::styled("│".to_string(), border)];
            for (column, cell) in wrapped.iter().enumerate() {
                spans.push(Span::styled(" ".to_string(), border));
                let mut used = 0;
                if let Some(pieces) = cell.get(line) {
                    let rendered = spans_of(pieces.clone());
                    used = rendered
                        .iter()
                        .map(|span| span.content.chars().count())
                        .sum();
                    spans.extend(rendered);
                }
                let pad = widths[column].saturating_sub(used);
                spans.push(Span::styled(" ".repeat(pad + 1), border));
                spans.push(Span::styled("│".to_string(), border));
            }
            emit(out, "", marker_style, indent, spans);
        }
        if index == 0 {
            emit(out, "", marker_style, indent, rule('├', '┼', '┤'));
        }
    }
    emit(out, "", marker_style, indent, rule('└', '┴', '┘'));
}

/// `# heading` → its text, without the markers.
fn heading(line: &str) -> Option<String> {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = line[hashes..].strip_prefix(' ')?;
    Some(rest.trim().to_string())
}

/// A list line → its leading indent, the marker to draw, and the item's text.
///
/// `- `, `* ` and `+ ` are bullets; `1. ` is an ordered item and keeps its
/// number. A leading indent is preserved, so a nested list still reads nested.
fn list_item(line: &str) -> Option<(String, String, String)> {
    let lead: String = line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let rest = &line[lead.len()..];
    for bullet in ["- ", "* ", "+ "] {
        if let Some(text) = rest.strip_prefix(bullet) {
            return Some((lead, "•".to_string(), text.to_string()));
        }
    }
    let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        if let Some(text) = rest[digits..].strip_prefix(". ") {
            return Some((lead, rest[..digits + 1].to_string(), text.to_string()));
        }
    }
    None
}

/// A run of text with the style the inline markup gave it.
#[derive(Clone)]
struct Piece {
    text: String,
    style: Style,
}

/// Inline markdown as styled runs: `**bold**` and `` `code` ``.
///
/// The two nest in both directions, and code inside bold keeps the weight —
/// `**run `bash` now**` is bold, with `bash` bold *and* in the code colour.
/// loop's own table renderer drops the stacked style when it meets code
/// (`loop-cli/src/tui/markdown.rs:304-306`); keeping the weight is what a
/// reader expects in a sentence.
fn inline(text: &str, base: Style) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    let mut buffer = String::new();
    let mut bold = false;
    let mut code = false;
    let mut chars = text.chars().peekable();

    let style_of = |bold: bool, code: bool| {
        let mut style = base;
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        // Inline code is a colour, never a box: the page sits on a photograph
        // often enough that a highlight block reads as a hole in it.
        if code {
            style = style.fg(CYAN.color());
        }
        style
    };

    while let Some(ch) = chars.next() {
        if ch == '*' && !code && chars.peek() == Some(&'*') {
            chars.next();
            if !buffer.is_empty() {
                pieces.push(Piece {
                    text: std::mem::take(&mut buffer),
                    style: style_of(bold, code),
                });
            }
            bold = !bold;
            continue;
        }
        if ch == '`' {
            if !buffer.is_empty() {
                pieces.push(Piece {
                    text: std::mem::take(&mut buffer),
                    style: style_of(bold, code),
                });
            }
            code = !code;
            continue;
        }
        buffer.push(ch);
    }
    if !buffer.is_empty() {
        pieces.push(Piece {
            text: buffer,
            style: style_of(bold, code),
        });
    }
    if pieces.is_empty() {
        pieces.push(Piece {
            text: String::new(),
            style: base,
        });
    }
    pieces
}

/// Wrap styled runs to `width` characters.
///
/// Each character carries its own style through the wrap, which is how a bold
/// run that crosses a line break stays bold on both lines — loop does the same
/// for its table cells (`crates/loop-cli/src/tui/markdown.rs:336-350`).
fn wrap_pieces(pieces: &[Piece], width: usize) -> Vec<Vec<Piece>> {
    let width = width.max(1);
    let mut chars: Vec<(char, Style)> = pieces
        .iter()
        .flat_map(|piece| piece.text.chars().map(move |ch| (ch, piece.style)))
        .collect();
    let mut out: Vec<Vec<Piece>> = Vec::new();
    while !chars.is_empty() {
        let mut take = chars.len().min(width);
        if take < chars.len() {
            // Break after the last space that still fits, so words stay whole.
            if let Some(space) = chars[..take].iter().rposition(|(ch, _)| *ch == ' ') {
                if space > 0 {
                    take = space + 1;
                }
            }
        }
        let row: Vec<(char, Style)> = chars.drain(..take).collect();
        out.push(coalesce(row));
    }
    if out.is_empty() {
        out.push(Vec::new());
    }
    out
}

/// Merge neighbouring characters that share a style into one run.
fn coalesce(chars: Vec<(char, Style)>) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    for (ch, style) in chars {
        match pieces.last_mut() {
            Some(last) if last.style == style => last.text.push(ch),
            _ => pieces.push(Piece {
                text: ch.to_string(),
                style,
            }),
        }
    }
    pieces
}

/// A wrapped row as spans, with trailing space dropped.
fn spans_of(mut pieces: Vec<Piece>) -> Vec<Span<'static>> {
    if let Some(last) = pieces.last_mut() {
        let trimmed = last.text.trim_end().len();
        last.text.truncate(trimmed);
    }
    let spans: Vec<Span<'static>> = pieces
        .into_iter()
        .filter(|piece| !piece.text.is_empty())
        .map(|piece| Span::styled(piece.text, piece.style))
        .collect();
    if spans.is_empty() {
        vec![Span::raw(String::new())]
    } else {
        spans
    }
}

fn push_tool(out: &mut Vec<Line<'static>>, name: &str, detail: &str, width: usize) {
    let body = width.saturating_sub(6).max(8);
    let spans = vec![
        Span::styled(
            name.to_string(),
            Style::default()
                .fg(TOOL_NAME.color())
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(clip(detail, body), Style::default().fg(TOOL_DETAIL.color())),
    ];
    emit(
        out,
        "  ⚙  ",
        Style::default().fg(TOOL_NAME.color()),
        5,
        spans,
    );
}

fn push_tool_result(out: &mut Vec<Line<'static>>, result: &ToolResult, width: usize) {
    let (mark, color, style) = if result.ok {
        ("  ✓ ", OK, Style::default().fg(ASSIST_TEXT.color()))
    } else {
        ("  ✗ ", ERR, Style::default().fg(ERR.color()))
    };
    let body = width.saturating_sub(6).max(8);
    let mut rows = wrap(&result.text, body);
    trim_trailing_blanks(&mut rows);
    if rows.is_empty() {
        emit(out, mark, Style::default().fg(color.color()), 4, Vec::new());
        return;
    }
    for (i, piece) in rows.into_iter().enumerate() {
        emit(
            out,
            if i == 0 { mark } else { "" },
            Style::default().fg(color.color()),
            4,
            vec![Span::styled(piece, style)],
        );
    }
}

/// The argument a reader cares about, as one line: the command for a shell
/// call, the pattern for a search, the job for a job tool, the path otherwise.
///
/// The tools were renamed — `bash` to `shell`, `grep` to `search_text`, `glob`
/// to `find_files`, and the reads to `read_file` and friends — and a session
/// stored before the rename still holds the old names, so both are understood
/// here. One spelling showing the command and the other the raw JSON would be
/// the same call drawn two ways, and the page would look broken for half the
/// history.
pub fn compact_args(name: &str, raw: &str) -> String {
    let key = match name {
        "shell" | "bash" => "command",
        "search_text" | "find_files" | "grep" | "glob" => "pattern",
        // A job tool names a job: the id is the only thing that tells two of
        // them apart, and the command it runs is not in the call.
        "job_output" | "job_stop" => "id",
        // The one tool whose subject is a program rather than a file.
        "find_program" => "name",
        // Two paths, and the first one is the side the reader is asking about:
        // what is being compared, copied or moved.
        "compare_files" => "left",
        "copy_path" | "move_path" => "from",
        // A list of paths, of which the first is the one to show.
        "write_many_files" => "paths",
        // `read_file`, `write_file`, `edit_file`, `list_dir`, `read_lines`,
        // `read_start`, `read_end`, `read_numbered`, `count_file`,
        // `list_symbols`, `file_info`, `query_json`, `process_fields`,
        // `convert_encoding`, `sort_lines`, `unique_lines`, `select_columns`,
        // `translate_chars`, `hash_file`, `dir_size`, `make_dir`,
        // `delete_path`, `stamp_path`, `path_file_name`, `path_dir_name`,
        // `resolve_path`, and their old names: all of them name a path first.
        _ => "path",
    };
    let text = json_string_field(raw, key)
        .or_else(|| json_first_array_string(raw, key))
        .unwrap_or_else(|| {
            raw.trim()
                .trim_start_matches('{')
                .trim_end_matches('}')
                .to_string()
        });
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first string of an array field, for the handful of tools that take a
/// list of paths: one path on the line beats the whole array in braces.
fn json_first_array_string(raw: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let after = &raw[raw.find(&needle)? + needle.len()..];
    let rest = after[after.find(':')? + 1..].trim_start();
    let inner = rest.strip_prefix('[')?;
    let mut chars = inner.trim_start().strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next() {
                Some('n') | Some('t') => out.push(' '),
                Some(other) => out.push(other),
                None => break,
            },
            c => out.push(c),
        }
    }
    Some(out)
}

/// Pull a string field out of the arguments object without a JSON parser.
fn json_string_field(raw: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let after = &raw[raw.find(&needle)? + needle.len()..];
    let rest = after[after.find(':')? + 1..].trim_start();
    let mut chars = rest.strip_prefix('"')?.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next() {
                Some('n') | Some('t') => out.push(' '),
                Some(other) => out.push(other),
                None => break,
            },
            c => out.push(c),
        }
    }
    Some(out)
}

/// Fit `text` into `width` characters, cutting at a word boundary when one is
/// near the end and always marking the cut with `…`.
pub fn clip(text: &str, width: usize) -> String {
    let width = width.max(2);
    if text.chars().count() <= width {
        return text.to_string();
    }
    let head: String = text.chars().take(width - 1).collect();
    let cut = match head.rfind(' ') {
        Some(at) if at * 2 >= head.len() => at,
        _ => head.len(),
    };
    format!("{}…", head[..cut].trim_end())
}

/// Wrap `text` to `width` characters: break on spaces, and only split a word
/// when it is wider than the line on its own.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let text = normalize(text);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        if raw.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = String::new();
        for word in raw.split(' ') {
            let word_len = word.chars().count();
            let line_len = line.chars().count();
            if line.is_empty() {
                push_word(&mut out, &mut line, word, word_len, width);
            } else if line_len + 1 + word_len <= width {
                line.push(' ');
                line.push_str(word);
            } else {
                out.push(std::mem::take(&mut line));
                push_word(&mut out, &mut line, word, word_len, width);
            }
        }
        out.push(line);
    }
    out
}

/// Expand tabs and drop carriage returns: the terminal's own tab stops would
/// otherwise push text past the width the wrapper measured.
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\t' => out.push_str("    "),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

fn push_word(out: &mut Vec<String>, line: &mut String, word: &str, word_len: usize, width: usize) {
    if word_len <= width {
        line.push_str(word);
        return;
    }
    for ch in word.chars() {
        if line.chars().count() == width {
            out.push(std::mem::take(line));
        }
        line.push(ch);
    }
}
