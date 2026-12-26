//! Messages queued while a turn is running.
//!
//! Text typed into the composer while a turn is already running used to be
//! injected straight into that turn: a request the reader had stopped steering
//! grew a sentence in its middle, and there was no way to take it back. It is
//! queued instead, and the reader decides what happens to it — `Enter` feeds the
//! head of the queue into the running turn, `Ctrl+C` spends the tail before it
//! cancels anything at all, and a click on a row drops that one message.
//!
//! The queue and the two-line strip that shows it above the input box live in
//! one file on purpose. Every phrase of the strip is a click target, so the cells
//! a press answers in and the cells the text was drawn on have to be one answer:
//! a button whose column is worked out away from its drawing drifts the first
//! time a label changes, and a target that drifts is a target that lies. So
//! [`Queue::strip`] draws, [`Queue::slots`] reports, and both read
//! [`Queue::layout`] — there is one place where the geometry is decided, and the
//! second is a read-back of the first.

use std::collections::VecDeque;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::lang::{self, Lang};
use crate::mouse;
use crate::{ASSIST_TEXT, CYAN, NOTE, PROMPT, USER_TEXT};

/// One place in the strip a press can land.
///
/// The strip offers three kinds of them, and none of them is the sentence
/// itself: the `»`, the dash that follows the strip's name and the dot between
/// the two buttons belong to the words, and a press on them does nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Slot {
    /// The `Enter chèn ngay` button: steer the head into the running turn now.
    Steer,
    /// The `Ctrl+C huỷ tin cuối` button: drop the tail.
    Drop,
    /// The row showing queued text `index`, which a click removes.
    Row(usize),
}

/// The messages typed while a turn was running, oldest first.
///
/// A FIFO, because the turn reads them in the order they were typed and a reader
/// who typed three things meant them in that order. It is deliberately small —
/// a handful of texts, no cap, no reordering, no editing: the strip is two lines
/// above the composer, so anything cleverer than a queue would need a surface
/// nobody asked for.
#[derive(Debug, Default)]
pub(crate) struct Queue {
    texts: VecDeque<String>,
}

impl Queue {
    /// Queue `text`, trimmed, and ignore it when there is nothing in it.
    ///
    /// The composer's `Enter` while a turn runs lands here, and a stray press of
    /// it produces a blank line. A blank line would take a row of the strip and
    /// then steer nothing into the turn, so it is dropped at the door; what is
    /// kept is trimmed, because leading and trailing whitespace is an artefact of
    /// how the text was pasted, not something the turn needs to see.
    pub(crate) fn push(&mut self, text: String) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.texts.push_back(trimmed.to_string());
    }

    /// Whether anything is waiting. The surface asks before it reserves rows for
    /// the strip, and before it spends `Ctrl+C` on the queue instead of on the
    /// turn.
    pub(crate) fn is_empty(&self) -> bool {
        self.texts.is_empty()
    }

    /// How many messages are waiting: the rows the strip draws, not counting its
    /// header.
    pub(crate) fn len(&self) -> usize {
        self.texts.len()
    }

    /// Take the head off, for the `Enter` that steers it into the running turn.
    pub(crate) fn take_first(&mut self) -> Option<String> {
        self.texts.pop_front()
    }

    /// Drop the tail, which `Ctrl+C` does before it cancels anything: the reader
    /// takes back the last thing typed, the one they have just thought better of,
    /// and the message that is already on its way to the turn stays where it is.
    pub(crate) fn pop_last(&mut self) -> Option<String> {
        self.texts.pop_back()
    }

    /// Drop the message at `index`, and say which text went. `None` when the
    /// index is past the end, so a click on a row the queue no longer holds
    /// changes nothing.
    ///
    /// This is the click on a row of the strip, and it drops *that* message: the
    /// reader pointed at one message, so removing anything else would answer the
    /// press with a change they did not ask for. The index is the `Slot::Row(i)`
    /// the strip reported, which is why the two use the same numbering.
    pub(crate) fn remove(&mut self, index: usize) -> Option<String> {
        self.texts.remove(index)
    }

    /// The queued texts, head first, for the strip's rows.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &str> {
        self.texts.iter().map(String::as_str)
    }

    /// The strip: a header naming the two keys, then one row per queued text.
    ///
    /// Empty while the queue is empty — no header over an empty list, because a
    /// strip that promises buttons over nothing is a row of the page spent saying
    /// "nothing is queued". `hovered` is the slot under the pointer, and it
    /// changes a tone and never a cell: the tint is laid over the glyphs that were
    /// going to be drawn anyway, so a button cannot move under the pointer that is
    /// about to press it.
    pub(crate) fn strip(
        &self,
        width: u16,
        hovered: Option<Slot>,
        lang: Lang,
    ) -> Vec<Line<'static>> {
        self.layout(width, hovered, lang)
            .into_iter()
            .map(|drawn| drawn.line)
            .collect()
    }

    /// Where the press targets are, as `(slot, row, column, width)` counted from
    /// the first cell of the strip — the same `start,width` convention the rest of
    /// the surface uses for its rows.
    ///
    /// The row travels with the cells so the caller never has to know which line
    /// of the strip a slot is on: row 0 is the hint line and row 1 the first queued
    /// message, which is a number this module owns and would otherwise be told
    /// twice.
    ///
    /// Derived from the drawing rather than computed beside it: this is the
    /// layout of [`Queue::strip`] at the same width, read for the cells instead of
    /// the glyphs. A line the width cut short reports only what survived the cut,
    /// and a target with nothing left of it is not reported at all, so a press can
    /// never point at a cell the row does not have.
    pub(crate) fn slots(&self, width: u16, lang: Lang) -> Vec<(Slot, u16, u16, u16)> {
        self.layout(width, None, lang)
            .into_iter()
            .enumerate()
            .flat_map(|(row, drawn)| {
                let row = row as u16;
                drawn
                    .targets
                    .into_iter()
                    .map(move |(slot, column, wide)| (slot, row, column, wide))
            })
            .collect()
    }

    /// The strip as lines and as targets, in one walk.
    ///
    /// Both public halves of the geometry come from here, which is what keeps them
    /// from disagreeing. No columns means no strip: there is no cell to draw in
    /// and no cell to aim at, and a frame that hands the strip zero width is a
    /// frame with no room for it rather than an error.
    fn layout(&self, width: u16, hovered: Option<Slot>, lang: Lang) -> Vec<Drawn> {
        if self.is_empty() || width == 0 {
            return Vec::new();
        }
        let cells = usize::from(width);
        let mut out = Vec::with_capacity(self.len() + 1);
        out.push(compose(header(hovered, lang), cells));
        for (at, text) in self.iter().enumerate() {
            out.push(compose(row(at, text, hovered), cells));
        }
        out
    }
}

/// The reads the surface's tests make of a queue, and the drawing does not.
///
/// They are compiled only for tests on purpose: a method the surface never calls
/// is a method the binary would carry for nobody, and the byte it costs is easier
/// to explain than a `#[allow(dead_code)]` over the whole module.
#[cfg(test)]
impl Queue {
    /// The head of the queue: the message `Enter` steers, and the first row of
    /// the strip under its header.
    pub(crate) fn first(&self) -> Option<&str> {
        self.texts.front().map(String::as_str)
    }
}

/// One run of glyphs of a line, before the line is cut to the width.
///
/// The slot travels with the glyphs instead of being worked out again from the
/// finished line: a key renamed or a word added moves its button, and nothing
/// else has to be told where it went.
struct Piece {
    text: String,
    style: Style,
    slot: Option<Slot>,
}

impl Piece {
    fn new(text: impl Into<String>, style: Style, slot: Option<Slot>) -> Self {
        Piece {
            text: text.into(),
            style,
            slot,
        }
    }
}

/// A line as the strip draws it, and the targets its cells hold.
///
/// The header holds two of them, one per button, and a row holds one — which is
/// why the targets come back with the line rather than the line being measured a
/// second time by whoever needs the cells.
struct Drawn {
    line: Line<'static>,
    targets: Vec<(Slot, u16, u16)>,
}

/// Cut a line to `width` cells and report where its targets ended up.
///
/// The cut is counted in cells rather than characters. A two-cell glyph counted
/// as one would push the line past the edge it was given, and a glyph split down
/// the middle paints as a box, so the walk stops on a whole character and the
/// budget is spent on what fits. A line that did not fit ends in `…`, in the tone
/// of the piece the cut fell in, so a cut line is never mistaken for one that
/// happens to be short. Pieces past the cut are not drawn and their cell ranges
/// go with them; a piece the cut landed inside keeps the cells it was drawn on,
/// and the `…` that stands in for the rest belongs to the same target, so a
/// shortened button answers a press on everything it still shows.
fn compose(pieces: Vec<Piece>, width: usize) -> Drawn {
    let total: usize = pieces
        .iter()
        .map(|piece| UnicodeWidthStr::width(piece.text.as_str()))
        .sum();
    // One cell of a cut line goes to the ellipsis, so the cut announces itself.
    let room = if total > width {
        width.saturating_sub(1)
    } else {
        width
    };
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(pieces.len() + 1);
    let mut ranges: Vec<(Slot, usize, usize)> = Vec::with_capacity(pieces.len());
    let mut kept = 0usize;
    let mut cut: Option<(Style, Option<Slot>)> = None;
    for piece in pieces {
        if kept >= room {
            // Nothing of this piece is drawn. The ellipsis borrows its tone, so
            // the announcement carries the colour of what was withheld.
            cut.get_or_insert((piece.style, piece.slot));
            if total > width {
                break;
            }
            continue;
        }
        let mut text = String::new();
        let mut used = 0usize;
        for ch in piece.text.chars() {
            let cells = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + cells > room - kept {
                break;
            }
            used += cells;
            text.push(ch);
        }
        if used < UnicodeWidthStr::width(piece.text.as_str()) {
            cut.get_or_insert((piece.style, piece.slot));
        }
        if text.is_empty() {
            continue;
        }
        if let Some(slot) = piece.slot {
            ranges.push((slot, kept, kept + used));
        }
        spans.push(Span::styled(text, piece.style));
        kept += used;
    }
    if let Some((style, slot)) = cut {
        // The ellipsis stands in for the glyphs that were withheld, so it belongs
        // to the target they belonged to: a press on `…` is a press on the button
        // whose label ran past the edge, and a cut row stays one whole target
        // instead of a clickable prefix with a dead cell at its end.
        if let Some(slot) = slot {
            ranges.push((slot, kept, kept + 1));
        }
        spans.push(Span::styled("…", style));
    }
    // A button is a key and the words beside it, drawn as two pieces: their two
    // ranges are one target, from the left edge of one to the right edge of the
    // other.
    let mut targets: Vec<(Slot, u16, u16)> = Vec::new();
    for (slot, start, end) in ranges {
        if end <= start {
            continue;
        }
        match targets.iter_mut().find(|(seen, _, _)| *seen == slot) {
            Some(target) => {
                let left = usize::from(target.1).min(start);
                let right = (usize::from(target.1) + usize::from(target.2)).max(end);
                target.1 = left as u16;
                target.2 = (right - left) as u16;
            }
            None => targets.push((slot, start as u16, (end - start) as u16)),
        }
    }
    Drawn {
        line: Line::from(spans),
        targets,
    }
}

/// The strip's first line: what the queue is, and the two keys that spend it.
///
/// `» Queued — Enter chèn ngay · Ctrl+C huỷ tin cuối`. The `»` and both separators
/// are the sentence and carry no slot, so a press on them is a press on nothing.
/// Each button is its key and the words that say what the key does, in one target:
/// pointing at the words is pointing at the button, exactly as the docks' feet
/// behave.
fn header(hovered: Option<Slot>, lang: Lang) -> Vec<Piece> {
    let quiet = Style::default().fg(NOTE.color());
    let keyed = Style::default()
        .fg(CYAN.color())
        .add_modifier(Modifier::BOLD);
    let (steer_key, steer_words) = tones(Slot::Steer, hovered, keyed, quiet);
    let (drop_key, drop_words) = tones(Slot::Drop, hovered, keyed, quiet);
    vec![
        Piece::new("»", Style::default().fg(PROMPT.color()), None),
        Piece::new(" Queued", Style::default().fg(ASSIST_TEXT.color()), None),
        Piece::new(" — ", quiet, None),
        Piece::new("Enter", steer_key, Some(Slot::Steer)),
        Piece::new(lang::queue::STEER.of(lang), steer_words, Some(Slot::Steer)),
        Piece::new(" · ", quiet, None),
        Piece::new("Ctrl+C", drop_key, Some(Slot::Drop)),
        Piece::new(lang::queue::DROP.of(lang), drop_words, Some(Slot::Drop)),
    ]
}

/// The two tones a button is drawn in: the accent on the glyphs that name the key
/// and the quiet grey on the words that say what it does — or, under the pointer,
/// the accent and the tint every click target in the surface takes, which is how
/// the docks' feet answer a hover too.
fn tones(slot: Slot, hovered: Option<Slot>, keyed: Style, quiet: Style) -> (Style, Style) {
    if hovered == Some(slot) {
        (mouse::hover_accent(), mouse::hover_style())
    } else {
        (keyed, quiet)
    }
}

/// One queued text as the strip draws it: `> text`, with the marker quiet so the
/// words are what the eye lands on.
///
/// The whole row is the target, marker included: a press anywhere on a queued
/// message drops it, and a row is too short to ask a reader to hit the two cells
/// of its marker.
fn row(at: usize, text: &str, hovered: Option<Slot>) -> Vec<Piece> {
    let (mark, body) = if hovered == Some(Slot::Row(at)) {
        (mouse::hover_accent(), mouse::hover_style())
    } else {
        (
            Style::default().fg(NOTE.color()),
            Style::default().fg(USER_TEXT.color()),
        )
    };
    vec![
        Piece::new("> ", mark, Some(Slot::Row(at))),
        Piece::new(text, body, Some(Slot::Row(at))),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    /// A queue holding `texts`, in the order they were typed.
    fn queued(texts: &[&str]) -> Queue {
        let mut queue = Queue::default();
        for text in texts {
            queue.push((*text).to_string());
        }
        queue
    }

    /// The glyphs of a row, its spans laid end to end as the frame paints them.
    fn shown(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// The cells of a row from `column` for `width`, counted in display columns:
    /// what the pointer would be looking at.
    fn cells(line: &Line<'_>, column: u16, width: u16) -> String {
        let mut out = String::new();
        let mut at = 0u16;
        for span in &line.spans {
            for ch in span.content.chars() {
                let wide = UnicodeWidthChar::width(ch).unwrap_or(0) as u16;
                if at >= column && at + wide <= column + width {
                    out.push(ch);
                }
                at += wide;
            }
        }
        out
    }

    /// The tone of the span a cell belongs to.
    fn tone(line: &Line<'_>, column: u16) -> Style {
        let mut at = 0u16;
        for span in &line.spans {
            let wide = UnicodeWidthStr::width(span.content.as_ref()) as u16;
            if column >= at && column < at + wide {
                return span.style;
            }
            at += wide;
        }
        Style::default()
    }

    /// Where a row's one background run starts and how wide it is.
    fn tinted(line: &Line<'_>, color: Color) -> (u16, u16) {
        let mut at = 0u16;
        let mut start = None;
        let mut count = 0u16;
        for span in &line.spans {
            let wide = UnicodeWidthStr::width(span.content.as_ref()) as u16;
            if span.style.bg == Some(color) {
                start.get_or_insert(at);
                count += wide;
            }
            at += wide;
        }
        (start.unwrap_or(at), count)
    }

    /// What a row still carries once its marker and the ellipsis of a cut are
    /// taken off — the part of a queued message a reader can still read. The
    /// marker itself can be cut at a very narrow width, which is why the `>` and
    /// the space after it are stripped separately.
    fn carried(row: &str) -> &str {
        let rest = row
            .strip_prefix("> ")
            .or_else(|| row.strip_prefix('>'))
            .unwrap_or(row);
        rest.trim_end_matches('…')
    }

    /// The target on `slot`, or a failure naming what was asked for.
    fn target(slots: &[(Slot, u16, u16, u16)], slot: Slot) -> (Slot, u16, u16, u16) {
        *slots
            .iter()
            .find(|(seen, _, _, _)| *seen == slot)
            .unwrap_or_else(|| panic!("no target on {slot:?} in {slots:?}"))
    }

    /// Whether a column of `row` is inside any target at all.
    fn aimed(slots: &[(Slot, u16, u16, u16)], row: u16, column: u16) -> bool {
        slots
            .iter()
            .any(|(_, at, start, width)| *at == row && column >= *start && column < start + width)
    }

    /// An empty queue draws nothing at all: no header promising buttons that would
    /// steer nothing, and no target for a press to land on. The strip is the
    /// queue's own statement, so it takes no rows of the page while the queue holds
    /// nothing — an empty strip is a `Vec` with no lines in it, not one blank line.
    #[test]
    fn an_empty_queue_has_no_strip_and_no_targets() {
        let queue = Queue::default();
        assert!(queue.is_empty(), "a fresh queue holds nothing");
        assert_eq!(queue.len(), 0);
        assert_eq!(
            Queue::default().len(),
            0,
            "and neither does a defaulted one"
        );

        assert!(
            queue.strip(80, None, Lang::Vi).is_empty(),
            "no header over nothing: {:?}",
            queue.strip(80, None, Lang::Vi)
        );
        assert!(queue.slots(80, Lang::Vi).is_empty(), "and nothing to press");
        assert!(
            queue.strip(0, Some(Slot::Steer), Lang::Vi).is_empty(),
            "an empty queue is empty even under the pointer"
        );
    }

    /// `push` is the composer's `Enter`: a stray press of it produces a blank
    /// line, and a blank line would take a row of the strip and then steer nothing
    /// into the turn. Whitespace is not a message either, and what is kept is
    /// trimmed, because the spaces at either end of a pasted sentence are not
    /// something the turn needs to see.
    #[test]
    fn push_ignores_a_blank_line_and_trims_what_it_keeps() {
        let mut queue = Queue::default();
        queue.push(String::new());
        queue.push("   ".to_string());
        queue.push("\t\n ".to_string());
        assert!(queue.is_empty(), "a stray Enter queues nothing");
        assert_eq!(queue.len(), 0, "and takes no row of the strip");
        assert!(
            queue.strip(80, None, Lang::Vi).is_empty(),
            "the strip stays away"
        );

        queue.push("  explain the diff  ".to_string());
        queue.push("\n".to_string());
        assert_eq!(queue.len(), 1, "the blank line after it is not a message");
        assert_eq!(
            queue.first(),
            Some("explain the diff"),
            "what is kept is trimmed at both ends"
        );
    }

    /// The queue is a FIFO. A reader types three things while a turn runs and they
    /// reach the turn in the order they were typed, so `iter` walks from the head
    /// and `take_first` hands out exactly the message the strip leads with — the
    /// row the reader clicked `Enter chèn ngay` for.
    #[test]
    fn the_queue_hands_out_its_texts_in_the_order_they_were_typed() {
        let mut queue = queued(&["one", "two", "three"]);
        assert_eq!(
            queue.iter().collect::<Vec<_>>(),
            vec!["one", "two", "three"],
            "head first, in the order they were typed"
        );
        assert_eq!(queue.first(), Some("one"), "the strip's first row");
        assert_eq!(queue.len(), 3);

        assert_eq!(queue.take_first(), Some("one".to_string()));
        assert_eq!(queue.first(), Some("two"), "the head moves up behind it");
        assert_eq!(queue.len(), 2, "and the queue is one shorter");
        assert_eq!(queue.take_first(), Some("two".to_string()));
        assert_eq!(queue.take_first(), Some("three".to_string()));
        assert_eq!(
            queue.take_first(),
            None,
            "a spent queue steers nothing and says so"
        );
        assert!(queue.is_empty(), "and the strip has nothing left to draw");
    }

    /// `Ctrl+C` spends the tail, not the head: the reader takes back the last thing
    /// typed — the one they have just thought better of — while the message they
    /// typed first stays where `Enter` will find it. Taking the head here would
    /// spend the message they most wanted sent.
    #[test]
    fn pop_last_drops_the_tail_and_leaves_the_head_alone() {
        let mut queue = queued(&["keep me", "and me", "drop me"]);
        assert_eq!(queue.pop_last(), Some("drop me".to_string()));
        assert_eq!(queue.first(), Some("keep me"), "the head never moves");
        assert_eq!(
            queue.iter().collect::<Vec<_>>(),
            vec!["keep me", "and me"],
            "the tail is what went"
        );
        assert_eq!(queue.pop_last(), Some("and me".to_string()));
        assert_eq!(queue.take_first(), Some("keep me".to_string()));
        assert_eq!(queue.pop_last(), None, "an empty queue has no tail");
    }

    /// A press on a row drops that row's message and nothing else. The reader
    /// pointed at one line of the strip, so the two messages around it keep their
    /// order and their place: the index is the `Slot::Row(i)` the strip reported,
    /// and an index the queue no longer holds changes nothing at all, which is the
    /// answer a click on a stale row deserves.
    #[test]
    fn remove_drops_the_message_it_names_and_leaves_the_others_in_order() {
        let mut queue = queued(&["first", "second", "third"]);
        assert_eq!(
            queue.remove(1),
            Some("second".to_string()),
            "the middle went"
        );
        assert_eq!(
            queue.iter().collect::<Vec<_>>(),
            vec!["first", "third"],
            "the two around it keep their order"
        );
        assert_eq!(queue.len(), 2, "and the queue is one shorter");
        assert_eq!(queue.first(), Some("first"), "the head did not move");

        assert_eq!(
            queue.remove(5),
            None,
            "an index past the end changes nothing"
        );
        assert_eq!(queue.remove(2), None, "nor does one just past it");
        assert_eq!(
            queue.iter().collect::<Vec<_>>(),
            vec!["first", "third"],
            "the queue is exactly as it was"
        );

        assert_eq!(
            queue.remove(0),
            Some("first".to_string()),
            "the head can go too"
        );
        assert_eq!(
            queue.remove(0),
            Some("third".to_string()),
            "and then the last"
        );
        assert!(queue.is_empty(), "an emptied queue holds nothing");
        assert_eq!(queue.remove(0), None, "and has no row left to press");
    }

    /// The first line says what the queue is and names both keys, and each phrase
    /// is a target: `slots` reports the cells the button's own glyphs occupy, so a
    /// press on the words beside a key is the press on that key. Both buttons are on
    /// row 0 — the hint line — because that is the line they are drawn on. The `»`,
    /// the dash and the dot between the buttons belong to the sentence and are not
    /// targets.
    #[test]
    fn the_first_line_names_both_buttons_and_slots_points_at_them() {
        let queue = queued(&["one"]);
        let drawn = queue.strip(80, None, Lang::Vi);
        assert_eq!(
            shown(&drawn[0]),
            "» Queued — Enter chèn ngay · Ctrl+C huỷ tin cuối",
            "the strip's one sentence, exactly as a reader sees it"
        );

        let slots = queue.slots(80, Lang::Vi);
        let (_, steer_row, steer_at, steer_wide) = target(&slots, Slot::Steer);
        let (_, drop_row, drop_at, drop_wide) = target(&slots, Slot::Drop);
        assert_eq!(steer_row, 0, "the hint is row 0 of the strip");
        assert_eq!(drop_row, 0, "and both of its buttons are on it");
        assert_eq!(
            cells(&drawn[steer_row as usize], steer_at, steer_wide),
            "Enter chèn ngay",
            "the press covers the key and the words that say what it does"
        );
        assert_eq!(
            cells(&drawn[drop_row as usize], drop_at, drop_wide),
            "Ctrl+C huỷ tin cuối",
            "and the second button is its own key and words"
        );

        // Nothing of the sentence around them answers a press: not the marker in
        // the first column, not the dash after the strip's name, not the space
        // either side of the dot between the two buttons.
        assert_eq!(cells(&drawn[0], 0, 1), "»", "the marker leads the line");
        for column in [0u16, 9, steer_at - 1, steer_at + steer_wide, drop_at - 1] {
            assert!(
                !aimed(&slots, 0, column),
                "column {column} is part of the sentence, not a button"
            );
        }
    }

    /// One row per queued message under the header, in the order they were typed,
    /// and row `i` of the strip is `Slot::Row(i)`: a press on it can say which
    /// message to drop without counting rows again, and the target is the whole row
    /// — marker included, because a row is too short to ask for the two cells of
    /// its `>`.
    #[test]
    fn each_queued_message_gets_a_row_of_its_own_in_order() {
        let queue = queued(&["first", "second", "third"]);
        let drawn = queue.strip(80, None, Lang::Vi);
        assert_eq!(drawn.len(), 4, "the header and one row per message");
        assert_eq!(shown(&drawn[1]), "> first");
        assert_eq!(shown(&drawn[2]), "> second");
        assert_eq!(shown(&drawn[3]), "> third");

        let slots = queue.slots(80, Lang::Vi);
        assert_eq!(slots.len(), 5, "two buttons and three rows: {slots:?}");
        for (row, line) in drawn.iter().enumerate().skip(1) {
            let index = row - 1;
            let (_, reported, column, width) = target(&slots, Slot::Row(index));
            assert_eq!(
                usize::from(reported),
                row,
                "message {index} is reported on the row it was drawn on"
            );
            assert_ne!(reported, 0, "and never on the hint line");
            assert_eq!(column, 0, "a row starts at the first cell of the strip");
            assert_eq!(
                cells(line, column, width),
                shown(line),
                "row {index} answers a press across all of itself"
            );
        }
    }

    /// A message longer than the strip is cut, not wrapped. The strip is a fixed
    /// number of rows above the composer, so a long queued message must not push
    /// the composer down the page; it ends in `…` instead, so a cut line is never
    /// mistaken for one that happens to be short. The target is the drawn row, so a
    /// press on the last cell of it drops the message rather than missing it.
    #[test]
    fn a_long_message_is_cut_to_the_width_and_stays_one_row() {
        let long = "x".repeat(200);
        let queue = queued(&[long.as_str()]);
        let drawn = queue.strip(40, None, Lang::Vi);
        assert_eq!(drawn.len(), 2, "still one row for the message");
        let row = shown(&drawn[1]);
        assert!(
            UnicodeWidthStr::width(row.as_str()) <= 40,
            "{row:?} is wider than the strip"
        );
        assert!(row.ends_with('…'), "the cut announces itself: {row:?}");
        assert!(row.starts_with("> "), "and keeps its marker: {row:?}");

        let (_, row_of, column, width) = target(&queue.slots(40, Lang::Vi), Slot::Row(0));
        assert_eq!(row_of, 1, "the first message sits on row 1, under the hint");
        assert_eq!(column, 0, "the row starts at the first cell");
        assert_eq!(
            usize::from(width),
            UnicodeWidthStr::width(row.as_str()),
            "the target is the row that was drawn, not the message that was typed"
        );
    }

    /// The cut is counted in cells, not characters. A two-cell glyph counted as one
    /// would push the row past the edge it was given, and half of it would paint as
    /// a box, so the walk stops on a whole character: every width leaves a prefix of
    /// the message behind, never a broken glyph.
    #[test]
    fn a_row_of_two_cell_characters_is_cut_without_overflowing() {
        let wide = "日本語のテキストをここに書きます";
        let queue = queued(&[wide]);
        for width in 1..=24u16 {
            let drawn = queue.strip(width, None, Lang::Vi);
            assert_eq!(drawn.len(), 2, "at {width}: the message keeps its row");
            let row = shown(&drawn[1]);
            assert!(
                UnicodeWidthStr::width(row.as_str()) <= usize::from(width),
                "at {width}: {row:?} is wider than the strip"
            );
            let kept = carried(&row);
            assert!(
                wide.starts_with(kept),
                "at {width}: {kept:?} is not a whole-character prefix of the message"
            );
        }
    }

    /// A hovered slot takes the tint every click target in the surface takes, over
    /// exactly the cells its target names — not one column of the sentence beside
    /// it. The glyphs stay where they were, only their tone changes: a button that
    /// moved under the pointer would answer the next press somewhere else.
    #[test]
    fn hovering_a_slot_tints_the_cells_it_covers_and_nothing_else() {
        let queue = queued(&["one"]);
        let plain = queue.strip(80, None, Lang::Vi);
        let slots = queue.slots(80, Lang::Vi);
        let tint = mouse::hover_style().bg.expect("the tint has a background");

        let (_, steer_row, steer_at, steer_wide) = target(&slots, Slot::Steer);
        assert_eq!(steer_row, 0, "the hint is the row the buttons are on");
        let lit = queue.strip(80, Some(Slot::Steer), Lang::Vi);
        assert_eq!(
            shown(&lit[0]),
            shown(&plain[0]),
            "the same glyphs, in the same cells"
        );
        assert_eq!(
            tinted(&lit[0], tint),
            (steer_at, steer_wide),
            "the tint covers the button and stops at its edge"
        );
        assert_eq!(
            tinted(&plain[0], tint).1,
            0,
            "and nothing is tinted until something is pointed at"
        );
        assert_eq!(
            tone(&lit[0], steer_at).fg,
            mouse::hover_accent().fg,
            "the glyphs that name the key keep the accent under the pointer"
        );

        let (_, row_at_row, row_at, row_wide) = target(&slots, Slot::Row(0));
        assert_eq!(row_at_row, 1, "the first message is the second row");
        let lit = queue.strip(80, Some(Slot::Row(0)), Lang::Vi);
        assert_eq!(shown(&lit[1]), shown(&plain[1]), "the row has not moved");
        assert_eq!(
            tinted(&lit[row_at_row as usize], tint),
            (row_at, row_wide),
            "the whole row is the target, marker included"
        );
        assert_eq!(
            tinted(&lit[0], tint).1,
            0,
            "and hovering a row leaves the header alone"
        );
        assert_eq!(
            tone(&lit[row_at_row as usize], row_at).fg,
            mouse::hover_accent().fg,
            "the marker is the glyph that names the row under the pointer"
        );
    }

    /// A strip can be handed no columns or one, because a terminal can be that
    /// narrow, and neither may panic or draw past the edge it was given. At no
    /// width does a target point at a column the row does not have; at the width
    /// the sentence needs, both buttons are whole targets again.
    #[test]
    fn a_narrow_strip_draws_inside_its_width_and_aims_nowhere_outside_it() {
        let queue = queued(&["first", "a message far longer than the strip", "third"]);
        assert!(
            queue.strip(0, None, Lang::Vi).is_empty(),
            "no column, no strip"
        );
        assert!(
            queue.slots(0, Lang::Vi).is_empty(),
            "and nothing to press in it"
        );

        for width in 0..=60u16 {
            let drawn = queue.strip(width, None, Lang::Vi);
            for line in &drawn {
                let used = UnicodeWidthStr::width(shown(line).as_str());
                assert!(
                    used <= usize::from(width),
                    "at {width}: {used} cells drawn from {:?}",
                    shown(line)
                );
            }
            for (slot, row, column, wide) in queue.slots(width, Lang::Vi) {
                assert!(
                    usize::from(row) < drawn.len(),
                    "at {width}: {slot:?} points at row {row}, which the strip does not draw"
                );
                assert!(
                    column + wide <= width,
                    "at {width}: {slot:?} points at cells {column}..{} the row lacks",
                    column + wide
                );
            }
        }

        assert_eq!(
            queue.slots(48, Lang::Vi).len(),
            queue.len() + 2,
            "the width the sentence needs holds both buttons and every row"
        );
    }
}
