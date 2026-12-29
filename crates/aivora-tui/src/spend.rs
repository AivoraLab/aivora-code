//! What a finished turn cost: the one line under it, and the same numbers as the
//! note the model is handed at the start of the next turn.
//!
//! Five numbers — the tokens the turn took in and gave out, the session's total,
//! the tool calls it ran, and the wall clock it spent — and two readings of them.
//! They live in one module because they are one value: a reader who compares what
//! the page said with what the model was told must never find two spellings of
//! one `1.2k`.
//!
//! The two readings are deliberately not one string. The line is drawn by the
//! page, in the language the page speaks, and belongs to the turn it closes — it
//! is a dim row of the transcript, not a row of the frame, so it scrolls away
//! with the turn instead of staying on screen. The note is prose for a model, so
//! it is written once and in English, the language the prompt it sits beside is
//! written in; a translation of it would be a second sentence no reader ever sees.
//!
//! The note is *not* part of the system prompt and must not become part of it.
//! That prompt is the cached half of every request — the same bytes, request
//! after request, so the provider can charge for them once — and a number that
//! changes with every turn would invalidate the whole of it on every turn. So the
//! note travels the way a stall nudge does: one more user message, added to the
//! conversation when the next turn opens.
//!
//! It is added, not drawn. A turn's spend is a fact about the run rather than
//! something the reader typed, and a prompt bubble carrying it would be the page
//! putting words in their mouth — so the surface is never told the message
//! exists. See `aivora_agent`'s turn loop for where it joins the history, and
//! `src/host.rs` for where a finished turn's numbers are handed over.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::lang::{self, Lang};
use crate::{context_panel::tokens_text, NOTE};

/// What one turn cost, as the two readings of it need it.
///
/// `reported` is not a sixth number but the fact that decides whether there are
/// any numbers at all: a provider that says nothing and a provider that says zero
/// look the same once they are added up, and a line of zeros would claim the run
/// was free. The turn loop keeps the same distinction for the same reason.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Spend {
    /// Whether the provider reported usage for this turn.
    pub reported: bool,
    /// Tokens the turn's requests took in.
    pub turn_in: u64,
    /// Tokens the turn's answers gave out.
    pub turn_out: u64,
    /// Tokens this session has taken in so far, this turn included.
    pub session_in: u64,
    /// Tokens this session has given out so far, this turn included.
    pub session_out: u64,
    /// Tool calls the turn ran.
    pub tools: usize,
    /// Wall clock the turn took.
    pub elapsed: std::time::Duration,
}

impl Spend {
    /// The line as text, or `None` when there is nothing to say.
    ///
    /// One row, joined the way the status row joins its counts: the turn's own
    /// two counts first, because they are what this turn was billed for, then the
    /// session's running total — one figure, in and out together, because it is
    /// the number a reader watches grow rather than a second pair to read — then
    /// what the turn did with them.
    ///
    /// A part is absent rather than zero: a turn that ran no tools says nothing
    /// about tools, and a turn under a second drops its clock, because a duration
    /// nobody can feel only makes the line longer (the rule the group summary's
    /// own `· 12s` already follows).
    pub fn text(&self, lang: Lang) -> Option<String> {
        if !self.reported {
            return None;
        }
        let mut parts = vec![
            lang::spend::counted_in(lang, &tokens_text(self.turn_in)),
            lang::spend::counted_out(lang, &tokens_text(self.turn_out)),
            lang::spend::session(
                lang,
                &tokens_text(self.session_in.saturating_add(self.session_out)),
            ),
        ];
        if let Some(tools) = lang::spend::tools(lang, self.tools) {
            parts.push(tools);
        }
        let elapsed = elapsed_text(self.elapsed);
        if !elapsed.is_empty() {
            parts.push(elapsed);
        }
        Some(parts.join(" · "))
    }

    /// The same line as a row of the page: dim, no glyph, no box.
    ///
    /// No marker, because it is not a step the agent took — it is what the turn it
    /// sits under was billed by — and no box, because the transcript has never
    /// drawn one.
    pub fn line(&self, lang: Lang) -> Option<Line<'static>> {
        self.text(lang)
            .map(|text| Line::from(Span::styled(text, Style::default().fg(NOTE.color()))))
    }

    /// The note the model is handed when the next turn opens, or `None` when
    /// there is nothing to tell it.
    ///
    /// The numbers are the line's own, written by the same two helpers, so the
    /// note cannot name a figure the page never showed. What it says beyond the
    /// numbers is that they are the harness's and that nothing in them asks for an
    /// answer: a model handed a bare list of counts tends to answer it.
    pub fn note(&self) -> Option<String> {
        if !self.reported {
            return None;
        }
        let session = tokens_text(self.session_in.saturating_add(self.session_out));
        let mut said = format!(
            "the turn before this one spent {} input and {} output tokens, and this session has \
             spent {session} in all",
            tokens_text(self.turn_in),
            tokens_text(self.turn_out),
        );
        if let Some(tools) = lang::spend::tools(Lang::En, self.tools) {
            said.push_str(&format!(", ran {tools}"));
        }
        let elapsed = elapsed_text(self.elapsed);
        if !elapsed.is_empty() {
            said.push_str(&format!(", and took {elapsed}"));
        }
        Some(format!(
            "Numbers from the harness, not from the user: {said}. Nothing here asks for an \
             answer; it is there to judge what the next step should cost."
        ))
    }
}

/// How long a turn took, in three scales: whole seconds below a minute, minutes
/// and seconds below an hour, then hours, minutes and seconds. Empty under a
/// second, because a duration nobody can feel only makes the line longer.
///
/// One spelling for every place a duration is written — the summary a finished
/// turn folds to, the line under it, and the note the model reads — so the three
/// cannot disagree about whether `12s` is `12s` or `0m 12s`.
pub(crate) fn elapsed_text(elapsed: std::time::Duration) -> String {
    let seconds = elapsed.as_secs();
    match seconds {
        0 => String::new(),
        1..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!(
            "{}h {}m {}s",
            seconds / 3600,
            (seconds % 3600) / 60,
            seconds % 60
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A turn of 12,000 tokens in and 4,000 out, in a session that has spent
    /// 86,000, with three tool calls and twelve seconds of clock: the numbers the
    /// tests below compare the two readings against.
    fn turn() -> Spend {
        Spend {
            reported: true,
            turn_in: 12_000,
            turn_out: 4_000,
            session_in: 80_000,
            session_out: 6_000,
            tools: 3,
            elapsed: Duration::from_secs(12),
        }
    }

    /// The note the model is handed names the same numbers the line showed — the
    /// same renderings, not the same counts written a second way: one value, two
    /// readings, and a reader who sees `1.2k` on the page finds `1.2k` in what the
    /// model was told.
    #[test]
    fn the_note_names_the_same_numbers_the_line_showed() {
        let spend = turn();
        let line = spend.text(Lang::En).expect("usage was reported");
        assert_eq!(line, "12k in · 4k out · session 86k · 3 tool calls · 12s");
        let note = spend.note().expect("usage was reported");
        for shown in ["12k", "4k", "86k", "3 tool calls", "12s"] {
            assert!(line.contains(shown), "the line shows {shown}: {line}");
            assert!(note.contains(shown), "the note names {shown}: {note}");
        }
        // And it says what it is, so a model does not answer a list of counts.
        assert!(
            note.starts_with("Numbers from the harness, not from the user:"),
            "{note}"
        );
        assert!(note.contains("Nothing here asks for an answer"), "{note}");
    }

    /// A turn that ran no tools and finished in under a second says what it spent
    /// and nothing else: zeros are absent, never written.
    #[test]
    fn a_part_with_nothing_in_it_is_left_out() {
        let quiet = Spend {
            tools: 0,
            elapsed: Duration::from_millis(400),
            ..turn()
        };
        let line = quiet.text(Lang::Vi).expect("usage was reported");
        assert_eq!(line, "12k vào · 4k ra · cả phiên 86k");
        assert!(!line.contains("công cụ") && !line.contains("0s"), "{line}");
        let note = quiet.note().expect("usage was reported");
        assert!(
            !note.contains("tool call") && !note.contains("took"),
            "{note}"
        );
    }

    /// A turn whose provider reported nothing has nothing to draw and nothing to
    /// tell: silence is not a zero, and a line of zeros would say the run was free.
    #[test]
    fn a_turn_that_reported_nothing_has_no_line() {
        let silent = Spend {
            reported: false,
            turn_in: 0,
            turn_out: 0,
            ..turn()
        };
        assert_eq!(silent.text(Lang::En), None);
        assert_eq!(silent.line(Lang::En), None);
        assert_eq!(silent.note(), None);
    }

    /// The clock reads the way the group summary reads it, at all three scales.
    #[test]
    fn a_duration_is_written_the_way_the_summary_writes_it() {
        assert_eq!(elapsed_text(Duration::from_millis(999)), "");
        assert_eq!(elapsed_text(Duration::from_secs(12)), "12s");
        assert_eq!(elapsed_text(Duration::from_secs(95)), "1m 35s");
        assert_eq!(elapsed_text(Duration::from_secs(3_725)), "1h 2m 5s");
    }
}
