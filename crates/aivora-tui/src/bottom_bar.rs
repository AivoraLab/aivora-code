//! The two thin bars: the loading line above the composer and the footer.
//!
//! Both are built from the app's state as text before anything is drawn, so
//! what survives at which width is testable without a terminal. The footer
//! carries state only — the keys live in `/help`, because a line that lists
//! them gets clipped before it gets useful.

use std::time::Duration;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::{ASSIST_TEXT, CYAN, NOTE, PROMPT, THOUGHT_TEXT};

/// Frames of the busy spinner. Four cells read as motion without the line
/// flickering at the speed the frame timer redraws.
pub(crate) const SPINNER: [&str; 4] = ["⠋", "⠙", "⠹", "⠸"];

/// Which spinner frame is due, driven by the same clock the intro animates on.
pub(crate) fn spinner_frame(seconds: f32) -> usize {
    ((seconds.max(0.0) * 8.0) as usize) % SPINNER.len()
}

/// The loading tier, line by line.
///
/// A running turn says what it is doing, for how long, and how to stop it. An
/// idle app says nothing at all: a quiet gap above the composer is calmer than
/// a row repeating "ready" forever. A reader who scrolled away is always told,
/// in either state, because a frozen page otherwise looks like a hang.
pub(crate) fn loading_lines(
    busy: bool,
    status: &str,
    elapsed: Option<Duration>,
    scrolled_away: bool,
    frame: usize,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    if busy {
        let spin = SPINNER[frame % SPINNER.len()];
        let seconds = elapsed.unwrap_or_default().as_secs();
        out.push(Line::from(vec![
            Span::styled(format!("  {spin} "), Style::default().fg(CYAN.color())),
            Span::styled(status.to_string(), Style::default().fg(ASSIST_TEXT.color())),
            Span::styled(
                format!(" · {seconds}s · "),
                Style::default().fg(NOTE.color()),
            ),
            Span::styled("Ctrl+C huỷ", Style::default().fg(PROMPT.color())),
        ]));
    }
    if scrolled_away {
        out.push(Line::from(Span::styled(
            "  ↑ đang cuộn · End về cuối",
            Style::default().fg(NOTE.color()),
        )));
    }
    out
}

/// What the footer needs from the app: where you are, and which session you
/// are in.
pub(crate) struct FooterInput<'a> {
    pub cwd: &'a str,
    pub branch: &'a str,
    pub model: &'a str,
    pub mode: &'a str,
    pub tokens: u64,
    pub session: &'a str,
}

/// The footer's two halves. The caller right-aligns `right` and gives `left`
/// whatever columns are left over.
pub(crate) struct Footer {
    pub left: Line<'static>,
    pub right: Line<'static>,
}

/// The one line at the bottom: the path and branch on the left, what the
/// answer is coming from on the right, and the session id when it still fits.
pub(crate) fn footer(input: &FooterInput, width: u16) -> Footer {
    let width = width as usize;
    let mut left = Vec::new();
    let tail = short_cwd(input.cwd);
    if !tail.is_empty() {
        left.push(Span::styled(tail, Style::default().fg(PROMPT.color())));
    }
    if let Some(branch) = branch_label(input.branch) {
        left.push(Span::styled(
            format!(" {branch}"),
            Style::default().fg(CYAN.color()),
        ));
    }
    let left_width = width_of(&left);

    let meta = format!(
        "{} · mode {} · tokens {:.1}k",
        input.model,
        input.mode,
        input.tokens as f32 / 1000.0
    );
    let mut right = vec![Span::styled(
        meta.clone(),
        Style::default().fg(NOTE.color()),
    )];
    // The id is the least useful thing on the line, so it goes first: it only
    // appears when everything else still fits beside it. Two columns of gap is
    // what keeps it from touching the token count.
    if !input.session.is_empty() {
        let need = left_width + 2 + meta.chars().count() + 2 + input.session.chars().count();
        if need <= width {
            right.push(Span::raw("  "));
            right.push(Span::styled(
                input.session.to_string(),
                Style::default()
                    .fg(THOUGHT_TEXT.color())
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }
    Footer {
        left: Line::from(left),
        right: Line::from(right),
    }
}

/// The last two components of the working directory: enough to say where you
/// are, without spending the line on how you got there.
pub(crate) fn short_cwd(cwd: &str) -> String {
    let parts: Vec<&str> = cwd
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    match parts.as_slice() {
        [] => String::new(),
        [only] => (*only).to_string(),
        [.., parent, leaf] => format!("{parent}/{leaf}"),
    }
}

/// The branch, or nothing when there is not one: the placeholder the backend
/// uses for "no repository" must not reach the line.
fn branch_label(branch: &str) -> Option<String> {
    if branch.is_empty() || branch == "—" {
        None
    } else {
        Some(format!("nhánh {branch}"))
    }
}

/// How many columns a run of spans occupies.
pub(crate) fn width_of(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| span.content.chars().count()).sum()
}

/// Fit a line into `width` columns, marking the cut: a footer that stops
/// mid-word against the session id reads as a bug rather than as a narrow
/// terminal.
pub(crate) fn clip_line(line: &Line<'static>, width: usize) -> Line<'static> {
    if width_of(&line.spans) <= width {
        return line.clone();
    }
    if width == 0 {
        return Line::default();
    }
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    for span in &line.spans {
        let len = span.content.chars().count();
        if used + len < width {
            out.push(span.clone());
            used += len;
            continue;
        }
        // One column goes to the ellipsis, so a cut always announces itself.
        let keep: String = span
            .content
            .chars()
            .take(width.saturating_sub(used + 1))
            .collect();
        out.push(Span::styled(format!("{keep}…"), span.style));
        return Line::from(out);
    }
    Line::from(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(line: &Line<'static>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    fn input<'a>() -> FooterInput<'a> {
        FooterInput {
            cwd: "/d/Kaiyo/Project/aivora-code",
            branch: "main",
            model: "agnes-3.0-flash",
            mode: "ask",
            tokens: 1234,
            session: "s1797581500622-21292",
        }
    }

    /// A running turn: the spinner, the status, the clock and the way out.
    #[test]
    fn the_loading_row_says_what_runs_and_how_to_stop_it() {
        let lines = loading_lines(true, "working", Some(Duration::from_secs(12)), false, 0);
        assert_eq!(lines.len(), 1, "one turn, one line");
        let text = flat(&lines[0]);
        assert!(text.contains(SPINNER[0]), "{text:?}");
        assert!(text.contains("working"), "{text:?}");
        assert!(text.contains("12s"), "{text:?}");
        assert!(text.contains("Ctrl+C huỷ"), "{text:?}");
    }

    /// The spinner cycles on the frame clock instead of standing still, which
    /// is what tells a reader the app is alive between tokens.
    #[test]
    fn the_spinner_cycles() {
        // An eighth of a second per frame is one step of the clock's eight per
        // second, so eight samples walk the whole set and come back around.
        let frames: Vec<usize> = (0..8)
            .map(|step| spinner_frame(step as f32 / 8.0))
            .collect();
        assert_eq!(frames, vec![0, 1, 2, 3, 0, 1, 2, 3]);
        assert!(frames.iter().all(|frame| *frame < SPINNER.len()));
    }

    /// Idle paints nothing: the quiet line above the composer stays blank.
    #[test]
    fn an_idle_loading_row_is_blank() {
        assert!(loading_lines(false, "ready", None, false, 0).is_empty());
        // A busy turn still reports nothing but its own line when the reader
        // is at the tail.
        assert_eq!(
            loading_lines(true, "working", None, false, 1).len(),
            1,
            "no scroll warning while the tail is in view"
        );
    }

    /// Scrolled away from the tail: say so, and how to come back — in both
    /// states, because a frozen page looks like a hang.
    #[test]
    fn scrolling_away_adds_a_warning_line() {
        let idle = loading_lines(false, "ready", None, true, 0);
        assert_eq!(idle.len(), 1);
        let text = flat(&idle[0]);
        assert!(text.contains("↑ đang cuộn"), "{text:?}");
        assert!(text.contains("End về cuối"), "{text:?}");

        let busy = loading_lines(true, "working", Some(Duration::from_secs(3)), true, 0);
        assert_eq!(busy.len(), 2, "the status keeps its own line");
        assert!(flat(&busy[1]).contains("End về cuối"));
    }

    /// The footer's halves: the tail of the path and the branch on the left,
    /// the model, the mode, the tokens and the id on the right.
    #[test]
    fn the_footer_carries_the_path_branch_and_session() {
        let bar = footer(&input(), 120);
        let left = flat(&bar.left);
        assert!(left.contains("Project/aivora-code"), "{left:?}");
        assert!(!left.contains("Kaiyo"), "two components only: {left:?}");
        assert!(left.contains("nhánh main"), "{left:?}");

        let right = flat(&bar.right);
        assert!(right.contains("agnes-3.0-flash"), "{right:?}");
        assert!(right.contains("mode ask"), "{right:?}");
        assert!(right.contains("tokens 1.2k"), "{right:?}");
        assert!(right.ends_with("s1797581500622-21292"), "{right:?}");
    }

    /// The id is the first thing to go when the line is tight; the state it
    /// sits beside is the reason the line exists.
    #[test]
    fn a_narrow_footer_drops_the_session_first() {
        let bar = footer(&input(), 50);
        let right = flat(&bar.right);
        assert!(!right.contains("s1797581500622-21292"), "{right:?}");
        assert!(right.contains("tokens 1.2k"), "{right:?}");
        assert!(flat(&bar.left).contains("Project/aivora-code"));
    }

    /// The keys are in /help; the footer is state, not a manual.
    #[test]
    fn the_footer_lists_no_keys() {
        let bar = footer(&input(), 120);
        let line = format!("{}{}", flat(&bar.left), flat(&bar.right));
        for gone in ["PgUp", "Ctrl+E", "kéo chuột", "q/Esc", "↑↓"] {
            assert!(!line.contains(gone), "{gone} still in {line:?}");
        }
    }

    /// A placeholder branch or an unknown directory must not draw punctuation
    /// on its own.
    #[test]
    fn empty_places_leave_the_footer_alone() {
        let empty = FooterInput {
            cwd: "",
            branch: "—",
            model: "m",
            mode: "ask",
            tokens: 0,
            session: "",
        };
        let bar = footer(&empty, 120);
        assert_eq!(flat(&bar.left), "", "nothing to say, nothing drawn");
        assert_eq!(flat(&bar.right), "m · mode ask · tokens 0.0k");
    }

    /// The path shortens to its last two components, whichever slash the
    /// platform uses.
    #[test]
    fn the_path_keeps_its_last_two_components() {
        assert_eq!(
            short_cwd("/d/Kaiyo/Project/aivora-code"),
            "Project/aivora-code"
        );
        assert_eq!(
            short_cwd("D:\\Kaiyo\\Project\\aivora-code"),
            "Project/aivora-code"
        );
        assert_eq!(short_cwd("aivora-code"), "aivora-code");
        assert_eq!(short_cwd(""), "");
        assert_eq!(short_cwd("/"), "");
    }

    /// A footer wider than the frame is cut once, with a mark, rather than
    /// wrapped or overrun into the session id.
    #[test]
    fn a_long_footer_is_cut_with_a_mark() {
        let bar = footer(&input(), 120);
        let clipped = clip_line(&bar.left, 8);
        let text = flat(&clipped);
        assert_eq!(text.chars().count(), 8, "{text:?}");
        assert!(text.ends_with('…'), "{text:?}");
        // A line that already fits is returned untouched.
        assert_eq!(flat(&clip_line(&bar.right, 120)), flat(&bar.right));
        assert_eq!(flat(&clip_line(&bar.left, 0)), "");
    }
}
