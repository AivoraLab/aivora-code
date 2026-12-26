//! The two thin bars: the loading line above the composer and the footer.
//!
//! Both are built from the app's state as text before anything is drawn, so
//! what survives at which width is testable without a terminal. The footer
//! carries state only — the keys live in `/help`, because a line that lists
//! them gets clipped before it gets useful.

use std::time::Duration;

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::lang::{self, Lang};
use crate::mouse;
use crate::{CYAN, HINT_KEY, NOTE, PROMPT, RULE};

/// The stop button, as two spans and two tones: the key that names it, and the
/// words that say what it does. The surface finds the button by these strings, so
/// a rename here is a rename everywhere rather than a click target left pointing
/// at nothing.
pub(crate) const STOP_KEY: &str = "Ctrl+C";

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
/// a row repeating "ready" forever. A reader who scrolled away is told by the
/// chip the frame draws on the last row of this tier, not by a sentence here:
/// one row about the same trip, and that one can be pressed.
///
/// The running line is warm on purpose: the spinner and what the turn is doing
/// are the one thing on the frame that is *happening*, and an orange reads as
/// activity where a cyan reads as status. Everything the reader does not need to
/// act on is muted — the clock and the words that say what the key does — and the
/// key itself is a soft blue, quiet enough to sit in a sentence and bright enough
/// to find.
///
/// The stop button is a target the pointer can answer, so it takes the tint the
/// other targets take when `cancel_hovered` says the pointer is on it. The line
/// itself is unchanged either way: the columns a click is resolved against are
/// read back from what was drawn, so a wider word never moves the target.
pub(crate) fn loading_lines(
    busy: bool,
    status: &str,
    elapsed: Option<Duration>,
    frame: usize,
    cancel_hovered: bool,
    lang: Lang,
) -> Vec<Line<'static>> {
    if !busy {
        return Vec::new();
    }
    let stop_words = lang::loading::STOP_WORDS.of(lang);
    let spin = SPINNER[frame % SPINNER.len()];
    let seconds = elapsed.unwrap_or_default().as_secs();
    // The key and its words are one button with two tones: under the pointer
    // both take the tint, so the button reads as one thing and not as a
    // coloured half beside a grey one.
    let (stop_key, stop_words) = if cancel_hovered {
        (
            Span::styled(STOP_KEY, mouse::hover_accent()),
            Span::styled(stop_words, mouse::hover_style()),
        )
    } else {
        (
            Span::styled(STOP_KEY, Style::default().fg(HINT_KEY.color())),
            Span::styled(stop_words, Style::default().fg(NOTE.color())),
        )
    };
    vec![Line::from(vec![
        Span::styled(format!("  {spin} "), Style::default().fg(PROMPT.color())),
        Span::styled(status.to_string(), Style::default().fg(PROMPT.color())),
        Span::styled(
            format!(" · {seconds}s · "),
            Style::default().fg(NOTE.color()),
        ),
        stop_key,
        stop_words,
    ])]
}

/// How full the model's window is, as the footer knows it.
///
/// A gauge is only worth drawing against a limit somebody knows, so an unknown
/// window paints nothing instead of a bar over a guessed number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Window {
    /// The profile names no window: no gauge at all.
    Unknown,
    /// A window, with nothing read from the provider yet.
    Unmeasured(u64),
    /// A window, and what the last request left in it.
    Measured { used: u64, limit: u64 },
}

/// What the footer needs from the app: where you are, and how full the window
/// is.
pub(crate) struct FooterInput<'a> {
    pub cwd: &'a str,
    pub branch: &'a str,
    /// The language the two words of this row are written in.
    pub lang: Lang,
    pub window: Window,
    /// Whether the `← sessions` hint still fits on the left.
    pub sessions: bool,
    /// Whether the pointer is over the hint, which tints the words of it.
    pub hover_sessions: bool,
    /// Whether it is over the gauge, which tints the gauge.
    pub hover_gauge: bool,
}

/// The footer's two halves. The caller right-aligns `right` and gives `left`
/// whatever columns are left over.
pub(crate) struct Footer {
    pub left: Line<'static>,
    pub right: Line<'static>,
    /// Columns of `left` taken by the `← sessions` hint, or 0 when it did not
    /// fit. The caller makes those columns a click target.
    pub sessions_width: u16,
    /// Columns of `right` taken by the `ctx` gauge, or 0 when it painted no
    /// gauge at all. The caller makes those columns a click target, the same
    /// way the hint's are: what was painted is what can be clicked, so a window
    /// nobody knows leaves nothing to click rather than a link over a blank.
    pub ctx_width: u16,
}

/// Cells of the wide gauge; each holds eight steps.
const BAR_CELLS: usize = 6;
/// A bar cell, from an eighth full to full.
const EIGHTHS: [&str; 8] = ["▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
/// The one cell a narrowed gauge keeps, from a sliver to full.
const LEVELS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// Between the path and the branch.
const SEP: &str = " · ";
/// One form of the gauge: the spans that paint it, widest form first.
type Gauge = Vec<Span<'static>>;

/// The one line at the bottom: where you are on the left, how full the model's
/// window is on the right.
///
/// The halves are fitted together rather than one after the other, because they
/// share one row. The gauge loses its detail first, then the path gives up its
/// head, then the branch goes, then the hint; the gauge itself never goes, and
/// at no width does the left need clipping. A window nobody measured says so
/// with a dash, and one nobody knows paints nothing at all: a bar over a
/// guessed limit reads as a measurement.
pub(crate) fn footer(input: &FooterInput, width: u16) -> Footer {
    let width = width as usize;
    let lang = input.lang;
    // The way to the session list, with the separator that ties it to the path
    // behind it: it is painted whole or not at all, because half a link is not a
    // link and half a separator is a stray dot.
    let hint = lang::footer::SESSIONS_HINT.of(lang);
    let gauges = gauge_forms(input.window);
    let gauge_cells: Vec<usize> = gauges.iter().map(|form| width_of(form)).collect();
    let branch = branch_label(input.branch, lang);
    let branch_cells = branch
        .as_ref()
        .map_or(0, |label| SEP.width() + label.width());
    let full = input.cwd.width();
    // The narrowest the path gets while it still names something: `…` and the
    // last component. Below that the cut is inside a name, which is the row's
    // last resort rather than one of its steps.
    let floor = input
        .cwd
        .rfind(['/', '\\'])
        .map_or(full, |at| 1 + input.cwd[at..].width());

    // How wide the row is with a given gauge, path, branch and hint. The cell
    // between the halves only exists while both halves carry something, which
    // is the same arithmetic the caller lays the two lines out with.
    let row = |gauge: usize, path: usize, with_branch: bool, with_hint: bool| {
        let mut left = path;
        if path > 0 && input.sessions && with_hint {
            left += hint.width();
        }
        if path > 0 && with_branch {
            left += branch_cells;
        }
        let right = gauge_cells.get(gauge).copied().unwrap_or_default();
        left + right + usize::from(left > 0 && right > 0)
    };
    // The widest path that fits, searched from the whole path down to `low`:
    // widest first, so a row that has the columns spends them on the path.
    let widest_path = |gauge: usize, with_branch: bool, with_hint: bool, low: usize| {
        (low..=full)
            .rev()
            .find(|path| row(gauge, *path, with_branch, with_hint) <= width)
    };

    // First rung, twice over: the bar becomes a level with the share, and the
    // share goes too. A row one cell short should lose a bar, not the name of
    // the project.
    let mut gauge = 0;
    for _ in 0..2 {
        if row(gauge, full, true, true) <= width {
            break;
        }
        gauge = (gauge + 1).min(gauge_cells.len().saturating_sub(1));
    }

    // Then the path gives up its head, then the branch goes, then the hint, and
    // only then is the path itself cut below its last named form.
    let (path_cells, with_branch, with_hint) = widest_path(gauge, true, true, floor)
        .map(|path| (path, true, true))
        .or_else(|| widest_path(gauge, false, true, floor).map(|path| (path, false, true)))
        .or_else(|| widest_path(gauge, false, false, floor).map(|path| (path, false, false)))
        .or_else(|| widest_path(gauge, false, false, 0).map(|path| (path, false, false)))
        .unwrap_or((0, false, false));

    let path = if path_cells == 0 {
        String::new()
    } else {
        path_within(input.cwd, path_cells)
    };
    // The hint ends on a separator, so it needs a path behind it: alone it is a
    // dangling arrow, and the caller would arm a click target over nothing.
    let hint_painted = with_hint && input.sessions && !path.is_empty();
    let mut left = Vec::new();
    if hint_painted {
        if input.hover_sessions {
            // The words are the link; the separator behind them belongs to the
            // path it separates, so a pointer over the link must not tint it.
            left.push(Span::styled("← ", mouse::hover_accent()));
            left.push(Span::styled(
                lang::footer::SESSIONS_WORD.of(lang),
                mouse::hover_style(),
            ));
            left.push(Span::styled(" · ", Style::default().fg(NOTE.color())));
        } else {
            left.push(Span::styled(hint, Style::default().fg(NOTE.color())));
        }
    }
    if !path.is_empty() {
        // One muted tone for the whole hint: where you are is a reading, not an
        // alert, and a path in orange beside a branch in cyan made the quietest
        // row on the frame its most colourful. The pointer still brightens the
        // words it is over, which is the only highlight this row needs.
        left.push(Span::styled(path, Style::default().fg(NOTE.color())));
        if with_branch {
            if let Some(label) = branch {
                left.push(Span::styled(
                    format!("{SEP}{label}"),
                    Style::default().fg(NOTE.color()),
                ));
            }
        }
    }
    let mut right = Line::from(gauges.into_iter().nth(gauge).unwrap_or_default());
    if input.hover_gauge {
        // `ctx` names the gauge and keeps the accent; the bar and the counts
        // take the tint, so the whole link reads as one thing under the pointer.
        for (index, span) in right.spans.iter_mut().enumerate() {
            span.style = if index == 0 {
                mouse::hover_accent()
            } else {
                mouse::hover_style()
            };
        }
    }
    let ctx_width = width_of(&right.spans).min(width) as u16;
    Footer {
        left: Line::from(left),
        right,
        sessions_width: if hint_painted { hint.width() as u16 } else { 0 },
        ctx_width,
    }
}

/// The gauge's forms, widest first; nothing at all while the window is unknown,
/// because a gauge needs a limit somebody knows.
fn gauge_forms(window: Window) -> Vec<Gauge> {
    let label = || muted("ctx ");
    match window {
        Window::Unknown => Vec::new(),
        // A session that has not answered yet is a session with nothing spent:
        // the same bar at zero, which says how big the window is and where the
        // first token will land. The dash it used to draw told the reader less
        // than an empty bar does, and it made the footer change shape after the
        // first turn for no reason.
        Window::Unmeasured(limit) => gauge_forms(Window::Measured { used: 0, limit }),
        Window::Measured { used, limit } => {
            let percent = percent_of(used, limit);
            vec![
                vec![
                    label(),
                    bar(percent),
                    muted(format!(" {}/{}", compact(used), compact(limit))),
                ],
                vec![
                    label(),
                    level(percent),
                    muted(format!(" {}%", percent.round() as u64)),
                ],
                vec![label(), level(percent)],
            ]
        }
    }
}

/// Text in the tone the footer uses for everything it is saying rather than
/// showing.
fn muted(text: impl Into<String>) -> Span<'static> {
    Span::styled(text.into(), Style::default().fg(NOTE.color()))
}

/// How full the window is, as a share of a hundred.
///
/// A window of zero is empty rather than a division by zero: the caller hides
/// the gauge in that case, and a footer built by hand must not panic.
fn percent_of(used: u64, limit: u64) -> f64 {
    if limit == 0 {
        return 0.0;
    }
    (used as f64 / limit as f64 * 100.0).clamp(0.0, 100.0)
}

/// Six cells of bar, eighth-cell precise, fill and track in one span: the track
/// is spaces on the rule colour, so the gauge reads as a bar waiting to fill
/// instead of a word floating on the row.
fn bar(percent: f64) -> Span<'static> {
    // Eight steps make one cell, so the bar is precise to an eighth of a cell.
    let steps = filled(percent, BAR_CELLS * EIGHTHS.len());
    let full = steps / EIGHTHS.len();
    let part = steps % EIGHTHS.len();
    let mut text = EIGHTHS[EIGHTHS.len() - 1].repeat(full);
    if part > 0 {
        text.push_str(EIGHTHS[part - 1]);
    }
    // The rest of the six cells is track, so the gauge keeps its width.
    text.push_str(&" ".repeat(BAR_CELLS.saturating_sub(text.width())));
    Span::styled(text, Style::default().fg(CYAN.color()).bg(RULE.color()))
}

/// The one cell a narrowed gauge keeps: empty only at zero, a full cell only at
/// a hundred.
fn level(percent: f64) -> Span<'static> {
    let step = filled(percent, LEVELS.len());
    let cell = if step == 0 { " " } else { LEVELS[step - 1] };
    Span::styled(cell, Style::default().fg(CYAN.color()))
}

/// How many of `steps` a share fills: rounded, but never full before a hundred
/// and never empty above zero, so the bar cannot claim a window is spent while
/// there are still tokens in it.
fn filled(percent: f64, steps: usize) -> usize {
    let percent = percent.clamp(0.0, 100.0);
    if steps == 0 || percent <= 0.0 {
        return 0;
    }
    if percent >= 100.0 {
        return steps;
    }
    ((percent / 100.0 * steps as f64).round() as usize).clamp(1, steps - 1)
}

/// The working directory at its widest that fits in `cells`.
///
/// The whole path while it fits, then its tail from a component boundary, then
/// the tail cut at character boundaries: what a narrow row loses is the head of
/// the path, never the name of the project at the end of it. Widths are display
/// cells, so a Vietnamese letter and a block glyph are each the one cell they
/// are drawn in, and a cut never lands inside a character.
fn path_within(cwd: &str, cells: usize) -> String {
    if cells == 0 || cwd.is_empty() {
        return String::new();
    }
    if cwd.width() <= cells {
        return cwd.to_owned();
    }
    // Each separator opens a tail, the longest first: `…\Project\aivora-code`.
    // The last one takes the shape a reader of either platform recognises as a
    // truncated path, `…/aivora-code`, and that form is the shortest one that
    // still names the folder.
    for (at, ch) in cwd.char_indices() {
        if !matches!(ch, '/' | '\\') {
            continue;
        }
        let rest = &cwd[at + 1..];
        let tail = if rest.contains(['/', '\\']) {
            format!("…{ch}{rest}")
        } else {
            format!("…/{rest}")
        };
        if tail.width() <= cells {
            return tail;
        }
    }
    // No whole component fits, so the name itself is cut: the last characters
    // the row can afford. One surviving character is not a name, so a row with
    // no room for two gets the mark alone rather than a stray letter.
    let budget = cells - 1;
    if budget < 2 {
        return "…".to_string();
    }
    let mut kept: Vec<char> = Vec::new();
    let mut used = 0;
    for ch in cwd.chars().rev() {
        let step = ch.width().unwrap_or_default();
        if used + step > budget {
            break;
        }
        used += step;
        kept.push(ch);
    }
    kept.reverse();
    format!("…{}", kept.into_iter().collect::<String>())
}

/// A token count as the footer writes it: `0`, `980`, `23k`, `1.2M`.
pub(crate) fn compact(tokens: u64) -> String {
    match tokens {
        0..=999 => tokens.to_string(),
        // The k range stops where rounding would spell `1000k`.
        1_000..=999_499 => format!("{}k", (tokens + 500) / 1000),
        _ => format!("{:.1}M", tokens as f64 / 1_000_000.0),
    }
}

/// The branch, or nothing when there is not one: the placeholder the backend
/// uses for "no repository" must not reach the line.
fn branch_label(branch: &str, lang: Lang) -> Option<String> {
    if branch.is_empty() || branch == "—" {
        None
    } else {
        Some(format!("{}{branch}", lang::footer::BRANCH.of(lang)))
    }
}

/// How many columns a run of spans occupies: display cells, so a wide glyph is
/// charged the two cells it is drawn in and not the one character it is stored
/// as.
pub(crate) fn width_of(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
        .sum()
}

/// Fit a line into `width` columns, marking the cut: a footer that stops
/// mid-word against the gauge reads as a bug rather than as a narrow terminal.
pub(crate) fn clip_line(line: &Line<'static>, width: usize) -> Line<'static> {
    if width_of(&line.spans) <= width {
        return line.clone();
    }
    if width == 0 {
        return Line::default();
    }
    // One column goes to the ellipsis, so a cut always announces itself.
    let budget = width - 1;
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    for span in &line.spans {
        let cells = UnicodeWidthStr::width(span.content.as_ref());
        if used + cells <= budget {
            out.push(span.clone());
            used += cells;
            continue;
        }
        let mut kept = String::new();
        for ch in span.content.chars() {
            let cells = ch.width().unwrap_or_default();
            if used + cells > budget {
                break;
            }
            used += cells;
            kept.push(ch);
        }
        out.push(Span::styled(format!("{kept}…"), span.style));
        return Line::from(out);
    }
    Line::from(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(line: &Line<'static>) -> String {
        joined(&line.spans)
    }

    fn joined(spans: &[Span<'static>]) -> String {
        spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>()
    }

    /// The row the two halves are laid out on: the left, the cell between them
    /// while both carry something, and the right.
    fn row_width(footer: &Footer) -> usize {
        let left = width_of(&footer.left.spans);
        let right = width_of(&footer.right.spans);
        left + right + usize::from(left > 0 && right > 0)
    }

    /// The path this file is developed in, in the shape Windows hands it over.
    const CWD: &str = r"D:\Kaiyo\Project\aivora-code";

    /// A window like the one a 131k profile reports after one turn.
    fn measured() -> Window {
        Window::Measured {
            used: 23_000,
            limit: 131_072,
        }
    }

    /// Everything the footer needs, so a test names only what it is about.
    fn input<'a>(cwd: &'a str, branch: &'a str, window: Window, sessions: bool) -> FooterInput<'a> {
        input_in(cwd, branch, window, sessions, Lang::En)
    }

    /// The same row in a named language: the footer's two words are the only
    /// thing here that changes with it.
    fn input_in<'a>(
        cwd: &'a str,
        branch: &'a str,
        window: Window,
        sessions: bool,
        lang: Lang,
    ) -> FooterInput<'a> {
        FooterInput {
            cwd,
            branch,
            lang,
            window,
            sessions,
            hover_sessions: false,
            hover_gauge: false,
        }
    }

    /// A running turn: the spinner, the status, the clock and the way out.
    #[test]
    fn the_loading_row_says_what_runs_and_how_to_stop_it() {
        let lines = loading_lines(
            true,
            "working",
            Some(Duration::from_secs(12)),
            0,
            false,
            Lang::En,
        );
        assert_eq!(lines.len(), 1, "one turn, one line");
        let text = flat(&lines[0]);
        assert!(text.contains(SPINNER[0]), "{text:?}");
        assert!(text.contains("working"), "{text:?}");
        assert!(text.contains("12s"), "{text:?}");
        assert!(text.contains("Ctrl+C cancel"), "{text:?}");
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

    /// Idle paints nothing: the quiet line above the composer stays blank. A
    /// running turn is its own line and no more — the trip back to the tail is
    /// the chip's row, which the frame draws from `jump`, not this bar's.
    #[test]
    fn an_idle_loading_row_is_blank() {
        assert!(loading_lines(false, "ready", None, 0, false, Lang::En).is_empty());
        assert_eq!(
            loading_lines(true, "working", None, 1, false, Lang::En).len(),
            1,
            "the running line, and nothing beside it"
        );
    }

    /// The stop button is a target, so it takes the tint the other targets take
    /// when the pointer is on it — both halves of it, because a key in one colour
    /// beside words in another would read as two things under the pointer. The
    /// line keeps its shape either way: the columns a click is resolved against
    /// are read back from what was drawn.
    #[test]
    fn the_stop_button_takes_the_hover_tint_without_moving() {
        let plain = loading_lines(
            true,
            "working",
            Some(Duration::from_secs(4)),
            0,
            false,
            Lang::En,
        );
        let hovered = loading_lines(
            true,
            "working",
            Some(Duration::from_secs(4)),
            0,
            true,
            Lang::En,
        );
        assert_eq!(flat(&plain[0]), flat(&hovered[0]), "the cells are the same");
        let part = |line: &Line<'static>, needle: &str| {
            line.spans
                .iter()
                .find(|span| span.content.as_ref() == needle)
                .unwrap_or_else(|| panic!("{needle} is on the line"))
                .style
        };
        for half in [STOP_KEY, lang::loading::STOP_WORDS.of(Lang::En)] {
            assert_eq!(part(&plain[0], half).bg, None, "{half} paints no ground");
            assert_eq!(
                part(&hovered[0], half).bg,
                Some(mouse::hover_style().bg.expect("a tint")),
                "{half} takes the tint"
            );
        }
    }

    /// The running line carries two temperatures: what the turn is doing is warm
    /// and lit, because it is the only thing on the frame that is happening,
    /// while what the reader can only read — the clock and the words around the
    /// key — recedes. The key itself is the one thing in blue.
    #[test]
    fn the_running_line_is_warm_where_it_moves_and_muted_where_it_is_read() {
        let lines = loading_lines(
            true,
            "working",
            Some(Duration::from_secs(2)),
            0,
            false,
            Lang::En,
        );
        let line = &lines[0];
        let fg = |needle: &str| {
            line.spans
                .iter()
                .find(|span| span.content.as_ref() == needle)
                .unwrap_or_else(|| panic!("{needle} is on the line"))
                .style
                .fg
        };
        let spinner = format!("  {} ", SPINNER[0]);
        assert_eq!(
            fg(&spinner),
            Some(PROMPT.color()),
            "the spinner is the turn"
        );
        assert_eq!(fg("working"), Some(PROMPT.color()), "and so is its word");
        assert_eq!(fg(" · 2s · "), Some(NOTE.color()), "the clock recedes");
        assert_eq!(fg(STOP_KEY), Some(HINT_KEY.color()), "the key is the blue");
        assert_eq!(
            fg(lang::loading::STOP_WORDS.of(Lang::En)),
            Some(NOTE.color()),
            "its words recede"
        );
        // Two temperatures, and never a third colour nobody chose.
        assert_ne!(PROMPT.color(), HINT_KEY.color());
        assert_eq!(flat(line), "  ⠋ working · 2s · Ctrl+C cancel");
    }

    /// A token count reads at a glance: no long digit runs on a one-line bar.
    #[test]
    fn a_token_count_stays_short() {
        assert_eq!(compact(0), "0");
        assert_eq!(compact(980), "980");
        assert_eq!(compact(23_000), "23k");
        assert_eq!(compact(131_072), "131k");
        assert_eq!(
            compact(999_000),
            "999k",
            "no `1000k` at the top of the range"
        );
        assert_eq!(compact(999_500), "1.0M");
        assert_eq!(compact(999_999), "1.0M");
        assert_eq!(compact(1_250_000), "1.2M");
    }

    /// A footer wider than the frame is cut once, with a mark, rather than
    /// wrapped or overrun into the gauge.
    #[test]
    fn a_long_footer_is_cut_with_a_mark() {
        let line = Line::from(Span::raw("Project/aivora-code"));
        let clipped = clip_line(&line, 8);
        let text = flat(&clipped);
        assert_eq!(text.chars().count(), 8, "{text:?}");
        assert!(text.ends_with('…'), "{text:?}");
        assert_eq!(flat(&clip_line(&line, 120)), flat(&line));
        assert_eq!(flat(&clip_line(&line, 0)), "");
    }

    /// The widest gauge: six cells of bar with both counts beside them, which
    /// is the form that says how much is used and of what.
    #[test]
    fn the_wide_gauge_is_a_bar_beside_both_counts() {
        let forms = gauge_forms(measured());
        assert_eq!(forms.len(), 3, "a wide form and two narrowing ones");
        let share = percent_of(23_000, 131_072);
        assert_eq!(
            joined(&forms[0]),
            format!("ctx {} 23k/131k", joined(&[bar(share)])),
            "{:?}",
            joined(&forms[0])
        );
        // The bar is the second span, six cells wide, its fill and its track on
        // one span: the track has to be visible or the gauge is a floating word.
        let painted = &forms[0][1];
        assert_eq!(painted.content.width(), BAR_CELLS, "{:?}", painted);
        assert_eq!(painted.style.fg, Some(CYAN.color()));
        assert_eq!(painted.style.bg, Some(RULE.color()));
    }

    /// The bar is eighth-cell precise, empty only at zero and full only at a
    /// hundred: a sliver of track always shows while tokens remain.
    #[test]
    fn the_bar_fills_its_last_cell_only_at_a_hundred() {
        assert_eq!(bar(0.0).content, "      ", "no fill, six cells of track");
        assert_eq!(bar(0.1).content, "▏     ", "any use lights one step");
        assert_eq!(bar(25.0).content, "█▌    ");
        assert_eq!(bar(50.0).content, "███   ");
        assert_eq!(bar(99.9).content, "█████▉");
        assert_eq!(bar(100.0).content, "██████");
    }

    /// The level a narrowed gauge keeps rises one cell, so the shape of the
    /// gauge still tells how full the window is without any digits.
    #[test]
    fn the_level_rises_from_empty_to_a_full_cell() {
        assert_eq!(level(0.0).content, " ", "an empty window paints nothing");
        assert_eq!(level(12.5).content, "▁");
        assert_eq!(level(50.0).content, "▄");
        assert_eq!(level(87.5).content, "▇");
        assert_eq!(level(100.0).content, "█");
    }

    /// The share is rounded for the reader, and rounds up at half a percent so
    /// a window in use never reads as untouched.
    #[test]
    fn the_measured_share_reads_zero_half_and_all_of_it() {
        for (used, shown) in [(0, "0%"), (65_536, "50%"), (131_072, "100%")] {
            let forms = gauge_forms(Window::Measured {
                used,
                limit: 131_072,
            });
            let text = joined(&forms[1]);
            assert!(text.ends_with(shown), "{used}: {text:?}");
        }
        // A request that overshot the window is full, not past full.
        let forms = gauge_forms(Window::Measured {
            used: 200_000,
            limit: 131_072,
        });
        assert!(
            joined(&forms[1]).ends_with("100%"),
            "{:?}",
            joined(&forms[1])
        );
    }

    /// A window with no reading yet is a window with nothing spent: the same bar
    /// an answered turn draws, at zero. The gauge says how big the window is and
    /// where the first token will land from the first frame, and the footer does
    /// not change shape once a turn has answered.
    #[test]
    fn an_unmeasured_window_draws_the_bar_at_zero() {
        let forms = gauge_forms(Window::Unmeasured(131_072));
        let zero = gauge_forms(Window::Measured {
            used: 0,
            limit: 131_072,
        });
        assert_eq!(
            forms.iter().map(|form| joined(form)).collect::<Vec<_>>(),
            zero.iter().map(|form| joined(form)).collect::<Vec<_>>(),
            "an unread window and a window at zero are the same reading"
        );
        assert_eq!(joined(&forms[0]), "ctx        0/131k", "an empty bar");
        assert!(!joined(&forms[0]).contains('–'), "no dash any more");
        assert!(width_of(&forms[0]) > width_of(&forms[1]));
    }

    /// No limit known is no gauge: an invented window would read as a
    /// measurement nobody took.
    #[test]
    fn an_unknown_window_paints_no_gauge_at_all() {
        assert!(gauge_forms(Window::Unknown).is_empty());
        for width in [0u16, 1, 2, 30, 200] {
            let footer = footer(&input(CWD, "main", Window::Unknown, true), width);
            assert!(footer.right.spans.is_empty(), "{width}");
            assert_eq!(flat(&footer.right), "", "{width}");
        }
    }

    /// The ladder's order: the gauge loses its bar, then its share, and only
    /// then does the path give up a column. A row that is one cell short should
    /// lose a bar, not the name of the project.
    #[test]
    fn the_gauge_narrows_twice_before_the_path_loses_anything() {
        let footer_input = input(CWD, "main", measured(), true);
        let widest = footer(&footer_input, 200);
        let share = percent_of(23_000, 131_072);
        assert_eq!(
            flat(&widest.right),
            format!("ctx {} 23k/131k", bar(share).content)
        );
        let whole = flat(&widest.left);
        assert!(
            whole.starts_with(lang::footer::SESSIONS_HINT.of(Lang::En)),
            "{whole:?}"
        );
        assert!(whole.ends_with("branch main"), "{whole:?}");

        // One cell short of the bar: the level with the share takes its place
        // and the left keeps every column it had.
        let levelled = footer(&footer_input, (row_width(&widest) - 1) as u16);
        assert_eq!(
            flat(&levelled.right),
            format!("ctx {} 18%", level(share).content),
            "{:?}",
            flat(&levelled.right)
        );
        assert_eq!(flat(&levelled.left), whole, "the left gave up nothing");

        // One cell short of that: the share goes too.
        let bare = footer(&footer_input, (row_width(&levelled) - 1) as u16);
        assert_eq!(flat(&bare.right), format!("ctx {}", level(share).content));
        assert_eq!(flat(&bare.left), whole, "still the whole path");

        // Now the path is what shortens, and the gauge keeps its level.
        let cut = footer(&footer_input, (row_width(&bare) - 1) as u16);
        assert_eq!(flat(&cut.right), flat(&bare.right), "the gauge never goes");
        assert_ne!(flat(&cut.left), whole);
        assert!(
            flat(&cut.left).starts_with(lang::footer::SESSIONS_HINT.of(Lang::En)),
            "{:?}",
            flat(&cut.left)
        );
        assert!(flat(&cut.left).contains('…'), "the head is what is cut");
        assert!(flat(&cut.left).contains("aivora-code"), "the tail is kept");
        assert!(flat(&cut.left).ends_with("branch main"));
    }

    /// The directory gives up its head, not its name: every step of the way the
    /// path still ends where the reader is standing.
    #[test]
    fn the_path_keeps_its_tail_as_the_row_narrows() {
        assert_eq!(CWD.width(), 28, "the path, in display cells");
        assert_eq!(path_within(CWD, 40), CWD);
        assert_eq!(
            path_within(CWD, 27),
            r"…\Kaiyo\Project\aivora-code",
            "the widest tail that fits"
        );
        assert_eq!(path_within(CWD, 26), r"…\Project\aivora-code");
        assert_eq!(path_within(CWD, 20), "…/aivora-code");
        assert_eq!(path_within(CWD, 13), "…/aivora-code");
        assert_eq!(
            path_within(CWD, 12),
            "…aivora-code",
            "the name is cut last, and only when no tail of whole components fits"
        );
        assert_eq!(path_within(CWD, 1), "…");
        assert_eq!(
            path_within(CWD, 2),
            "…",
            "one letter is not a name, so the mark stands alone"
        );
        assert_eq!(path_within(CWD, 0), "");
        assert_eq!(path_within("", 40), "");
    }

    /// A cut never lands inside a character: a Vietnamese path stays a path,
    /// and never takes more cells than it was given.
    #[test]
    fn a_narrow_row_never_cuts_inside_a_character() {
        let cwd = r"D:\Kaiyo\Dự án\đường-dẫn-tới-dự-án";
        for cells in 0..=cwd.width() + 4 {
            let shown = path_within(cwd, cells);
            assert!(
                shown.width() <= cells,
                "{cells} cells drew {} of {shown:?}",
                shown.width()
            );
            assert!(
                shown
                    .chars()
                    .all(|ch| ch == '…' || ch == '/' || cwd.contains(ch)),
                "{shown:?}"
            );
        }
    }

    /// The branch outlives the hint: a row too narrow for both still says which
    /// branch it is on, and the link is what goes first.
    #[test]
    fn the_branch_drops_before_the_sessions_hint_does() {
        let footer_input = input(CWD, "main", measured(), true);
        let branch_from = (0..=200u16)
            .find(|width| flat(&footer(&footer_input, *width).left).contains("branch"))
            .expect("some row is wide enough for the branch");
        let hint_from = (0..=200u16)
            .find(|width| footer(&footer_input, *width).sessions_width > 0)
            .expect("some row is wide enough for the hint");
        assert!(branch_from > hint_from, "the hint is given up later");

        // One cell below the branch's last row: the hint is still there, and
        // the path has taken the branch's columns for itself.
        let without = footer(&footer_input, branch_from - 1);
        assert!(
            !flat(&without.left).contains("branch"),
            "{:?}",
            flat(&without.left)
        );
        assert!(flat(&without.left).starts_with(lang::footer::SESSIONS_HINT.of(Lang::En)));
        // One cell below the hint's last row: both are gone, and the path is
        // still on the row.
        let bare = footer(&footer_input, hint_from - 1);
        assert_eq!(bare.sessions_width, 0);
        assert!(
            !flat(&bare.left).contains("branch"),
            "{:?}",
            flat(&bare.left)
        );
        assert!(!flat(&bare.left).is_empty(), "{:?}", flat(&bare.left));
    }

    /// The hint's columns are reported exactly while it is painted, so the
    /// caller never arms a click target over the path or over nothing.
    #[test]
    fn the_sessions_hint_is_reported_only_while_it_is_painted() {
        let footer_input = input(CWD, "main", measured(), true);
        for width in 0..=200u16 {
            let footer = footer(&footer_input, width);
            assert!(
                footer.sessions_width == 0
                    || footer.sessions_width
                        == lang::footer::SESSIONS_HINT.of(Lang::En).width() as u16,
                "{width}: {:?}",
                footer.sessions_width
            );
            assert_eq!(
                footer.sessions_width > 0,
                flat(&footer.left).starts_with(lang::footer::SESSIONS_HINT.of(Lang::En)),
                "{width}: {:?}",
                flat(&footer.left)
            );
        }
        // Nothing to point at, so nothing to click: the hint needs a path.
        let no_path = footer(&input("", "main", measured(), true), 200);
        assert_eq!(no_path.sessions_width, 0);
        assert_eq!(flat(&no_path.left), "");
        // And a caller that does not want the hint never gets its columns.
        let no_hint = footer(&input(CWD, "main", measured(), false), 200);
        assert_eq!(no_hint.sessions_width, 0);
        assert!(!flat(&no_hint.left).starts_with(lang::footer::SESSIONS_HINT.of(Lang::En)));
    }

    /// The gauge's columns are reported exactly as it paints them, in all three
    /// forms it narrows through, because those columns are what the caller arms
    /// as the `/context` link: a number one cell short would leave the gauge's
    /// last cell dead, and one cell over would put the link on the path.
    #[test]
    fn the_gauge_reports_the_columns_it_paints_in_every_form() {
        let footer_input = input(CWD, "main", measured(), true);
        let forms = gauge_forms(measured());
        let share = percent_of(23_000, 131_072);

        // Wide: six cells of bar beside both counts.
        let widest = footer(&footer_input, 200);
        assert_eq!(
            flat(&widest.right),
            format!("ctx {} 23k/131k", bar(share).content)
        );
        assert_eq!(widest.ctx_width, 19, "{:?}", flat(&widest.right));
        assert_eq!(widest.ctx_width as usize, width_of(&forms[0]));

        // Medium: the level and the share it is rounded to.
        let levelled = footer(&footer_input, (row_width(&widest) - 1) as u16);
        assert_eq!(
            flat(&levelled.right),
            format!("ctx {} 18%", level(share).content),
            "{:?}",
            flat(&levelled.right)
        );
        assert_eq!(levelled.ctx_width, 9, "{:?}", flat(&levelled.right));
        assert_eq!(levelled.ctx_width as usize, width_of(&forms[1]));

        // Narrow: the one cell of level, and nothing else.
        let bare = footer(&footer_input, (row_width(&levelled) - 1) as u16);
        assert_eq!(flat(&bare.right), format!("ctx {}", level(share).content));
        assert_eq!(bare.ctx_width, 5, "{:?}", flat(&bare.right));
        assert_eq!(bare.ctx_width as usize, width_of(&forms[2]));

        // And in all three the count is the display width of what was drawn, so
        // the caller's rect and the painted spans name the same columns.
        for painted in [&widest, &levelled, &bare] {
            assert_eq!(
                painted.ctx_width as usize,
                flat(&painted.right).width(),
                "{:?}",
                flat(&painted.right)
            );
        }
    }

    /// No window known is no gauge, and no gauge is no link: a row that painted
    /// nothing must not answer a click over the blank columns beside the path.
    #[test]
    fn an_unknown_window_reports_no_columns_to_click() {
        for width in [0u16, 1, 2, 5, 19, 30, 80, 200] {
            let footer = footer(&input(CWD, "main", Window::Unknown, true), width);
            assert_eq!(footer.ctx_width, 0, "{width}");
            assert_eq!(flat(&footer.right), "", "{width}");
        }
        // A window nobody has read yet is still a window, so its bar is still a
        // gauge and still reports the columns it took — the same cells an answered
        // turn at zero would take.
        let unread = footer(&input(CWD, "main", Window::Unmeasured(131_072), true), 200);
        let zero = footer(
            &input(
                CWD,
                "main",
                Window::Measured {
                    used: 0,
                    limit: 131_072,
                },
                true,
            ),
            200,
        );
        assert_eq!(unread.ctx_width, zero.ctx_width);
        assert_eq!(unread.ctx_width as usize, "ctx        0/131k".width());
    }

    /// A row narrower than the gauge reports columns that stay inside the row:
    /// the caller offsets its target from the right edge, so a count wider than
    /// the row would be a link off the frame and a subtraction below zero.
    #[test]
    fn the_gauge_never_reports_more_columns_than_the_row_has() {
        let inputs = [
            input(CWD, "main", measured(), true),
            input(CWD, "", Window::Unmeasured(131_072), false),
            input("", "main", measured(), true),
            input("/data/project/aivora-code", "main", Window::Unknown, true),
            input(
                "/数据/プロジェクト名/aivora-code",
                "main",
                Window::Measured { used: 0, limit: 0 },
                true,
            ),
        ];
        for footer_input in &inputs {
            for width in 0..=40u16 {
                let footer = footer(footer_input, width);
                assert!(
                    footer.ctx_width <= width,
                    "{width}: {} columns claimed",
                    footer.ctx_width
                );
                // And never more than the gauge it painted, which is the other
                // way the same link could land on something it does not cover.
                assert!(
                    footer.ctx_width as usize <= width_of(&footer.right.spans),
                    "{width}: {} claimed over {} painted",
                    footer.ctx_width,
                    width_of(&footer.right.spans)
                );
            }
        }
        // The narrowest row that still has a gauge: the whole row is the link,
        // exactly once, and nothing is claimed past its edge.
        let narrow = footer(&input(CWD, "main", measured(), true), 5);
        assert_eq!(narrow.ctx_width, 5);
        assert_eq!(width_of(&narrow.left.spans), 0, "the gauge stands alone");
    }

    /// The hard part of a shared row: at every width a terminal can have, the
    /// two halves sit on it with the one cell between them, and the left never
    /// needs clipping into the gauge.
    #[test]
    fn the_two_halves_fit_the_row_at_every_width() {
        let inputs = [
            input(CWD, "main", measured(), true),
            input(
                "/d/Kaiyo/Project/aivora-code",
                "feature/footer-ladder-with-a-long-name",
                Window::Measured {
                    used: 131_072,
                    limit: 131_072,
                },
                true,
            ),
            input("aivora-code", "", Window::Unmeasured(131_072), false),
            input("", "main", Window::Unknown, true),
            input("/", "main", measured(), true),
            input(
                "/数据/プロジェクト名/aivora-code",
                "main",
                Window::Measured { used: 0, limit: 0 },
                true,
            ),
        ];
        for footer_input in &inputs {
            for width in 0..=200u16 {
                let footer = footer(footer_input, width);
                let left = width_of(&footer.left.spans);
                let right = width_of(&footer.right.spans);
                if left > 0 && right > 0 {
                    assert!(
                        left + 1 + right <= width as usize,
                        "{width}: {left} + 1 + {right} on {:?}",
                        flat(&footer.left)
                    );
                }
                assert_eq!(
                    footer.sessions_width > 0,
                    flat(&footer.left).starts_with(lang::footer::SESSIONS_HINT.of(Lang::En)),
                    "{width}: {:?}",
                    flat(&footer.left)
                );
            }
        }
    }

    /// A frame narrower than a gauge still builds: nothing here may panic on a
    /// terminal that is being dragged down to nothing.
    #[test]
    fn a_row_of_zero_one_or_two_cells_does_not_panic() {
        let footer_input = input(CWD, "main", measured(), true);
        let share = percent_of(23_000, 131_072);
        for width in 0..=2u16 {
            let footer = footer(&footer_input, width);
            // Nothing of the left fits beside a gauge that never goes away, so
            // the left is empty and the caller's clip of the gauge stands alone.
            assert_eq!(width_of(&footer.left.spans), 0, "{width}");
            assert_eq!(footer.sessions_width, 0, "{width}");
            assert_eq!(
                flat(&footer.right),
                format!("ctx {}", level(share).content),
                "{width}"
            );
        }
    }

    /// The hint is a link over its words only: the separator behind them takes
    /// no tint, because it belongs to the path rather than to the link.
    #[test]
    fn a_hovered_hint_tints_its_words_and_not_its_separator() {
        let plain = footer(&input(CWD, "main", measured(), true), 80);
        assert_eq!(
            plain.left.spans[0].content.as_ref(),
            lang::footer::SESSIONS_HINT.of(Lang::En)
        );
        assert_eq!(plain.left.spans[0].style.bg, None, "no pointer, no tint");

        let mut hovered = input(CWD, "main", measured(), true);
        hovered.hover_sessions = true;
        let tinted = footer(&hovered, 80);
        let words: String = tinted.left.spans[..2]
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(words, "← sessions");
        assert_eq!(
            tinted.left.spans[0].style.fg,
            Some(ratatui::style::Color::Rgb(56, 214, 238)),
            "the arrow keeps the accent"
        );
        assert_eq!(
            tinted.left.spans[1].style.bg,
            Some(ratatui::style::Color::Rgb(38, 47, 58)),
            "the words are tinted"
        );
        assert_eq!(
            tinted.left.spans[2].content.as_ref(),
            " · ",
            "the separator is its own span, so it can be left alone"
        );
        assert_eq!(tinted.left.spans[2].style.bg, None, "and it is left alone");
        // The link is the same size either way: a tint is not a reflow.
        assert_eq!(tinted.sessions_width, plain.sessions_width);
    }

    /// The gauge takes the tint under the pointer, and `ctx` keeps the accent.
    /// Every other form of the gauge follows the same rule.
    #[test]
    fn a_hovered_gauge_is_tinted_and_keeps_its_width() {
        for window in [measured(), Window::Unmeasured(131_072)] {
            let mut hovered = input(CWD, "main", window, true);
            hovered.hover_gauge = true;
            let tinted = footer(&hovered, 80);
            let plain = footer(&input(CWD, "main", window, true), 80);

            assert_eq!(flat(&tinted.right), flat(&plain.right), "same glyphs");
            assert_eq!(tinted.ctx_width, plain.ctx_width, "same width");
            assert_eq!(
                tinted.right.spans[0].style.fg,
                Some(ratatui::style::Color::Rgb(56, 214, 238)),
                "the name keeps the accent"
            );
            assert!(
                tinted.right.spans[1..]
                    .iter()
                    .all(|span| span.style.bg == Some(ratatui::style::Color::Rgb(38, 47, 58))),
                "the bar and the counts are tinted"
            );
        }

        // No gauge at all is nothing to tint.
        let mut unknown = input(CWD, "main", Window::Unknown, true);
        unknown.hover_gauge = true;
        let none = footer(&unknown, 80);
        assert!(none.right.spans.is_empty());
        assert_eq!(none.ctx_width, 0);
    }
}
