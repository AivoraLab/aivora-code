//! The turn's cancel flag, and the one message a stopped operation carries.
//!
//! A read-only operation can still take a while — a directory tree, a diff of two
//! long files, a sort, a filter over a large document — so each one that can be
//! slow takes `Option<&AtomicBool>` as its last parameter: the flag the turn sets
//! when the user asks it to stop. An operation polls it as it goes and gives up
//! with [`CANCELLED`] when it is set.
//!
//! `None` means nobody asked, and is never cancelled: that is the shape a caller
//! uses when it has no turn behind it (a test, a one-off call), and it keeps the
//! flag out of the way of the ordinary path.
//!
//! The message is a fixed, short word on purpose. The tool prefixes it with its
//! own name, so what reaches the model is `{tool}: cancelled` — a fact, not an
//! explanation, and the same fact whatever was interrupted.

use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;

/// What a stopped operation says.
pub(crate) const CANCELLED: &str = "cancelled";

/// How many steps run between two polls, for the loops whose body is too small to
/// pay for a load on every step.
///
/// A relaxed load is a few nanoseconds, which a per-byte loop cannot afford and a
/// per-file one does not need; four thousand steps is short enough that a stopped
/// operation notices within a millisecond or two of work.
pub(crate) const STEPS_PER_POLL: usize = 4096;

/// Whether the flag is set. No flag means nobody asked.
pub(crate) fn stopped(flag: Option<&AtomicBool>) -> bool {
    flag.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

/// The error a stopped operation returns.
pub(crate) fn cancelled() -> anyhow::Error {
    anyhow::anyhow!("{CANCELLED}")
}

/// [`cancelled`] when the flag is set, `Ok` otherwise.
///
/// Call it where the work is coarse enough to afford a poll on every step: once
/// per directory entry, per record, per input chunk, per evaluation step.
pub(crate) fn check(flag: Option<&AtomicBool>) -> Result<()> {
    if stopped(flag) {
        return Err(cancelled());
    }
    Ok(())
}

/// A step counter that polls the flag every [`STEPS_PER_POLL`] steps.
///
/// For loops that walk a payload element by element, where the work per step is
/// smaller than a load is worth.
pub(crate) struct Poller<'a> {
    flag: Option<&'a AtomicBool>,
    left: usize,
}

impl<'a> Poller<'a> {
    /// A poller that counts down to its first poll.
    pub(crate) fn new(flag: Option<&'a AtomicBool>) -> Self {
        Self {
            flag,
            left: STEPS_PER_POLL,
        }
    }

    /// Count one step, and answer whether the operation has been asked to stop.
    pub(crate) fn step(&mut self) -> bool {
        self.left = self.left.saturating_sub(1);
        if self.left > 0 {
            return false;
        }
        self.left = STEPS_PER_POLL;
        stopped(self.flag)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> AtomicBool {
        AtomicBool::new(true)
    }

    #[test]
    fn no_flag_is_never_cancelled() {
        assert!(!stopped(None));
        assert!(check(None).is_ok());
        let mut poller = Poller::new(None);
        for _ in 0..(STEPS_PER_POLL * 3) {
            assert!(!poller.step(), "a missing flag cannot stop anything");
        }
    }

    #[test]
    fn a_set_flag_stops_and_says_so() {
        let flag = set();
        assert!(stopped(Some(&flag)));
        assert_eq!(check(Some(&flag)).unwrap_err().to_string(), "cancelled");
    }

    #[test]
    fn a_clear_flag_does_not_stop() {
        let flag = AtomicBool::new(false);
        assert!(!stopped(Some(&flag)));
        assert!(check(Some(&flag)).is_ok());
    }

    #[test]
    fn the_poller_polls_on_its_interval_and_not_before() {
        let flag = set();
        let mut poller = Poller::new(Some(&flag));
        for step in 1..STEPS_PER_POLL {
            assert!(!poller.step(), "step {step} polled too early");
        }
        assert!(poller.step(), "the poll on the interval has to notice");
    }
}
