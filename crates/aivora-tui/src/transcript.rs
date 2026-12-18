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
    /// `(line index of the header, key of the block)`.
    pub headers: Vec<(usize, usize)>,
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
) -> Rendered {
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut headers: Vec<(usize, usize)> = Vec::new();
    let mut at = 0usize;
    while at < entries.len() {
        let entry = &entries[at];
        if matches!(entry, Entry::Thought(_) | Entry::Tool { .. }) {
            // One turn, one thinking block and one list of what ran. The model
            // narrating between rounds must not read as several runs, and
            // reasoning is its own block rather than a child of the calls.
            let thought_start = at;
            let mut thoughts: Vec<&Entry> = Vec::new();
            let mut tool_start: Option<usize> = None;
            let mut tools: Vec<&Entry> = Vec::new();
            let mut narration: Vec<usize> = Vec::new();
            while at < entries.len() && !matches!(entries[at], Entry::User(_)) {
                match &entries[at] {
                    Entry::Thought(_) => thoughts.push(&entries[at]),
                    Entry::Tool { .. } => {
                        if tool_start.is_none() {
                            tool_start = Some(at);
                        }
                        tools.push(&entries[at]);
                    }
                    Entry::Assistant(_) => narration.push(at),
                    _ => {}
                }
                at += 1;
            }
            if !thoughts.is_empty() {
                if !out.is_empty() {
                    out.push(Line::default());
                }
                headers.push((out.len(), thought_start));
                push_thought_block(&mut out, &thoughts, width, !folded.contains(&thought_start));
            }
            if !tools.is_empty() {
                let key = tool_start.unwrap_or(thought_start);
                if !out.is_empty() {
                    out.push(Line::default());
                }
                headers.push((out.len(), key));
                push_group(&mut out, &tools, width, !folded.contains(&key));
            }
            // What the model said in between follows, so the page reads as
            // "what it thought", "what it did", "what it said".
            for index in narration {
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
    // only makes the page ragged.
    let mut tightened: Vec<Line<'static>> = Vec::with_capacity(out.len());
    for line in out {
        if is_blank(&line) && tightened.last().is_some_and(is_blank) {
            continue;
        }
        tightened.push(line);
    }
    while tightened.last().is_some_and(is_blank) {
        tightened.pop();
    }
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

/// One summary line for a run of reasoning and tool calls, then the children
/// indented under a vertical bar when the group is open.
fn push_group(out: &mut Vec<Line<'static>>, children: &[&Entry], width: usize, open: bool) {
    let tools = children
        .iter()
        .filter(|e| matches!(e, Entry::Tool { .. }))
        .count();
    let label = match tools {
        1 => "Đã chạy 1 lệnh".to_string(),
        n => format!("Đã chạy {n} lệnh"),
    };
    let marker = if open { "▾ " } else { "▸ " };
    out.push(Line::from(vec![
        Span::styled(marker, Style::default().fg(GROUP.color())),
        Span::styled(label, Style::default().fg(GROUP.color())),
    ]));
    if !open {
        return;
    }
    for child in children {
        match child {
            Entry::Thought(text) => push_thought(out, BAR, text, width),
            Entry::Tool {
                name,
                detail,
                result,
            } => push_tool_in_group(out, name, detail, result.as_ref(), width),
            _ => {}
        }
    }
}

/// How many lines of reasoning a thinking block shows before folding the rest.
const THOUGHT_LINES: usize = 6;

/// The bar drawn down the left of a group's children.
const BAR: &str = "  │ ";

fn bar_line(out: &mut Vec<Line<'static>>, span: Span<'static>) {
    bar_spans(out, vec![span]);
}

fn bar_spans(out: &mut Vec<Line<'static>>, spans: Vec<Span<'static>>) {
    let mut line = vec![Span::styled(BAR, Style::default().fg(GROUP_BAR.color()))];
    line.extend(spans);
    out.push(Line::from(line));
}

/// The turn's reasoning: a `▾ Suy nghĩ` header, then the text in italic light
/// blue inside a bar. It stands on its own rather than as a child of the tool
/// group, so what the model thought and what it ran stay apart.
fn push_thought_block(out: &mut Vec<Line<'static>>, thoughts: &[&Entry], width: usize, open: bool) {
    let marker = if open { "▾ " } else { "▸ " };
    out.push(Line::from(vec![
        Span::styled(marker, Style::default().fg(GROUP.color())),
        Span::styled("Suy nghĩ", Style::default().fg(GROUP.color())),
    ]));
    if !open {
        return;
    }
    // The reasoning hangs off its header with the same branch glyphs the tool
    // calls use, so a block reads as one tree.
    let body = width.saturating_sub(4).max(8);
    let mut rows: Vec<String> = Vec::new();
    for thought in thoughts {
        let Entry::Thought(text) = thought else {
            continue;
        };
        let mut lines = wrap(text, body);
        // A long chain of thought would push the answer off screen; keep the
        // tail, which is where the decision is.
        let hidden = lines.len().saturating_sub(THOUGHT_LINES);
        if hidden > 0 {
            lines.drain(..hidden);
            lines.push(format!("… (+{hidden} dòng)"));
        }
        rows.extend(lines);
    }
    let last = rows.len().saturating_sub(1);
    for (index, row) in rows.into_iter().enumerate() {
        let branch = if index == last { "   └ " } else { "   ├ " };
        out.push(Line::from(vec![
            Span::styled(branch, Style::default().fg(GROUP.color())),
            Span::styled(row, thought_style()),
        ]));
    }
}

/// Reasoning: a `▾ Suy nghĩ` line, then the text in italic light blue inside
/// the bar. `prefix` is the bar for a child, spaces when it stands alone.
fn push_thought(out: &mut Vec<Line<'static>>, prefix: &'static str, text: &str, width: usize) {
    let indent = prefix.chars().count() + 2;
    let header = vec![
        Span::styled("▾ ", Style::default().fg(GROUP.color())),
        Span::styled("Suy nghĩ", Style::default().fg(GROUP.color())),
    ];
    if prefix.trim().is_empty() {
        out.push(Line::from(header));
    } else {
        bar_spans(out, header);
    }
    // A long chain of thought would push the answer off screen; keep the tail,
    // which is where the decision is.
    let body = width.saturating_sub(indent).max(8);
    let mut lines = wrap(text, body);
    let room = 3;
    let hidden = lines.len().saturating_sub(room);
    if hidden > 0 {
        lines.drain(..hidden);
    }
    if hidden > 0 {
        let more = format!("… (+{hidden} dòng)");
        if prefix.trim().is_empty() {
            out.push(Line::from(Span::styled(more, thought_style())));
        } else {
            bar_line(out, Span::styled(more, thought_style()));
        }
    }
    for piece in lines {
        let span = Span::styled(piece, thought_style());
        if prefix.trim().is_empty() {
            out.push(Line::from(vec![Span::raw(" ".repeat(indent)), span]));
        } else {
            bar_spans(out, vec![Span::raw(" ".repeat(2)), span]);
        }
    }
}

/// A tool call inside a group: one line, verb then detail, clipped so the
/// transcript stays scannable.
/// One call as a branch of the group: the call itself, then what it printed,
/// joined with the ├ / └ glyphs so the output belongs to the line above it.
fn push_tool_in_group(
    out: &mut Vec<Line<'static>>,
    name: &str,
    detail: &str,
    result: Option<&ToolResult>,
    width: usize,
) {
    let head = format!("  ▾ {name} ");
    let body = width.saturating_sub(head.chars().count()).max(8);
    out.push(Line::from(vec![
        Span::styled("  ▾ ", Style::default().fg(GROUP.color())),
        Span::styled(
            format!("{name} "),
            Style::default()
                .fg(TOOL_NAME.color())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(clip(detail, body), Style::default().fg(TOOL_DETAIL.color())),
    ]));

    let Some(result) = result else { return };
    let body = width.saturating_sub(4).max(8);
    let (shown, hidden) = summarize(&result.text, body);
    if shown.is_empty() {
        return;
    }
    let mut rows = shown;
    if hidden > 0 {
        rows.push(format!("… (+{hidden} dòng)"));
    }
    let last = rows.len() - 1;
    for (index, row) in rows.into_iter().enumerate() {
        let branch = if index == last { "   └ " } else { "   ├ " };
        let style = if result.ok {
            Style::default().fg(ASSIST_TEXT.color())
        } else {
            Style::default().fg(ERR.color())
        };
        let prefix = if !result.ok && index == 0 {
            format!("{branch}✗ ")
        } else {
            branch.to_string()
        };
        out.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(GROUP.color())),
            Span::styled(row, style),
        ]));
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
