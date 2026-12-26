use super::*;

/// The composer: a clean border around the input.
///
/// The working directory and the branch used to sit on that border as a title;
/// they now live in the footer, so nothing crowds the box the reader types
/// into and the border is just a border.
///
/// Returns the cells the model's name occupies on the top border, when it was
/// drawn: that name is the way into the "Select Model" panel, and a link has to
/// name the columns it owns or a click on the mode beside it would open it too.
pub(crate) fn draw_composer(frame: &mut Frame, app: &App, area: Rect, t: f32) -> TitleLinks {
    // The caret blinks on the frame clock, like the rest of the animation.
    let caret = if (t * 1.6) as i32 % 2 == 0 {
        "▌"
    } else {
        " "
    };
    let mut lines = composer_lines(
        composer_body(&app.input),
        area.width,
        app.input.starts_with('/'),
    );
    let style = Style::default().fg(USER_TEXT.color());
    if let Some(last) = lines.last_mut() {
        last.spans.push(Span::styled(caret, style));
    }
    // A prompt longer than the cap keeps its caret line on screen instead of
    // scrolling the box back to the line the reader has moved on from.
    let visible = area.height.saturating_sub(layout::COMPOSER_BORDER) as usize;
    let scroll = lines.len().saturating_sub(visible) as u16;
    // Two thin rules, no sides: the box used to close the composer in on both
    // flanks, which read as a second panel beside a page that has none. The
    // rules are what the eye needs — where typing starts and where it stops.
    // A muted grey rather than the sea's cyan: two full-width rules in a lit
    // colour were the loudest thing on a page of quiet text, and the box only has
    // to say where typing starts and stops.
    let mut block = Block::default()
        .borders(Borders::TOP | Borders::BOTTOM)
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(NOTE.color()));
    // Which model answers, how much it thinks and how the gate is set, on the
    // box's own edge, so the footer below it can be spent on where you are and
    // how full the window is. All three answer a press, and each answers it
    // differently, so each needs the cells it really owns — the title says where
    // they are, and this turns that into screen rectangles.
    let mut links = TitleLinks::default();
    if let Some((mut title, parts)) = composer_title::title_parts(
        &app.header.model,
        &app.header.thinking,
        &app.header.mode,
        area.width,
    ) {
        // The title is right-aligned on the border's last cell, so the line
        // starts where the border stops being empty.
        let start = area.right().saturating_sub(title.width() as u16);
        for (part, column, width) in parts {
            let (hovered, rect) = match part {
                composer_title::Part::Model => {
                    (app.hovered == Some(Hover::ModelTitle), &mut links.model)
                }
                composer_title::Part::Thinking => (
                    app.hovered == Some(Hover::ThinkingTitle),
                    &mut links.thinking,
                ),
                composer_title::Part::Mode => {
                    (app.hovered == Some(Hover::ModeTitle), &mut links.mode)
                }
            };
            // The tint every other link takes under the pointer: the part's own
            // cells brighten, and the rest of the border keeps its tone.
            if hovered {
                tint_at(&mut title, column, mouse::hover_accent());
            }
            *rect = Some(Rect {
                x: start.saturating_add(column).min(area.right()),
                y: area.y,
                width: width.min(area.width),
                height: 1,
            });
        }
        block = block.title(title).title_alignment(Alignment::Right);
    }
    frame.render_widget(Paragraph::new(lines).scroll((scroll, 0)).block(block), area);
    links
}

/// What Enter on the composer asked for.
///
/// The distinction is the whole point of the queue: a line either goes to the
/// binary now, waits in the queue behind one that is still running, or was never
/// a line at all because the surface answered it itself.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Submission {
    /// Nothing to send: an empty box and an empty queue, or an empty box.
    Nothing,
    /// A line for the binary: a new turn, or a steer into the running one.
    Line(String),
    /// A view or a posture, already answered here — nothing leaves the surface.
    Handled,
}

/// The three places on the composer's top border that answer a press, when the
/// frame drew them: the model's name, its thinking level, and the gate's
/// posture. Empty fields are `None`, because a target nobody drew would be a
/// click that opens a panel from a cell that says something else.
#[derive(Default)]
pub(crate) struct TitleLinks {
    pub(crate) model: Option<Rect>,
    pub(crate) thinking: Option<Rect>,
    pub(crate) mode: Option<Rect>,
}

/// The column and width of the running line's stop button.
///
/// The button is drawn as two spans — the key that names it and the words that
/// say what it does — so its cells are the key's plus the words' beside it, found
/// through the strings the line itself used. Reading it back from the drawing is
/// what keeps the target on the cells a pointer can see, whatever the status word
/// or the clock did to the columns before them.
pub(crate) fn stop_cell(line: &Line<'static>, lang: Lang) -> Option<(u16, u16)> {
    let (column, key) = span_cell(line, bottom_bar::STOP_KEY)?;
    let words = span_cell(line, lang::loading::STOP_WORDS.of(lang)).map_or(0, |(_, width)| width);
    Some((column, key + words))
}

/// Repaint the span of `line` that starts at `column`, which is where a part of
/// the title was reported to begin.
///
/// The parts are found by column rather than by span index: the ladder above
/// drops and cuts spans depending on the width, so an index that held the name
/// on a wide box holds the separator on a narrow one. A column that starts no
/// span tints nothing, which is the honest answer for a part that was not drawn.
fn tint_at(line: &mut Line<'static>, column: u16, style: Style) -> bool {
    let mut at = 0u16;
    for span in &mut line.spans {
        if at == column {
            span.style = style;
            return true;
        }
        at = at.saturating_add(UnicodeWidthStr::width(span.content.as_ref()) as u16);
    }
    false
}

/// The composer's text as it is drawn.
///
/// In command mode the leading `/` is the prompt marker, so it is not printed
/// twice: `/ help`, never `/ /help`. The wrapping, the box height and the caret
/// all work from this text, so the box stays as tall as what it holds.
pub(crate) fn composer_body(input: &str) -> &str {
    input.strip_prefix('/').unwrap_or(input)
}

/// The input as drawn: the marker on the first line, four columns of hanging
/// indent after it, and the same wrapping [`layout::input_rows`] counted, so
/// the box is exactly as tall as the text it holds.
fn composer_lines(text: &str, width: u16, command: bool) -> Vec<Line<'static>> {
    let body = width.saturating_sub(layout::COMPOSER_MARKER).max(1) as usize;
    let marker = Style::default().fg(PROMPT.color());
    let mut out = Vec::new();
    for (index, raw) in text.split('\n').enumerate() {
        for (piece_index, piece) in transcript::wrap(raw, body).into_iter().enumerate() {
            // The marker says which mode the composer is in: a prompt, or the
            // slash that opened one. The caller has already dropped the input's
            // own slash, so exactly one reaches the line.
            //
            // It sits in the first column, on the same edge the rule above and
            // the footer's `← sessions` start from: two cells of indent left the
            // box visibly inset from the rest of the frame.
            let head = if index == 0 && piece_index == 0 {
                if command {
                    "/ "
                } else {
                    "❯ "
                }
            } else {
                "  "
            };
            out.push(Line::from(vec![
                Span::styled(head, marker),
                Span::styled(piece, Style::default().fg(USER_TEXT.color())),
            ]));
        }
    }
    out
}

/// The question the permission gate is asking, laid out for the slot the
/// composer would have used: the answer belongs where the prompt goes, not on
/// top of the page it is about.
pub(crate) fn approval_lines(
    tool: &str,
    arguments: &str,
    selected: usize,
    width: usize,
    lang: Lang,
) -> Vec<Line<'static>> {
    let options: Vec<&str> = lang::gate::OPTIONS
        .iter()
        .map(|option| option.of(lang))
        .collect();
    let mut lines = vec![
        Line::from(Span::styled(
            format!("  {tool}"),
            Style::default()
                .fg(TOOL_NAME.color())
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!("  {}", truncate(arguments, width.saturating_sub(4))),
            Style::default().fg(TOOL_DETAIL.color()),
        )),
        Line::default(),
    ];
    for (index, option) in options.iter().enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(Rgb(4, 18, 31).color())
                .bg(CYAN.color())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        lines.push(Line::from(Span::styled(
            format!("  [{}] {option}", index + 1),
            style,
        )));
    }
    lines.push(Line::from(Span::styled(
        lang::gate::KEYS.of(lang),
        Style::default().fg(NOTE.color()),
    )));
    lines
}
