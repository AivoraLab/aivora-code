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

use crate::{
    ASSIST_TEXT, CODE_BAR, CODE_BG, CODE_TEXT, ERR, GROUP, GROUP_BAR, NOTE, OK, PROMPT, RULE,
    THOUGHT_TEXT, TOOL_DETAIL, TOOL_NAME, USER_TEXT,
};

/// One entry in the transcript: a user prompt, a reply, reasoning, a tool
/// call, or a harness line.
pub enum Entry {
    /// A prompt the user sent, shown under `❯`.
    User(String),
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
}

/// What a tool call produced.
pub struct ToolResult {
    pub ok: bool,
    pub text: String,
}

impl Entry {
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
    pub fn lines(&self, width: usize) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        match self {
            Entry::User(text) => {
                let mark = Style::default().fg(PROMPT.color());
                push_wrapped(&mut out, "> ", mark, 2, text, user_style(), width);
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
        }
        out
    }

    /// Whether a blank line should precede this block, so turns are legible.
    pub fn wants_gap_before(&self) -> bool {
        matches!(self, Entry::User(_) | Entry::Assistant(_))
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
) -> Rendered {
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut headers: Vec<Block> = Vec::new();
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
            while at < entries.len() && !matches!(entries[at], Entry::User(_)) {
                match &entries[at] {
                    Entry::Thought(_) | Entry::Tool { .. } => items.push((at, &entries[at])),
                    // The answer, and any note that landed during the turn —
                    // such as why it stopped — belongs below the tree, not
                    // inside it, and must not vanish.
                    Entry::Assistant(_) | Entry::Note(_) => after.push(at),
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
                // never says "Suy nghĩ" twice. It is one item, so it folds on
                // the item set — the same key a click writes — and never on a
                // second set the reader cannot see.
                let _ = folded;
                let open = !folded_items.contains(&index);
                push_item(
                    &mut out,
                    0,
                    width,
                    entry,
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
                    &mut headers,
                );
            }
            // What the model said in between follows, so the page reads as
            // "what it did" then "what it said".
            for index in after {
                out.push(Line::default());
                out.extend(entries[index].lines(width));
            }
            continue;
        }
        if entry.wants_gap_before() && !out.is_empty() {
            out.push(Line::default());
        }
        out.extend(entry.lines(width));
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
            let first = moved.get(block.first).copied().flatten()?;
            if first >= shown {
                return None;
            }
            // A block whose tail was trimmed ends at the last row still shown.
            let last = moved
                .iter()
                .take(block.last + 1)
                .rev()
                .find_map(|row| *row)
                .unwrap_or(first)
                .min(shown.saturating_sub(1))
                .max(first);
            Some(Block {
                first,
                last,
                header: block.header,
            })
        })
        .collect();
    Rendered {
        lines: tightened,
        headers,
    }
}

/// A line carrying nothing but padding. Markdown emits an empty span rather
/// than an empty line, so the spans are what has to be checked.
fn is_blank(line: &Line<'static>) -> bool {
    line.spans.iter().all(|span| span.content.trim().is_empty())
}

/// How many lines of reasoning a block shows before folding the rest.
const THOUGHT_LINES: usize = 6;

/// The column an item hangs at inside its turn: two spaces, so the group's own
/// line is the only one at the margin.
const ITEM_INDENT: usize = 2;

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

/// One line for the turn — what it did, in one place — then one line per item.
///
/// ```text
/// ▾ Đã chạy 2 lệnh, đã suy nghĩ
///   ▸ Suy nghĩ
///   ▸ edit /tmp/aivora-face-test/hello.txt
///   ▪ bash ls /nope
/// ```
///
/// A group and every item in it open and close on their own. The turn that is
/// running wears the pulse instead of a handle, so "working" and "done" never
/// share a glyph.
#[allow(clippy::too_many_arguments)]
fn push_group(
    out: &mut Vec<Line<'static>>,
    items: &[(usize, &Entry)],
    width: usize,
    own: Marker,
    expanded: bool,
    folded_items: &std::collections::BTreeSet<usize>,
    live: Option<Live>,
    headers: &mut Vec<Block>,
) {
    let tools = items
        .iter()
        .filter(|(_, entry)| matches!(entry, Entry::Tool { .. }))
        .count();
    let thought = items
        .iter()
        .any(|(_, entry)| matches!(entry, Entry::Thought(_)));
    let label = match (tools, thought) {
        (0, _) => "Đã suy nghĩ".to_string(),
        (1, false) => "Đã chạy 1 lệnh".to_string(),
        (n, false) => format!("Đã chạy {n} lệnh"),
        (1, true) => "Đã chạy 1 lệnh, đã suy nghĩ".to_string(),
        (n, true) => format!("Đã chạy {n} lệnh, đã suy nghĩ"),
    };
    let Some((group_key, _)) = items.first() else {
        return;
    };
    let first = out.len();
    out.push(Line::from(vec![
        Span::styled(own.glyph(), Style::default().fg(GROUP.color())),
        Span::styled(label, Style::default().fg(GROUP.color())),
    ]));
    if expanded {
        for (index, entry) in items {
            let open = !folded_items.contains(index);
            push_item(
                out,
                ITEM_INDENT,
                width,
                entry,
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
    indent: usize,
    width: usize,
    entry: &Entry,
    marker: Marker,
    open: bool,
    headers: &mut Vec<Block>,
    header: Header,
) {
    match entry {
        Entry::Thought(text) => {
            push_reasoning(out, indent, width, text, marker, open, headers, header)
        }
        Entry::Tool {
            name,
            detail,
            result,
        } => push_call(
            out,
            indent,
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

/// A reasoning item: `▸ Suy nghĩ`, then its text in italic light blue under it.
#[allow(clippy::too_many_arguments)]
fn push_reasoning(
    out: &mut Vec<Line<'static>>,
    indent: usize,
    width: usize,
    text: &str,
    marker: Marker,
    open: bool,
    headers: &mut Vec<Block>,
    header: Header,
) {
    let first = out.len();
    out.push(block_row(indent, marker, "Suy nghĩ", None));
    if open {
        // A long chain of thought would push the answer off screen; keep the
        // tail, which is where the decision is.
        let body = width.saturating_sub(indent + 2).max(8);
        let mut rows = wrap(text, body);
        let hidden = rows.len().saturating_sub(THOUGHT_LINES);
        if hidden > 0 {
            rows.drain(..hidden);
            rows.push(format!("… (+{hidden} dòng)"));
        }
        push_rows(out, rows, None, thought_style(), indent);
    }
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
    indent: usize,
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
    let used = indent + marker.glyph().chars().count() + name.chars().count() + 1;
    let room = width.saturating_sub(used).max(8);
    out.push(block_row(indent, marker, name, Some(clip(detail, room))));
    if open {
        if let Some(result) = result {
            let (shown, hidden) = summarize(&result.text, width.saturating_sub(indent + 2).max(8));
            if !shown.is_empty() {
                let mut rows = shown;
                if hidden > 0 {
                    rows.push(format!("… (+{hidden} dòng)"));
                }
                let style = if result.ok {
                    Style::default().fg(ASSIST_TEXT.color())
                } else {
                    Style::default().fg(ERR.color())
                };
                push_rows(out, rows, (!result.ok).then_some('✗'), style, indent);
            }
        }
    }
    headers.push(Block {
        first,
        last: out.len().saturating_sub(1),
        header,
    });
}

/// A block row: the indent, the glyph, the name, then the arguments in a
/// quieter colour. One line, always: an item that has more says so by opening.
fn block_row(indent: usize, marker: Marker, name: &str, detail: Option<String>) -> Line<'static> {
    let mut spans = vec![
        Span::raw(" ".repeat(indent)),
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

/// Body rows under an item: `│ ` between them, `└ ` on the last, both at the
/// item's own column so the block reads as one thing.
fn push_rows(
    out: &mut Vec<Line<'static>>,
    rows: Vec<String>,
    mark: Option<char>,
    style: Style,
    indent: usize,
) {
    let last = rows.len().saturating_sub(1);
    for (index, row) in rows.into_iter().enumerate() {
        let mut gutter = " ".repeat(indent);
        gutter.push_str(if index == last { "└ " } else { "│ " });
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
fn push_markdown(
    out: &mut Vec<Line<'static>>,
    marker: &'static str,
    marker_style: Style,
    indent: usize,
    text: &str,
    width: usize,
) {
    let body = width.saturating_sub(indent).max(8);
    let mut in_fence = false;
    let mut first = true;
    let mark = |first: &mut bool| -> &'static str {
        if *first {
            *first = false;
            marker
        } else {
            ""
        }
    };

    for raw in text.split('\n') {
        let line = raw.trim_end();
        let trimmed = line.trim_start();

        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }

        if in_fence {
            for piece in wrap(line, body.saturating_sub(2)) {
                emit(
                    out,
                    mark(&mut first),
                    marker_style,
                    indent,
                    vec![
                        Span::styled("│ ", Style::default().fg(CODE_BAR.color())),
                        Span::styled(
                            piece,
                            Style::default().fg(CODE_TEXT.color()).bg(CODE_BG.color()),
                        ),
                    ],
                );
            }
            continue;
        }

        if let Some(rest) = heading(line) {
            let style = Style::default()
                .fg(ASSIST_TEXT.color())
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
            for piece in wrap(&rest, body) {
                emit(
                    out,
                    mark(&mut first),
                    marker_style,
                    indent,
                    vec![Span::styled(piece, style)],
                );
            }
            continue;
        }

        if let Some((bullet, rest)) = list_item(line) {
            let item = format!("{bullet} {rest}");
            for piece in wrap(&item, body) {
                emit(
                    out,
                    mark(&mut first),
                    marker_style,
                    indent,
                    vec![Span::styled(
                        piece,
                        Style::default().fg(ASSIST_TEXT.color()),
                    )],
                );
            }
            continue;
        }

        for piece in wrap(line, body) {
            emit(out, mark(&mut first), marker_style, indent, inline(&piece));
        }
    }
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

/// `- item` / `1. item` → a bullet to draw and the text after it.
fn list_item(line: &str) -> Option<(String, String)> {
    if let Some(rest) = line.strip_prefix("- ") {
        return Some(("•".to_string(), rest.to_string()));
    }
    let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &line[digits..];
        if let Some(rest) = rest.strip_prefix(". ") {
            return Some((line[..digits + 1].to_string(), rest.to_string()));
        }
    }
    None
}

/// Inline markdown: `**bold**` and `` `code` ``. Everything else is text.
fn inline(text: &str) -> Vec<Span<'static>> {
    let plain = Style::default().fg(ASSIST_TEXT.color());
    let mut spans = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                spans.push(Span::styled(
                    after[..end].to_string(),
                    plain.add_modifier(Modifier::BOLD),
                ));
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                spans.push(Span::styled(
                    after[..end].to_string(),
                    Style::default().fg(CODE_TEXT.color()).bg(CODE_BG.color()),
                ));
                rest = &after[end + 1..];
                continue;
            }
        }
        // Plain run up to the next marker.
        let next = rest
            .char_indices()
            .skip(1)
            .find(|(_, c)| *c == '*' || *c == '`')
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        let cut = if next == 0 {
            rest.chars().next().map(|c| c.len_utf8()).unwrap_or(1)
        } else {
            next
        };
        spans.push(Span::styled(rest[..cut].to_string(), plain));
        rest = &rest[cut..];
    }
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), plain));
    }
    spans
}

/// A tool call standing on its own, outside a group.
#[allow(dead_code)]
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
    let (shown, hidden) = summarize(&result.text, body);
    if shown.is_empty() {
        emit(out, mark, Style::default().fg(color.color()), 4, Vec::new());
        return;
    }
    for (i, piece) in shown.into_iter().enumerate() {
        emit(
            out,
            if i == 0 { mark } else { "" },
            Style::default().fg(color.color()),
            4,
            vec![Span::styled(piece, style)],
        );
    }
    if hidden > 0 {
        emit(
            out,
            "",
            Style::default(),
            4,
            vec![Span::styled(
                format!("… (+{hidden} dòng)"),
                Style::default().fg(NOTE.color()),
            )],
        );
    }
}

/// A one-line summary of tool arguments: the interesting field, not raw JSON.
pub fn compact_args(name: &str, raw: &str) -> String {
    let key = match name {
        "bash" => "command",
        "glob" | "grep" => "pattern",
        _ => "path",
    };
    let text = json_string_field(raw, key).unwrap_or_else(|| {
        raw.trim()
            .trim_start_matches('{')
            .trim_end_matches('}')
            .to_string()
    });
    text.split_whitespace().collect::<Vec<_>>().join(" ")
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

/// The first lines of tool output, and how many lines were left out.
pub fn summarize(text: &str, width: usize) -> (Vec<String>, usize) {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let shown: Vec<String> = lines
        .iter()
        .take(2)
        .map(|line| clip(line.trim_end(), width))
        .collect();
    let hidden = lines.len().saturating_sub(shown.len());
    (shown, hidden)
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
