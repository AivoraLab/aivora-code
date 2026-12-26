use super::*;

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
pub(crate) fn banner_lines(app: &App, width: usize, t: f32) -> Vec<Line<'static>> {
    // One row of air before the art.
    let mut out: Vec<Line<'static>> = vec![Line::default()];
    let words = banner_words(app);
    let beside = SHARK_MARGIN + SHARK_ART + SHARK_GAP;
    // Under the art plus room to say something, the words carry the banner alone,
    // which beats half a mascot; every row is cut to the width it is given so a
    // long greeting wraps into nothing.
    if width < beside + 24 {
        out.extend(
            words
                .into_iter()
                .map(|line| bottom_bar::clip_line(&line, width)),
        );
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
    out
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
