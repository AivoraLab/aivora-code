//! Transcript model and its rendering.
//!
//! Blocks hold text, not pre-wrapped lines: the terminal width is only known
//! at draw time, and the scroll arithmetic has to agree with the wrapping, so
//! both happen here in one pass. Nothing in this module knows about events,
//! channels or the agent — it turns blocks into lines.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::{
    ASSIST_MARK, ASSIST_TEXT, CODE_BAR, CODE_BG, CODE_TEXT, DIM, ERR, NOTE, OK, TOOL_DETAIL,
    TOOL_NAME, USER_MARK, USER_TEXT,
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
                let mark = Style::default().fg(USER_MARK.color());
                push_wrapped(&mut out, "  ❯ ", mark, 4, text, user_style(), width);
            }
            Entry::Assistant(text) => {
                let mark = Style::default().fg(ASSIST_MARK.color());
                push_markdown(&mut out, "  ● ", mark, 4, text, width)
            }
            Entry::Thought(text) => {
                let mark = Style::default().fg(DIM.color());
                push_wrapped(&mut out, "  ┊ ", mark, 4, text, thought_style(), width);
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

fn user_style() -> Style {
    Style::default()
        .fg(USER_TEXT.color())
        .add_modifier(Modifier::BOLD)
}

fn thought_style() -> Style {
    Style::default()
        .fg(DIM.color())
        .add_modifier(Modifier::DIM | Modifier::ITALIC)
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
