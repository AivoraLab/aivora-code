//! Noticing a turn that stopped before the work was done, and nudging it on.
//!
//! A model can end a turn with the task half finished in ways that read as
//! finished: it asks the user a question, it ends on a command whose own status
//! was a failure, it writes a file and never runs it once. Nothing in the turn
//! loop used to object, so the answer sat there with the work still open.
//!
//! The check lives in this crate and not in a surface's driver because the turn
//! loop is what every surface shares: print mode, the line REPL and the full
//! screen get the same answer without three copies of it.
//!
//! A nudge is one more user turn carrying [`STALL_NUDGE`], and it is capped by
//! [`MAX_STALL_NUDGES`]. At the cap the run ends with the answer it has: that
//! cap is the whole difference between a nudge and a loop. A surface driver that
//! keeps a nudge loop of its own on top of this one spends the cap twice, so the
//! loop here is meant to be the only one.
//!
//! Two rules keep a turn that did its job from being nudged at all, because an
//! extra model call for finished work spends the user's tokens on nothing:
//!
//! * only a call that actually ran counts. A write the gate refused, or one a
//!   hook blocked, is a decision somebody already made — pushing the model past
//!   it would be worse than the early stop this module exists to fix;
//! * a write followed by "done" is a stall only when the request asked for the
//!   work to be checked ([`asks_for_verification`]), because a request to change
//!   something and stop was never a request to run anything.
//!
//! A third rule is not about the turn but about who is reading it. A question at
//! the end of an answer is a stall only when nobody can answer it: in a run
//! somebody is typing into, the model asking before it deletes a branch is the
//! turn working, and nudging it says the opposite. So the nudge is told which
//! kind of run it belongs to ([`StallNudge::with_interactive`]), and only the
//! question half of a turn's closing words is excused — a turn that gives up, or
//! changes a file and stops without checking it, is nudged in both kinds of run.

use aivora_gate::{classify_tool, ToolKind};

/// How many times one run is nudged on. Two: enough to pick up a turn that
/// stopped to ask and the one after it that stopped without checking, not enough
/// to keep a model in a loop it cannot leave.
pub const MAX_STALL_NUDGES: usize = 2;

/// The ceiling on what a caller may ask for. Four: a run that has been nudged
/// four times is not stalled any more, it is being kept alive by the budget, and
/// a caller asking for more than this is asking for a loop. The request is
/// clamped rather than obeyed, so no setting can turn this into one.
pub const MAX_STALL_NUDGES_CEILING: usize = 4;

/// What a nudged turn is started with: one user message saying what a turn that
/// stopped short left open, and that the decision belongs to the model.
///
/// Its words are the same for every surface, and they mean something different
/// in each: a run nobody is watching reads "take the decision that is still open
/// yourself" as the only way forward, while a run with a reader would rather be
/// asked. That is why a question does not earn this nudge in an interactive run
/// (see [`StallNudge::with_interactive`]) but does in a headless one: the text
/// can be shared, the decision to send it cannot.
pub const STALL_NUDGE: &str =
    "Continue: this turn ended with the task unfinished. Take the decision that is still \
    open yourself instead of asking for it, keep going, and finish the work. If you changed \
    files, run the command that proves they work and report what it actually printed. Stop \
    only when the task is done or every reasonable approach has been tried, and say what you \
    tried.";

/// One-word markers of a turn that left the decision to whoever is reading: an
/// offer of a choice, a question about how to proceed, a request for the missing
/// detail, a permission the model will not grant itself.
///
/// In a run driven from a script every one of these is a stall, and the nudge
/// exists to say nobody is coming. In a run with a reader they are the turn
/// asking the one question that has an answer.
const ASK_MARKERS: [&str; 13] = [
    "would you like me to",
    "should i ",
    "shall i ",
    "let me know",
    "please confirm",
    "please clarify",
    "need more information",
    "need more detail",
    "requires your approval",
    "needs your decision",
    "policy change",
    "up to you",
    "waiting for",
];

/// One-word markers of a turn that stopped because it could not go on: a
/// refusal, not a question.
///
/// These stay a stall in both kinds of run. A reader can answer "which crate did
/// you mean" in one line; nobody can answer "I cannot proceed" without knowing
/// what the model would have needed, and a nudge asking it to try is the only
/// reply that moves the work.
const GIVE_UP_MARKERS: [&str; 4] = [
    "i cannot proceed",
    "i can't proceed",
    "unable to proceed",
    "i cannot continue",
];

/// Words in a request that ask for the work to be checked afterwards. A request
/// without one is a request to change something and stop, which is exactly the
/// turn that must not be nudged: it was never asked to run anything.
///
/// The Vietnamese entries are what the same instruction looks like in the user's
/// own language, and each is matched as a whole word so `kiểm tra` cannot be
/// found inside a longer one.
const VERIFICATION_WORDS: [&str; 11] = [
    "test",
    "tests",
    "build",
    "run",
    "verify",
    "check",
    "lint",
    "chạy",
    "kiểm tra",
    "thử",
    "biên dịch",
];

/// Whether `request` asks for the work to be checked: a word that names running
/// something, anywhere in it.
pub fn asks_for_verification(request: &str) -> bool {
    let lowered = request.to_lowercase();
    VERIFICATION_WORDS
        .iter()
        .any(|word| contains_word(&lowered, word))
}

/// Whether `text` holds `word` as a word of its own: `run` is one in "run the
/// tests" and not one in "truncated", and `kiểm tra` is one in a Vietnamese
/// sentence because the space inside it is part of the word.
fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(index, _)| {
        let before = text[..index].chars().next_back();
        let after = text[index + word.len()..].chars().next();
        let joins = |character: char| character.is_alphanumeric() || character == '_';
        !before.is_some_and(joins) && !after.is_some_and(joins)
    })
}

/// One tool call of a turn, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallRecord {
    name: String,
    outcome: CallOutcome,
}

/// How a call ended, as far as a nudge is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallOutcome {
    /// Answered, and nothing in the answer says it failed.
    Passed,
    /// A command whose own status was not success, or one that ran out of time.
    Failed,
}

/// What one turn left behind, as far as the nudge cares: its final text and the
/// calls it actually ran, in call order.
///
/// A call that was refused, blocked or cut off never reaches this record: the
/// turn is judged on what it did, not on what it was not allowed to do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnSignals {
    text: String,
    calls: Vec<CallRecord>,
    /// The request the *run* was started with, not the nudge that may have
    /// replaced it: a nudge says "run the command that proves it works", and
    /// reading that back would make every turn look like it asked for a check.
    asked_for_verification: bool,
}

impl TurnSignals {
    /// Signals for a run started by `request`, with nothing observed yet.
    pub fn for_request(request: &str) -> Self {
        Self {
            asked_for_verification: asks_for_verification(request),
            ..Self::default()
        }
    }

    /// Signals for the turn after this one, in the same run.
    ///
    /// The request is not re-read, so a follow-up turn carries the flag of the
    /// request the run began with; a turn driven by [`STALL_NUDGE`] therefore
    /// cannot make itself look like a request for a check.
    pub fn next_turn(&self) -> Self {
        Self {
            asked_for_verification: self.asked_for_verification,
            ..Self::default()
        }
    }

    /// Note the text the turn ended with. The last call wins, which is what the
    /// surface shows.
    pub fn note_text(&mut self, text: &str) {
        self.text = text.to_string();
    }

    /// Note one call the turn actually ran, with what it answered.
    pub fn note_call(&mut self, name: &str, ok: bool, output: &str) {
        self.calls.push(CallRecord {
            name: name.to_string(),
            outcome: outcome_of_result(name, ok, output),
        });
    }

    /// Whether the final text asks whoever is reading something: a question at
    /// the end, or one of the ways a turn offers a choice instead of making it.
    ///
    /// Only the end of an answer is a question. A `?` in the middle of a
    /// sentence is prose — `is_ok?` is a name — and a turn that answered and
    /// then explained itself has asked nothing.
    pub fn asks_the_reader(&self) -> bool {
        let text = self.text.trim();
        if text.is_empty() {
            return false;
        }
        if text.ends_with('?') {
            return true;
        }
        let lowered = text.to_lowercase();
        ASK_MARKERS.iter().any(|marker| lowered.contains(marker))
    }

    /// Whether the final text is the turn saying it cannot go on.
    ///
    /// Kept apart from [`Self::asks_the_reader`] because the two are answered
    /// differently when somebody is reading: a question is a turn that worked,
    /// and a refusal is a turn that stopped.
    pub fn gives_up(&self) -> bool {
        let text = self.text.trim();
        if text.is_empty() {
            return false;
        }
        let lowered = text.to_lowercase();
        GIVE_UP_MARKERS
            .iter()
            .any(|marker| lowered.contains(marker))
    }

    /// Whether the final text leaves a decision to somebody else: a question, or
    /// the claim that it cannot go on.
    pub fn asks_or_gives_up(&self) -> bool {
        self.asks_the_reader() || self.gives_up()
    }

    /// Whether the last command the turn ran failed and nothing ran after it.
    ///
    /// A command that failed is the clearest sign of a turn that stopped on a
    /// problem rather than finishing: the failure is right there in the output
    /// the model read, and a turn that ends there has left the fix undone.
    pub fn last_command_failed(&self) -> bool {
        let Some(index) = self
            .calls
            .iter()
            .rposition(|call| is_verification_call(&call.name))
        else {
            return false;
        };
        self.calls[index].outcome == CallOutcome::Failed
    }

    /// Whether the last write the turn ran failed and nothing succeeded after it.
    pub fn last_write_failed(&self) -> bool {
        let Some(index) = self
            .calls
            .iter()
            .rposition(|call| is_write_tool(&call.name))
        else {
            return false;
        };
        // Only the last write counts: a failure the turn then fixed is a turn
        // that worked, and it is not worth another model call to say so.
        self.calls[index].outcome == CallOutcome::Failed
    }

    /// Whether the turn changed something on disk and then ran nothing that
    /// could show the change works: no command after the last write.
    pub fn wrote_without_verifying(&self) -> bool {
        let Some(last_write) = self
            .calls
            .iter()
            .rposition(|call| is_write_tool(&call.name))
        else {
            return false;
        };
        match self
            .calls
            .iter()
            .rposition(|call| is_verification_call(&call.name))
        {
            Some(last_check) => last_check < last_write,
            None => true,
        }
    }

    /// Why this turn is worth one more, or `None` when it finished.
    ///
    /// The reasons are all signs of a turn that stopped with something open. The
    /// first is not, when `interactive`: a turn that ended by asking the reader
    /// something is a turn that ended where it should, because the answer it
    /// wants is one keystroke away and no model call can produce it. A turn that
    /// gives up is a stall in both kinds of run — nobody can answer a refusal —
    /// and so is the last reason, which also requires that the request asked for
    /// a check, so a turn told to write a file and stop is left alone.
    pub fn needs_another_turn(&self, interactive: bool) -> Option<&'static str> {
        if self.asks_the_reader() && !interactive {
            return Some("the turn asked the user something, and the run has to answer it itself");
        }
        if self.gives_up() {
            return Some("the turn said it could not go on, and left the work where it stopped");
        }
        if self.last_command_failed() {
            return Some("the turn's last command exited non-zero, and nothing ran after it");
        }
        if self.last_write_failed() {
            return Some("the turn's last write failed, and nothing was written after it");
        }
        if self.asked_for_verification && self.wrote_without_verifying() {
            return Some(
                "the request asked for a check, and no command has run since the last write",
            );
        }
        None
    }
}

/// How one tool result reads: a command's own status is the truth for `shell`,
/// and everything else has to be taken at its `ok`.
fn outcome_of_result(name: &str, ok: bool, output: &str) -> CallOutcome {
    if is_verification_call(name) {
        if shell_timed_out(output) {
            return CallOutcome::Failed;
        }
        if let Some(code) = shell_exit_code(output) {
            return if code == 0 {
                CallOutcome::Passed
            } else {
                CallOutcome::Failed
            };
        }
    }
    if ok {
        CallOutcome::Passed
    } else {
        CallOutcome::Failed
    }
}

/// The status a `shell` result ends with, when it carries one.
fn shell_exit_code(output: &str) -> Option<i32> {
    let tail = output.trim_end();
    let start = tail.rfind("[exit ")?;
    let rest = tail[start + "[exit ".len()..].strip_suffix(']')?;
    rest.trim().parse().ok()
}

/// Whether a `shell` result is the notice a command that outlived its timeout
/// leaves behind. Such a command is still running, which is not a check that
/// passed.
fn shell_timed_out(output: &str) -> bool {
    output.trim_start().starts_with("[timeout after ")
}

/// Whether a call changes something on disk. The gate's classification is used
/// rather than a list here, so an alias or a tool added later is judged the same
/// way the gate judges it.
fn is_write_tool(name: &str) -> bool {
    matches!(
        classify_tool(name),
        ToolKind::Write | ToolKind::Delete | ToolKind::Move
    )
}

/// Whether a call can show that a change works. `shell` is the only tool that
/// runs a command, so it is the only verification a turn has.
fn is_verification_call(name: &str) -> bool {
    matches!(classify_tool(name), ToolKind::Bash)
}

/// The nudge budget of one run, why the last nudge was spent, and whether the run
/// has somebody reading it.
#[derive(Debug)]
pub struct StallNudge {
    /// How many nudges this run may spend at all.
    max: usize,
    used: usize,
    reason: Option<&'static str>,
    /// Whether a person is reading this run as it goes and can type back, which
    /// is what makes a question at the end of a turn an answer rather than a
    /// stop. False by default: a caller that says nothing gets the behaviour a
    /// run nobody is watching needs, because a nudge spent on a finished
    /// interactive turn costs a model call, while a nudge withheld from a
    /// headless one leaves the work unfinished for good.
    interactive: bool,
}

impl StallNudge {
    /// A budget of `max` nudges, at most [`MAX_STALL_NUDGES_CEILING`]. Zero turns
    /// the mechanism off, which is what a surface that would rather end a turn
    /// where the model ended it passes.
    pub fn new(max: usize) -> Self {
        Self {
            max: max.min(MAX_STALL_NUDGES_CEILING),
            used: 0,
            reason: None,
            interactive: false,
        }
    }

    /// Say whether this run has a reader, for the one rule that depends on it: a
    /// turn that ends by asking the reader is not nudged.
    pub fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// Whether this run has somebody reading it.
    pub fn interactive(&self) -> bool {
        self.interactive
    }

    /// The message for the next turn, or `None` when this run is done.
    ///
    /// Only an ordinarily finished turn is worth continuing; the caller checks
    /// that before asking, so a failed, cancelled or capped turn never spends a
    /// nudge.
    pub fn next_message(&mut self, signals: &TurnSignals) -> Option<&'static str> {
        self.reason = None;
        if self.used >= self.max {
            return None;
        }
        let reason = signals.needs_another_turn(self.interactive)?;
        self.used += 1;
        self.reason = Some(reason);
        Some(STALL_NUDGE)
    }

    /// Why the run is continuing, for the notice a surface shows.
    pub fn reason(&self) -> &'static str {
        self.reason.unwrap_or("")
    }

    /// How many nudges this run has spent.
    pub fn used(&self) -> usize {
        self.used
    }

    /// How many nudges this run may spend.
    pub fn max(&self) -> usize {
        self.max
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A turn that ends by asking, with one call that ran.
    fn asking_turn() -> TurnSignals {
        let mut signals = TurnSignals::for_request("add the flag");
        signals.note_call("read_file", true, "the file");
        signals.note_text("Would you like me to run the tests?");
        signals
    }

    /// A turn that changed a file and ran the command that proves it.
    fn verified_turn() -> TurnSignals {
        let mut signals = TurnSignals::for_request("add the flag and run the tests");
        signals.note_call("write_file", true, "wrote 12 bytes to src/lib.rs");
        signals.note_call("shell", true, "test result: ok\n[exit 0]\n");
        signals.note_text("Added the flag; `cargo test` printed 'test result: ok'.");
        signals
    }

    #[test]
    fn a_turn_that_asked_a_question_is_nudged_once() {
        let signals = asking_turn();
        assert!(signals.asks_or_gives_up());
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        assert_eq!(nudge.used(), 0, "nothing is spent before the turn ends");
        assert_eq!(nudge.next_message(&signals), Some(STALL_NUDGE));
        assert_eq!(nudge.used(), 1);
        assert!(nudge.reason().contains("asked the user"));
    }

    #[test]
    fn the_nudge_budget_ends_the_run_instead_of_looping() {
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        // A model that stalls every single time: the run still ends.
        let mut spent = 0;
        for _ in 0..10 {
            if nudge.next_message(&asking_turn()).is_none() {
                break;
            }
            spent += 1;
        }
        assert_eq!(spent, MAX_STALL_NUDGES, "the cap is the cap");
        assert!(
            nudge.next_message(&asking_turn()).is_none(),
            "past the cap the run keeps the answer it has"
        );
        assert_eq!(nudge.used(), MAX_STALL_NUDGES);

        // One counter for one run: a turn that stopped for another reason does
        // not get its own budget.
        let mut failed = TurnSignals::for_request("run the tests");
        failed.note_call(
            "shell",
            true,
            "error[E0308]
[exit 101]
",
        );
        failed.note_text("The build printed an error.");
        assert!(
            failed.needs_another_turn(false).is_some(),
            "the reason is real"
        );
        assert!(
            nudge.next_message(&failed).is_none(),
            "and the budget is still spent"
        );
    }

    #[test]
    fn a_turn_that_finished_normally_is_not_nudged() {
        let signals = verified_turn();
        assert!(!signals.asks_or_gives_up());
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        assert!(nudge.next_message(&signals).is_none());
        assert_eq!(nudge.used(), 0, "a finished turn spends nothing");

        // A request that asked for nothing to be checked, satisfied by writing
        // a file and saying so, is a finished turn too.
        let mut quiet = TurnSignals::for_request("rename the module");
        quiet.note_call("edit_file", true, "patched");
        quiet.note_text("Renamed it.");
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES);
        assert!(nudge.next_message(&quiet).is_none());
        assert_eq!(nudge.used(), 0, "nothing was spent");
        assert_eq!(
            nudge.reason(),
            "",
            "no stale reason outlives a finished turn"
        );
    }

    #[test]
    fn the_phrases_that_hand_the_decision_back_are_recognised() {
        // Each of these is a turn that stopped to ask in its own words rather
        // than with a question mark, which is the half of the list a test on
        // `?` alone would never touch.
        for text in [
            "I cannot proceed without the schema dump.",
            "Applying that rule requires your approval.",
            "This needs your decision before I go on.",
            "Rewriting the module is a policy change.",
            "The next step is up to you.",
            "Waiting for your answer on the layout.",
            "Let me know which crate you meant.",
        ] {
            let mut signals = TurnSignals::for_request("go");
            signals.note_text(text);
            assert!(signals.asks_or_gives_up(), "{text}");
            assert_eq!(
                StallNudge::new(MAX_STALL_NUDGES).next_message(&signals),
                Some(STALL_NUDGE),
                "{text}"
            );
        }

        // A finished answer says none of them, whatever it quotes.
        let mut done = TurnSignals::for_request("go");
        done.note_text("Renamed `is_ok?` to `is_ok` and the tests pass.");
        assert!(!done.asks_or_gives_up());
    }

    #[test]
    fn a_question_mark_inside_the_answer_is_not_a_question_to_the_user() {
        // The turn ran the check it was asked for and answered: a `?` in the
        // middle of that is prose, and only the end of an answer is a question.
        let mut signals = TurnSignals::for_request("rename it and run the tests");
        signals.note_call("edit_file", true, "edited");
        signals.note_call(
            "shell",
            true,
            "test result: ok
[exit 0]
",
        );
        signals.note_text("Renamed `is_ok?` to `is_ok` and the tests pass.");
        assert!(StallNudge::new(MAX_STALL_NUDGES)
            .next_message(&signals)
            .is_none());
    }

    #[test]
    fn a_budget_of_zero_turns_the_mechanism_off() {
        let mut nudge = StallNudge::new(0);
        assert!(nudge.next_message(&asking_turn()).is_none());
        assert_eq!(nudge.used(), 0);
    }

    #[test]
    fn no_budget_a_caller_asks_for_can_make_this_a_loop() {
        let mut nudge = StallNudge::new(usize::MAX);
        assert_eq!(nudge.max(), MAX_STALL_NUDGES_CEILING);
        let mut spent = 0;
        while nudge.next_message(&asking_turn()).is_some() {
            spent += 1;
            assert!(spent <= MAX_STALL_NUDGES_CEILING, "the ceiling holds");
        }
        assert_eq!(spent, MAX_STALL_NUDGES_CEILING);
    }

    #[test]
    fn a_command_that_exited_non_zero_at_the_end_asks_for_another_turn() {
        let mut signals = TurnSignals::for_request("run the tests");
        signals.note_call("write_file", true, "wrote 4 bytes");
        signals.note_call(
            "shell",
            true,
            "error[E0308]: mismatched types\n[exit 101]\n",
        );
        signals.note_text("The build printed an error.");
        assert!(signals.last_command_failed());
        assert!(signals.needs_another_turn(false).is_some());

        // The same command, one that passed, is an answer.
        let mut passing = TurnSignals::for_request("run the tests");
        passing.note_call("write_file", true, "wrote 4 bytes");
        passing.note_call("shell", true, "test result: ok\n[exit 0]\n");
        passing.note_text("The tests pass.");
        assert!(passing.needs_another_turn(false).is_none());

        // A failure the turn then fixed is a turn that worked: no nudge.
        let mut fixed = TurnSignals::for_request("run the tests");
        fixed.note_call(
            "shell",
            true,
            "error[E0308]
[exit 101]
",
        );
        fixed.note_call(
            "shell",
            true,
            "test result: ok
[exit 0]
",
        );
        fixed.note_text("Fixed the type and the tests pass.");
        assert!(
            !fixed.last_command_failed(),
            "the last command is what counts"
        );
        assert!(fixed.needs_another_turn(false).is_none());
    }

    #[test]
    fn a_command_that_outlived_its_timeout_is_not_a_check_that_passed() {
        let mut signals = TurnSignals::for_request("run the tests");
        signals.note_call(
            "shell",
            true,
            "[timeout after 120s] the command is still running as job 3",
        );
        signals.note_text("Started the tests.");
        assert!(signals.last_command_failed());
    }

    #[test]
    fn a_write_and_stop_is_a_stall_only_when_the_request_asked_for_a_check() {
        let mut checked = TurnSignals::for_request("fix the parser and run the tests");
        checked.note_call("write_file", true, "wrote 9 bytes");
        checked.note_text("Fixed it.");
        assert!(checked.wrote_without_verifying());
        assert!(checked.needs_another_turn(false).is_some());

        let mut unchecked = TurnSignals::for_request("fix the parser");
        unchecked.note_call("write_file", true, "wrote 9 bytes");
        unchecked.note_text("Fixed it.");
        assert!(unchecked.wrote_without_verifying());
        assert!(
            unchecked.needs_another_turn(false).is_none(),
            "nothing asked for a command to run"
        );
    }

    #[test]
    fn a_write_that_failed_last_is_a_stall_until_something_is_written_after_it() {
        let mut failed = TurnSignals::for_request("change the header");
        failed.note_call("write_file", false, "tool error: permission denied");
        failed.note_text("I could not write the file.");
        assert!(failed.last_write_failed());

        let mut fixed = TurnSignals::for_request("change the header");
        fixed.note_call("write_file", false, "tool error: permission denied");
        fixed.note_call("write_file", true, "wrote 20 bytes");
        fixed.note_text("Wrote it with the other tool.");
        assert!(!fixed.last_write_failed(), "the last write is what counts");
    }

    #[test]
    fn the_next_turn_keeps_the_request_that_started_the_run() {
        // The nudge names running a command; judging it would make every nudged
        // turn look like it had been asked for a check.
        let request = TurnSignals::for_request("tidy the comments");
        assert!(!request.asked_for_verification);
        let nudged = request.next_turn();
        assert!(
            !nudged.asked_for_verification,
            "the nudge's own words are not the request"
        );
        assert!(!nudged.asks_or_gives_up(), "a fresh turn has no text yet");

        let asked = TurnSignals::for_request("change it and check it still builds");
        assert!(asked.next_turn().asked_for_verification);
    }

    #[test]
    fn verification_words_are_matched_as_words() {
        for request in [
            "run the tests",
            "please verify this",
            "check the output",
            "lint the crate",
            "chạy thử đi",
            "kiểm tra giúp tôi",
            "biên dịch lại nhé",
        ] {
            assert!(asks_for_verification(request), "{request}");
        }
        for request in [
            "rename the module",
            "truncated output please",
            "the sprint plan",
            "reading the file",
        ] {
            assert!(!asks_for_verification(request), "{request}");
        }
    }

    // -----------------------------------------------------------------
    // Who is reading the turn
    // -----------------------------------------------------------------

    #[test]
    fn a_question_to_a_reader_who_can_answer_it_is_not_a_stall() {
        // Somebody is at the keyboard: the turn ended by asking them the one
        // thing only they can answer, so it ended where it should.
        let signals = asking_turn();
        assert!(signals.asks_the_reader(), "there is a question in it");
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES).with_interactive(true);
        assert!(nudge.interactive());
        assert_eq!(nudge.next_message(&signals), None);
        assert_eq!(nudge.used(), 0, "a turn that asked spends nothing");
        assert_eq!(nudge.reason(), "", "and leaves no reason behind");

        // The same turn, in a run nobody is watching, is the stall the nudge
        // exists for: there is nobody to answer it, so the run must.
        let mut headless = StallNudge::new(MAX_STALL_NUDGES);
        assert!(!headless.interactive(), "the default is a deaf run");
        assert_eq!(headless.next_message(&signals), Some(STALL_NUDGE));
        assert_eq!(headless.used(), 1);
        assert!(headless.reason().contains("asked the user"));
    }

    #[test]
    fn an_interactive_turn_that_stopped_another_way_is_still_nudged() {
        // A reader does not excuse a turn that changed a file, was asked to run
        // the check, and stopped: nobody can answer that one, and the work is
        // open where the write left it.
        let mut signals = TurnSignals::for_request("fix the parser and run the tests");
        signals.note_call("write_file", true, "wrote 9 bytes");
        signals.note_text("Fixed it.");
        assert!(!signals.asks_the_reader(), "no question in it");
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES).with_interactive(true);
        assert_eq!(nudge.next_message(&signals), Some(STALL_NUDGE));
        assert!(nudge.reason().contains("asked for a check"));

        // A command that failed and nothing ran after it is the same: an answer
        // the model already has, and did not act on.
        let mut failed = TurnSignals::for_request("run the tests");
        failed.note_call("shell", false, "error[E0308]\n[exit 101]\n");
        failed.note_text("The build printed an error.");
        let mut nudge = StallNudge::new(MAX_STALL_NUDGES).with_interactive(true);
        assert_eq!(nudge.next_message(&failed), Some(STALL_NUDGE));
    }

    #[test]
    fn a_turn_that_gave_up_is_nudged_even_with_a_reader() {
        // A refusal is not a question: nobody can answer "I cannot proceed",
        // because it never said what it would have needed. So the reader does
        // not excuse it.
        for text in [
            "I cannot proceed without the schema dump.",
            "Unable to proceed: the file is gone.",
            "I cannot continue until the schema is restored.",
        ] {
            let mut signals = TurnSignals::for_request("finish it");
            signals.note_text(text);
            assert!(signals.gives_up(), "{text}");
            assert!(!signals.asks_the_reader(), "{text}");
            let mut nudge = StallNudge::new(MAX_STALL_NUDGES).with_interactive(true);
            assert_eq!(nudge.next_message(&signals), Some(STALL_NUDGE), "{text}");
        }
    }

    #[test]
    fn a_turn_that_offered_a_choice_is_a_question_to_a_reader() {
        // The offer of a choice, the request for a missing detail and the
        // permission the model will not grant itself are all the same thing in
        // an interactive run: the reader decides, and the run waits.
        for text in [
            "Would you like me to delete the branch?",
            "Let me know which crate you meant.",
            "This needs your decision before I go on.",
            "Applying that rule requires your approval.",
        ] {
            let mut signals = TurnSignals::for_request("go");
            signals.note_text(text);
            assert!(signals.asks_the_reader(), "{text}");
            let mut nudge = StallNudge::new(MAX_STALL_NUDGES).with_interactive(true);
            assert_eq!(nudge.next_message(&signals), None, "{text}");
            // And in a headless run the same words are still a stall.
            assert_eq!(
                StallNudge::new(MAX_STALL_NUDGES).next_message(&signals),
                Some(STALL_NUDGE),
                "{text}"
            );
        }
    }

    #[test]
    fn a_question_and_a_refusal_are_told_apart() {
        let mut asked = TurnSignals::for_request("go");
        asked.note_text("Would you like me to run the tests?");
        assert!(asked.asks_the_reader());
        assert!(!asked.gives_up());

        let mut refused = TurnSignals::for_request("go");
        refused.note_text("I cannot proceed: the schema dump is missing.");
        assert!(!refused.asks_the_reader());
        assert!(refused.gives_up());

        // Both are the old union, which is what a headless run is judged by.
        assert!(asked.asks_or_gives_up());
        assert!(refused.asks_or_gives_up());
    }
}
