use super::*;
use unicode_width::UnicodeWidthChar;

/// What the tab and the window are called while this app is in them.
///
/// Set on the terminal's own title channel as the surface opens and popped as it
/// closes, so a reader with a dozen tabs can tell which one is running an agent —
/// and so the name is not left behind over a plain shell prompt.
pub(crate) const WINDOW_TITLE: &str = "Aivora Code";

/// The columns the shark takes, and the margin before it.
///
/// The margin is two cells of the art's own: the logo used to start in the first
/// column of the page and read as if it had been clipped by the frame.
const SHARK_ART: usize = 18;
const SHARK_MARGIN: usize = 2;
/// Between the art and the words beside it.
const SHARK_GAP: usize = 2;

/// The columns the notice box asks for, frame included: two of border, two of
/// padding, and the rest for words.
///
/// Wide enough that the two sentences the binary sends fold into three rows,
/// and narrow enough that a page of a hundred columns still has room for it
/// beside the banner — which is the whole point of the box: a notice that lands
/// in the conversation pushes the first answer down the page.
const NOTICE_WIDTH: usize = 36;
/// The narrowest page the box is drawn on at all: the frame, one column of
/// padding at each side, and enough inside for a word.
///
/// Under this the frame would be all border, so the notice is dropped rather
/// than painted as a column of `│` and nothing else.
const NOTICE_MIN: usize = 14;
/// Between the banner's words and the box that rides beside them.
const NOTICE_GAP: usize = 2;
/// The banner row the box's top border stands on: the one carrying the build's
/// name, so the two read as one block rather than as two things on one line.
const NOTICE_ROW: usize = 1;

/// The banner the transcript opens with: the shark, which build this is, which
/// model answers, and the one key that explains the rest.
///
/// One blank row in front of the art, so the shark does not start against the
/// frame's own top edge, and exactly three rows beside it. It used to carry a row
/// per command and spill whatever did not fit under the shark, which pushed the
/// art down a narrow page and read as a wall of text; `/help` is one keystroke
/// away and says more than a banner can.
///
/// It is the page's first item rather than a fixed block, so it scrolls off the
/// top like any other line and the frame stops paying seven rows for a hello.
///
/// What this start has to say about itself — the update check's one line — is
/// here too, in a box of its own rather than in the conversation: beside the
/// words while the page has the columns for it, so it costs the page no rows, and
/// under them when it does not. Nothing to say is the usual case, and then the
/// rows below are exactly the rows this banner always drew.
pub(crate) fn banner_lines(app: &App, width: usize, t: f32) -> Vec<Line<'static>> {
    // One row of air before the art.
    let mut out: Vec<Line<'static>> = vec![Line::default()];
    let words = banner_words(app);
    let beside = SHARK_MARGIN + SHARK_ART + SHARK_GAP;
    let notice = app
        .notice
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    // Under the art plus room to say something, the words carry the banner alone,
    // which beats half a mascot; every row is cut to the width it is given so a
    // long greeting wraps into nothing.
    if width < beside + 24 {
        out.extend(
            words
                .into_iter()
                .map(|line| bottom_bar::clip_line(&line, width)),
        );
        // No column beside the words was spared, so the notice goes under them:
        // the same box, on its own rows.
        if let Some(note) = notice.and_then(|text| notice_box(text, width, None)) {
            place_notice(&mut out, note);
        }
        return out;
    }
    let mut cv = Canvas::new(SHARK_ART as u16, 5);
    cv.px.iter_mut().for_each(|pixel| *pixel = None);
    draw_shark(&mut cv, 0, 0, app.shark(), t);
    let room = width - beside;
    for (row, art) in cv.spans().into_iter().enumerate() {
        let mut line: Vec<Span<'static>> = vec![Span::raw(" ".repeat(SHARK_MARGIN))];
        line.extend(art);
        line.push(Span::raw(" ".repeat(SHARK_GAP)));
        if let Some(extra) = words.get(row) {
            // Cut here rather than at draw time: a row that wraps would land
            // under the shark and push it up a line.
            line.extend(bottom_bar::clip_line(extra, room).spans.iter().cloned());
        }
        out.push(Line::from(line));
    }
    // How far the words beside the art reach: the columns a box can start on
    // without standing on them or on the art before them.
    let cluster = beside + words.iter().map(Line::width).max().unwrap_or(0).min(room);
    if let Some(note) = notice.and_then(|text| notice_box(text, width, Some(cluster))) {
        place_notice(&mut out, note);
    }
    out
}

/// The notice as a box: the words folded inside a thin frame, and the column its
/// left border stands on.
///
/// `None` for the column is the narrow page, where the box goes under the banner
/// instead of beside it: the same words, in the same frame, on rows of its own.
struct NoticeBox {
    /// Where the left border stands, or `None` for under the banner.
    column: Option<usize>,
    /// The frame and its words, one string per row, each exactly as wide as the
    /// box it was drawn for.
    rows: Vec<String>,
}

/// The notice as a box beside the banner's words, or under them when the page
/// has no column to spare.
///
/// `cluster` is where a box could start beside the banner: the columns its words
/// reach, or `None` on a page where the words carry the banner alone and there is
/// no column beside them to take. The box asks for [`NOTICE_WIDTH`] after them
/// and two columns of air; a page too narrow for that drops it under the banner
/// rather than shrinking it, because a frame squeezed to its own border says less
/// than the words do — and a notice that pushed the first answer down the page is
/// the thing this box exists to stop.
fn notice_box(text: &str, width: usize, cluster: Option<usize>) -> Option<NoticeBox> {
    if width < NOTICE_MIN {
        return None;
    }
    let beside = cluster.is_some_and(|at| at + NOTICE_GAP + NOTICE_WIDTH <= width);
    let box_width = if beside {
        NOTICE_WIDTH
    } else {
        NOTICE_WIDTH.min(width)
    };
    Some(NoticeBox {
        column: beside.then(|| cluster.unwrap_or_default() + NOTICE_GAP),
        rows: framed(text, box_width),
    })
}

/// The rows of the frame around `text`, border included.
///
/// The words are folded to the columns left inside the border by the same
/// wrapper the page uses, so a notice of three rows of prose is three rows of
/// box, and a word wider than the frame is cut rather than painted over the
/// border beside it.
fn framed(text: &str, width: usize) -> Vec<String> {
    let inner = width.saturating_sub(4);
    let rule = "─".repeat(width.saturating_sub(2));
    let mut rows = vec![format!("┌{rule}┐")];
    for line in transcript::wrap(text, inner) {
        let pad = inner.saturating_sub(UnicodeWidthStr::width(line.as_str()));
        let row = format!("│ {line}{} │", " ".repeat(pad));
        rows.push(clipped(&row, width));
    }
    rows.push(format!("└{rule}┘"));
    rows
}

/// The first `width` cells of `row`, so a word the wrapper could not break
/// cannot paint past the frame it was given.
fn clipped(row: &str, width: usize) -> String {
    let mut out = String::with_capacity(row.len());
    let mut used = 0;
    for ch in row.chars() {
        let cells = ch.width().unwrap_or_default();
        if used + cells > width {
            break;
        }
        used += cells;
        out.push(ch);
    }
    out
}

/// Put `note` on the banner: in the columns beside its words when there are
/// columns for it, and under them when there are not.
///
/// Beside the words the box costs the page no rows at all — it rides rows the
/// banner already spends — and it is drawn after them, so it can never cover the
/// art or the words to its left.
fn place_notice(lines: &mut Vec<Line<'static>>, note: NoticeBox) {
    let NoticeBox { column, rows } = note;
    let top = if column.is_some() {
        NOTICE_ROW
    } else {
        lines.len()
    };
    let left = column.unwrap_or(0);
    while lines.len() < top + rows.len() {
        lines.push(Line::default());
    }
    for (row, text) in rows.into_iter().enumerate() {
        let line = &mut lines[top + row];
        let used = bottom_bar::width_of(&line.spans);
        if used < left {
            line.spans.push(Span::raw(" ".repeat(left - used)));
        }
        line.spans
            .push(Span::styled(text, Style::default().fg(NOTE.color())));
    }
}

/// The three rows that ride beside the shark: the build, who is answering, and
/// where to read the rest.
fn banner_words(app: &App) -> Vec<Line<'static>> {
    let title = if app.header.version.is_empty() {
        "AIVORA CODE".to_string()
    } else {
        format!("AIVORA CODE v{}", app.header.version)
    };
    // The model answering, when the run names one: a session that opened on a
    // profile should say which, and the greeting alone said nothing about it.
    // Both forms are short on purpose — this is a banner beside a mascot, not a
    // sentence, and a line long enough to be cut reads worse than a short one.
    let lang = app.lang();
    let greeting = if app.header.model.is_empty() {
        lang::banner::GREETING.of(lang).to_string()
    } else {
        format!(
            "{}{}",
            lang::banner::GREETING_NAMED.of(lang),
            app.header.model
        )
    };
    vec![
        Line::from(Span::styled(
            title,
            Style::default()
                .fg(CYAN.color())
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            greeting,
            Style::default().fg(ASSIST_TEXT.color()),
        )),
        Line::from(vec![
            Span::styled(
                lang::banner::HELP_LEAD.of(lang),
                Style::default().fg(NOTE.color()),
            ),
            Span::styled("/help", Style::default().fg(PROMPT.color())),
            Span::styled(
                lang::banner::HELP_TAIL.of(lang),
                Style::default().fg(NOTE.color()),
            ),
        ]),
    ]
}
