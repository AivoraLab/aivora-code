use super::*;

/// Put the activity summary at the right end of the status row.
///
/// The row already says on the left what is running; this is the other half of
/// the same sentence. It is dropped whole when it does not fit beside that text,
/// because a number cut in half reads as a different number — and the row is
/// the one place a wrong count would be believed.
pub(crate) fn with_summary(
    mut lines: Vec<Line<'static>>,
    summary: &str,
    width: u16,
) -> Vec<Line<'static>> {
    let width = width as usize;
    if summary.is_empty() || width == 0 {
        return lines;
    }
    let need = summary.chars().count();
    let used = lines.first().map_or(0, Line::width);
    if used + need + 1 > width {
        return lines;
    }
    let mut first = if lines.is_empty() {
        Line::from(Vec::new())
    } else {
        lines.remove(0)
    };
    first.spans.push(Span::styled(
        " ".repeat(width - used - need),
        Style::default(),
    ));
    first.spans.push(Span::styled(
        summary.to_string(),
        Style::default().fg(NOTE.color()),
    ));
    lines.insert(0, first);
    lines
}

/// A rendered line as plain text: what the copy path adds up.
pub(crate) fn line_text(line: &Line<'static>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// The column and width of the span carrying `needle` on a drawn line, counted
/// in cells from the line's first cell.
///
/// A target is read back from what was painted rather than measured from the
/// state that built it: a status word that grew, a clock that reached three
/// digits or a summary appended at the right end all move the cells a press has
/// to land on, and the line already knows where everything ended up.
pub(crate) fn span_cell(line: &Line<'static>, needle: &str) -> Option<(u16, u16)> {
    let mut column = 0u16;
    for span in &line.spans {
        let width = UnicodeWidthStr::width(span.content.as_ref()) as u16;
        if span.content.as_ref() == needle {
            return Some((column, width));
        }
        column = column.saturating_add(width);
    }
    None
}

pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!(
            "{}…",
            s.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}
