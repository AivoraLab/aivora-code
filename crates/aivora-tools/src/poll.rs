//! How long the wait loop waits before it looks at a running command again.
//!
//! A `shell` call used to look every twenty milliseconds, always: a command that
//! printed its answer and exited straight away still cost the caller up to two of
//! those waits — one to notice the last chunk had arrived, one to notice the
//! process was gone — which is the larger part of the time an external command
//! takes to answer at all. The waits here start at a millisecond and stretch
//! towards the old twenty, and every look that finds output puts them back to a
//! millisecond, because a command that is talking is a command that is close to
//! finishing.
//!
//! The ceiling is what keeps a long, quiet command from costing a wake-up per
//! millisecond: a command that has said nothing for a few tens of milliseconds is
//! looked at exactly as often as it used to be, and the machine pays nothing new.
//! The first few looks are deliberately held at a millisecond — a command that runs
//! for a few tens of milliseconds and prints nothing is the common short case,
//! and stretching the wait under it would answer later, not sooner.

use std::time::Duration;

/// The first wait, and the one every arrival of output returns to.
const FIRST: Duration = Duration::from_millis(1);

/// The longest wait: the fixed interval this replaced, so a command that stays
/// quiet costs no more than it did before.
const CEILING: Duration = Duration::from_millis(20);

/// How many looks are made one millisecond apart before the wait stretches.
///
/// Eight looks is about eight milliseconds of a millisecond's attention, which
/// covers a shell that starts, prints and exits; past that the command is either
/// talking — and resets the wait — or busy, and deserves less attention.
const LOOKS_AT_FIRST: usize = 8;

/// The wait between two looks at a command that has not finished.
pub(crate) struct Poll {
    interval: Duration,
    quiet_looks: usize,
}

impl Poll {
    /// A poll fresh from the start of a `shell` call: a millisecond, and no quiet
    /// looks behind it.
    pub(crate) fn start() -> Self {
        Self {
            interval: FIRST,
            quiet_looks: 0,
        }
    }

    /// How long to wait before the next look.
    pub(crate) fn interval(&self) -> Duration {
        self.interval
    }

    /// Count a look that found nothing, and stretch the next wait.
    ///
    /// The first [`LOOKS_AT_FIRST`] looks are not stretched, and after them the
    /// wait doubles up to the ceiling: 1, 1, …, 1, 2, 4, 8, 16, 20, 20. Doubling
    /// keeps the loop at a handful of looks for a command that finishes in a few
    /// tens of milliseconds, while still reaching the ceiling after about forty
    /// milliseconds of silence — long before a long command could cost anything.
    pub(crate) fn quiet(&mut self) {
        self.quiet_looks = self.quiet_looks.saturating_add(1);
        if self.quiet_looks > LOOKS_AT_FIRST {
            self.interval = (self.interval * 2).min(CEILING);
        }
    }

    /// Output arrived, so the command is alive and near its end: look again in a
    /// millisecond.
    pub(crate) fn heard(&mut self) {
        self.interval = FIRST;
        self.quiet_looks = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh poll waits a millisecond, not the ceiling it replaced.
    #[test]
    fn the_first_wait_is_a_millisecond() {
        // Given a poll at the start of a call.
        let poll = Poll::start();

        // Then the first look comes a millisecond after the command is started.
        assert_eq!(poll.interval(), Duration::from_millis(1));
    }

    /// The first few looks stay a millisecond apart, so a command that runs for a
    /// few tens of milliseconds and prints nothing is not answered later.
    #[test]
    fn the_first_eight_quiet_looks_do_not_stretch_the_wait() {
        // Given a poll and a command saying nothing.
        let mut poll = Poll::start();

        // When eight looks find nothing.
        for _ in 0..LOOKS_AT_FIRST {
            poll.quiet();
        }

        // Then the wait is still a millisecond.
        assert_eq!(poll.interval(), Duration::from_millis(1));
    }

    /// Past those looks the wait doubles and stops at the ceiling the old fixed
    /// interval already was: 2, 4, 8, 16, 20, 20.
    #[test]
    fn a_quiet_command_is_looked_at_less_and_less_up_to_the_old_twenty_milliseconds() {
        // Given a poll whose first eight looks found nothing.
        let mut poll = Poll::start();
        for _ in 0..LOOKS_AT_FIRST {
            poll.quiet();
        }

        // When the silence goes on.
        let mut waits = Vec::new();
        for _ in 0..6 {
            poll.quiet();
            waits.push(poll.interval().as_millis());
        }

        // Then the waits double and stay at the ceiling.
        assert_eq!(waits, vec![2, 4, 8, 16, 20, 20]);
    }

    /// One chunk of output puts everything back: the next look is a millisecond
    /// away again, which is what makes a command that prints and exits answer
    /// quickly.
    #[test]
    fn output_puts_the_wait_back_to_a_millisecond() {
        // Given a poll that has stretched all the way to the ceiling.
        let mut poll = Poll::start();
        for _ in 0..20 {
            poll.quiet();
        }
        assert_eq!(poll.interval(), CEILING);

        // When a chunk of output arrives.
        poll.heard();

        // Then the next look is a millisecond away, and the count starts over.
        assert_eq!(poll.interval(), Duration::from_millis(1));
        for _ in 0..LOOKS_AT_FIRST {
            poll.quiet();
        }
        assert_eq!(poll.interval(), Duration::from_millis(1));
    }
}
