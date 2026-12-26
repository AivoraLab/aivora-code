//! Noticing a tool call that is going round in circles, and stopping it.
//!
//! A model that repeats one identical call gets the same answer every time, so a
//! run that keeps asking is not making progress. The counter here follows the
//! calls of one run by `(name, arguments, hash of the answer)` and answers three
//! things to the turn loop:
//!
//! * the **3rd** identical answer earns a hint, appended to that call's result;
//! * from the **5th** attempt on, the call is refused before it runs, with a short
//!   error naming what has repeated and asking for a different approach;
//! * the **8th** attempt ends the turn with [`StopReason::RepeatLoop`].
//!
//! Counting by the answer and not only by the call is what keeps honest work
//! alive: running `cargo test` before and after an edit is the same call with a
//! different result, and it is the second result the model came for. A successful
//! write resets the counter outright — the conversation moved, so a repeat after
//! it is a new question.
//!
//! A refused call still gets exactly one answer, so the pairing the next request
//! has to satisfy is never broken by this module.

use std::hash::{Hash, Hasher};

use aivora_gate::{classify_tool, ToolKind};
use aivora_protocol::StopReason;
use serde_json::Value;

/// The answer this module gives the turn loop for one call, before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Repeat {
    /// Let it run. The note for its result, when one is due, comes from
    /// [`RepeatCounter::note_result`]: a hint can only be written once the
    /// answer is known.
    Run,
    /// Do not run it: this exact call has already answered the same thing four
    /// times in a row.
    Blocked(String),
    /// Stop the turn: the model is stuck on one call and has had every chance to
    /// leave it.
    Stop(String),
}

/// The consecutive count that earns a hint.
pub const HINT_AT: usize = 3;
/// The attempt that is refused instead of run.
pub const BLOCK_AT: usize = 5;
/// The attempt that ends the turn.
pub const STOP_AT: usize = 8;

/// Tool names whose whole purpose is polling a job someone else is running.
///
/// `job_output` and `job_list` are that: a background command is read again
/// until it has moved on, and asking twice with the same id is the tool doing
/// its job. `job_stop` is not here — it ends a job, so repeating it means
/// something went wrong. The list also covers the spellings a project or an
/// extension adds, since only this build's own names are enumerated.
const POLLING_TOOLS: [&str; 10] = [
    "poll",
    "job_poll",
    "job_status",
    "job_result",
    "job_wait",
    "job_output",
    "job_list",
    "poll_job",
    "wait_for_job",
    "check_job",
];

/// Whether `name` is a job/poll tool: one whose whole purpose is asking whether
/// some other work has finished yet.
///
/// A name carrying `poll` says what it is, so the substring check catches the
/// spellings this list does not enumerate, and the list catches the ones that
/// do not contain it (`job_status`, `wait_for_job`, ...).
pub fn is_polling_tool(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    !name.is_empty() && (name.contains("poll") || POLLING_TOOLS.contains(&name.as_str()))
}

/// Whether a call changes a file. The gate's own classification is used, so a
/// tool added later is judged the way the gate judges it.
fn changes_files(name: &str) -> bool {
    matches!(
        classify_tool(name),
        ToolKind::Write | ToolKind::Delete | ToolKind::Move
    )
}

/// One call and the answer it gave.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Answered {
    name: String,
    arguments: Value,
    /// Hash of the output, so "the same answer" is compared without keeping the
    /// answer itself: a tool result can be sixteen kilobytes.
    hash: u64,
}

/// The streak one run has built, and what to do about it.
///
/// One counter belongs to one run: the turn loop resets it when a turn starts,
/// so a repeat is always a repeat *within* the work in hand, never across two
/// unrelated requests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RepeatCounter {
    /// The call the streak belongs to, with the hash of what it answered.
    last: Option<Answered>,
    /// How many times that call has run and answered the same thing in a row.
    streak: usize,
    /// How many further attempts of it were refused without running.
    blocked: usize,
}

impl RepeatCounter {
    /// A counter with no calls seen yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the running streak: a new run is a new attempt, and the model
    /// deserves a fresh three calls before it is told it is looping.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// What to do with `name`/`arguments`, before it runs.
    ///
    /// Only a call that has already answered the same thing four times in a row
    /// is ever refused: `streak` counts answers, and an answer given without the
    /// call running — malformed arguments, a name nothing offers, a refusal —
    /// counts like any other, because it is text the model received and can be
    /// stuck on. A poll tool is left alone entirely, and the one answer that is
    /// not counted here is this counter's own refusal, which counted its attempt
    /// on the way to making it.
    pub fn before(&mut self, name: &str, arguments: &Value) -> Repeat {
        if is_polling_tool(name) {
            // Polling is the tool doing its job, and it breaks the streak the way
            // any other call in between does.
            self.reset();
            return Repeat::Run;
        }
        if self.streak == 0 || !self.is_same_call(name, arguments) {
            return Repeat::Run;
        }
        // The attempt about to be made, counting the refused ones before it.
        let attempt = self.streak + self.blocked + 1;
        if attempt >= STOP_AT {
            return Repeat::Stop(stop_message(name, self.streak));
        }
        if attempt >= BLOCK_AT {
            self.blocked += 1;
            return Repeat::Blocked(block_message(name, self.streak));
        }
        Repeat::Run
    }

    /// Note one answer and hand back the hint to append when the streak has
    /// reached it.
    ///
    /// An answer, not only a run: a call the preflight answered without running —
    /// malformed arguments, an unknown name, a refusal — hands the model a text
    /// too, identical on every attempt, which is the same loop. Counting only
    /// executions is what let a model resend one schema-invalid call forever.
    ///
    /// "The same call" needs all three: the tool, its arguments as the model sent
    /// them, and the same answer. A different answer is the reason the model
    /// called it again, so it starts a new streak. A successful write is progress
    /// by definition and clears everything.
    pub fn note_result(
        &mut self,
        name: &str,
        arguments: &Value,
        ok: bool,
        output: &str,
    ) -> Option<String> {
        if is_polling_tool(name) {
            self.reset();
            return None;
        }
        if ok && changes_files(name) {
            // The conversation moved: a repeat after this is a new question, not
            // a model stuck on the same answer.
            self.reset();
            return None;
        }
        let hash = hash_of(output);
        let same = self.is_same_call(name, arguments) && self.last_hash() == Some(hash);
        if same {
            self.streak += 1;
        } else {
            self.streak = 1;
        }
        self.blocked = 0;
        self.last = Some(Answered {
            name: name.to_string(),
            arguments: arguments.clone(),
            hash,
        });
        (self.streak == HINT_AT).then(|| hint(name, self.streak))
    }

    /// How many identical answers in a row have been noted, for a caller that
    /// wants to report it.
    pub fn streak(&self) -> usize {
        self.streak
    }

    /// How many attempts refused without running, for the same reason.
    pub fn blocked(&self) -> usize {
        self.blocked
    }

    /// Whether `name`/`arguments` is the call the streak belongs to. The name is
    /// compared as the model sent it; the aliases the tool layer still answers to
    /// are separate spellings here, which can only make the counter miss a
    /// repeat, never invent one.
    fn is_same_call(&self, name: &str, arguments: &Value) -> bool {
        self.last
            .as_ref()
            .is_some_and(|last| last.name == name && last.arguments == *arguments)
    }

    fn last_hash(&self) -> Option<u64> {
        self.last.as_ref().map(|last| last.hash)
    }
}

/// The stop reason a turn ends with when this module stops it.
pub fn stop_reason() -> StopReason {
    StopReason::RepeatLoop
}

/// Hash of one tool answer. Only ever compared with another hash from the same
/// run, so the hasher's keys need to be stable within a process, not across one.
fn hash_of(output: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    output.hash(&mut hasher);
    hasher.finish()
}

/// The hint appended to a repeated call's result.
///
/// Short on purpose: it names what is repeating and says to change approach,
/// which is the whole message. Anything longer reads as a lecture and pushes
/// the call's real output out of view.
fn hint(name: &str, count: usize) -> String {
    format!(
        "repeat hint: this is the {} identical `{name}` call in a row, with the same \
         arguments and the same result. The output above is the one you already have, so \
         calling it again will not move the task forward. Change the approach instead: \
         different arguments, a different tool, or a different plan. Two more attempts of \
         this call are refused, and the eighth ends the turn.",
        ordinal(count)
    )
}

/// The answer a refused call gets instead of running.
fn block_message(name: &str, streak: usize) -> String {
    format!(
        "repeat block: `{name}` has already answered the same thing {streak} times in a row \
         with these arguments, so this call was not run. It would return the one result you \
         already have. Change the approach: different arguments, a different tool, or a \
         different plan."
    )
}

/// Why the turn is ending.
fn stop_message(name: &str, streak: usize) -> String {
    format!(
        "repeat loop: the same `{name}` call has answered the same thing {streak} times in a \
         row, and {} further attempts were refused. Ending the turn instead of spending more \
         of your window on it.",
        ordinal(streak + 1)
    )
}

/// `3` as `3rd`, `5` as `5th`, `8` as `8th`.
fn ordinal(count: usize) -> String {
    let suffix = match (count % 10, count % 100) {
        (1, 11) | (2, 12) | (3, 13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{count}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The third identical answer is the first one worth mentioning, and the one
    /// right after it is not: the note is a reminder, not a running commentary.
    #[test]
    fn the_third_identical_answer_earns_a_hint_and_the_fourth_does_not() {
        let mut counter = RepeatCounter::new();
        let args = json!({"path": "src/main.rs"});
        assert_eq!(counter.before("read_file", &args), Repeat::Run, "1st");
        assert_eq!(
            counter.note_result("read_file", &args, true, "the file"),
            None,
            "the first answer says nothing"
        );
        assert_eq!(counter.before("read_file", &args), Repeat::Run, "2nd");
        assert_eq!(
            counter.note_result("read_file", &args, true, "the file"),
            None
        );
        assert_eq!(counter.before("read_file", &args), Repeat::Run, "3rd");
        let third = counter
            .note_result("read_file", &args, true, "the file")
            .expect("3rd gets the note");
        assert!(third.contains("3rd"), "{third}");
        assert!(third.contains("read_file"), "it names the tool: {third}");
        assert!(third.contains("Change the approach"), "{third}");
        assert_eq!(counter.before("read_file", &args), Repeat::Run, "4th");
        assert_eq!(
            counter.note_result("read_file", &args, true, "the file"),
            None,
            "4th stays quiet"
        );
    }

    /// The point of the hard block: twelve identical calls run four times, are
    /// refused from the fifth, and end the turn on the eighth.
    #[test]
    fn twelve_identical_calls_run_four_times_and_then_stop() {
        let mut counter = RepeatCounter::new();
        let args = json!({"command": "cargo test"});
        let mut runs = 0;
        let mut blocked = 0;
        let mut stopped_at = None;
        for attempt in 1..=12 {
            match counter.before("shell", &args) {
                Repeat::Run => {
                    runs += 1;
                    counter.note_result("shell", &args, false, "error[E0308]: mismatched types");
                }
                Repeat::Blocked(message) => {
                    blocked += 1;
                    assert!(
                        message.contains("4 times in a row"),
                        "attempt {attempt}: {message}"
                    );
                }
                Repeat::Stop(message) => {
                    stopped_at = Some(attempt);
                    assert!(message.contains("Ending the turn"), "{message}");
                    break;
                }
            }
        }
        assert_eq!(runs, 4, "the call really runs four times, no more");
        assert_eq!(blocked, 3, "attempts five, six and seven are refused");
        assert_eq!(stopped_at, Some(8), "the eighth attempt ends the turn");
        assert_eq!(counter.streak(), 4);
        assert_eq!(counter.blocked(), 3);
    }

    /// Alternating between two calls is not one call repeated: each of them has
    /// its own streak, and neither reaches the block.
    #[test]
    fn alternating_between_two_calls_is_never_blocked() {
        let mut counter = RepeatCounter::new();
        let a = json!({"path": "a.rs"});
        let b = json!({"path": "b.rs"});
        for round in 1..=12 {
            assert_eq!(
                counter.before("read_file", &a),
                Repeat::Run,
                "round {round}, A"
            );
            counter.note_result("read_file", &a, true, "contents of a");
            assert_eq!(
                counter.before("read_file", &b),
                Repeat::Run,
                "round {round}, B"
            );
            counter.note_result("read_file", &b, true, "contents of b");
        }
        assert_eq!(counter.streak(), 1, "each call is its own streak");
    }

    /// The same call with a different answer is the reason it was called again:
    /// a check re-run after an edit is honest work, and it is never refused.
    #[test]
    fn the_same_call_with_a_different_answer_is_not_blocked() {
        let mut counter = RepeatCounter::new();
        let args = json!({"command": "cargo test"});
        for round in 1..=4 {
            assert_eq!(
                counter.before("shell", &args),
                Repeat::Run,
                "round {round} runs"
            );
            // A different answer each time, as a suite that fails differently
            // does once the code changes.
            counter.note_result(
                "shell",
                &args,
                false,
                &format!("2 failing tests, round {round}"),
            );
            assert_eq!(counter.streak(), 1, "a new answer starts a new streak");
        }
    }

    /// A successful write is progress: the counter forgets the streak, so the
    /// read that follows it is a first read again.
    #[test]
    fn a_successful_write_resets_the_streak() {
        let mut counter = RepeatCounter::new();
        let read = json!({"path": "src/main.rs"});
        for _ in 1..=3 {
            counter.before("read_file", &read);
            counter.note_result("read_file", &read, true, "the same file");
        }
        assert_eq!(counter.streak(), 3);

        let edit = json!({"path": "src/main.rs", "oldText": "a", "newText": "b"});
        assert_eq!(counter.before("edit_file", &edit), Repeat::Run);
        counter.note_result("edit_file", &edit, true, "edited src/main.rs");
        assert_eq!(counter.streak(), 0, "the change clears the streak");

        assert_eq!(counter.before("read_file", &read), Repeat::Run);
        assert_eq!(
            counter.note_result("read_file", &read, true, "the same file"),
            None,
            "the first read after the change is a first read"
        );
        assert_eq!(counter.streak(), 1);
    }

    /// A write that failed changed nothing, so it is not progress and does not
    /// clear the streak the way a successful one does.
    #[test]
    fn a_failed_write_does_not_reset_the_streak() {
        let mut counter = RepeatCounter::new();
        let edit = json!({"path": "a.rs", "oldText": "x", "newText": "y"});
        counter.before("edit_file", &edit);
        counter.note_result("edit_file", &edit, false, "oldText was not found");
        assert_eq!(counter.streak(), 1, "the failure is just the first answer");
        counter.before("edit_file", &edit);
        counter.note_result("edit_file", &edit, false, "oldText was not found");
        assert_eq!(counter.streak(), 2);
    }

    /// A poll tool is doing its job by asking again, so it never gets a hint, is
    /// never refused, and does not hold a streak open across it.
    #[test]
    fn a_polling_tool_is_never_hinted_or_blocked() {
        let mut counter = RepeatCounter::new();
        let args = json!({"id": 7});
        for call in 1..=12 {
            assert_eq!(
                counter.before("job_output", &args),
                Repeat::Run,
                "call {call} of a poll tool"
            );
            assert_eq!(
                counter.note_result("job_output", &args, true, "still running"),
                None
            );
        }
        assert_eq!(counter.streak(), 0, "a poll holds no streak");
    }

    /// A call in between means the model changed what it was doing, so the count
    /// starts over rather than carrying on.
    #[test]
    fn a_call_in_between_ends_the_streak() {
        let mut counter = RepeatCounter::new();
        let args = json!({"path": "a.rs"});
        for _ in 1..=2 {
            counter.before("read_file", &args);
            counter.note_result("read_file", &args, true, "the file");
        }
        assert_eq!(counter.streak(), 2);
        counter.before("count_file", &args);
        counter.note_result("count_file", &args, true, "12");
        assert_eq!(
            counter.before("read_file", &args),
            Repeat::Run,
            "after the other call this is the first read again"
        );
        counter.note_result("read_file", &args, true, "the file");
        assert_eq!(counter.streak(), 1);
    }

    /// A call that never ran cannot pull a model towards the block: the streak
    /// counts answers, and a denied call produced none.
    #[test]
    fn a_refused_call_does_not_count_towards_the_block() {
        let mut counter = RepeatCounter::new();
        let args = json!({"path": "a.rs"});
        for _ in 1..=12 {
            assert_eq!(
                counter.before("write_file", &args),
                Repeat::Run,
                "nothing ran, so nothing is repeated"
            );
        }
    }

    /// A new run starts from zero: a call that ended the last run is not the
    /// first call of the next one.
    #[test]
    fn reset_forgets_the_streak() {
        let mut counter = RepeatCounter::new();
        let args = json!({"path": "a.rs"});
        counter.before("read_file", &args);
        counter.note_result("read_file", &args, true, "the file");
        counter.reset();
        assert_eq!(counter.streak(), 0);
        assert_eq!(counter.before("read_file", &args), Repeat::Run);
    }

    /// The names a poll tool can arrive under, and the tools that are not one.
    #[test]
    fn poll_tools_are_recognised_by_name() {
        for name in [
            "poll",
            "job_status",
            "POLL_JOB",
            "wait_for_job",
            "check_job",
            // Reading a background job again is polling it, by design.
            "job_output",
            "job_list",
        ] {
            assert!(is_polling_tool(name), "{name} polls");
        }
        for name in [
            "read_file",
            "shell",
            "edit_file",
            "update_todos",
            // Ending a job is an action, not a poll: a repeated one is a fault.
            "job_stop",
            "",
        ] {
            assert!(!is_polling_tool(name), "{name} does not poll");
        }
        // Whatever tool set this build ships, the tools that only read a file
        // or run a command are never mistaken for a poll.
        for name in [
            "read_file",
            "read_lines",
            "search_text",
            "list_dir",
            "shell",
        ] {
            assert!(aivora_tools::TOOL_NAMES.contains(&name), "{name} ships");
            assert!(!is_polling_tool(name), "{name} is not a poll tool");
        }
    }

    /// The gate's own classification decides which tools count as progress, and
    /// a reading tool never does.
    #[test]
    fn the_write_tools_are_the_ones_the_gate_calls_writes() {
        for name in [
            "write_file",
            "edit_file",
            "delete_path",
            "copy_path",
            "move_path",
            "write_many_files",
            "stamp_path",
            "make_dir",
        ] {
            assert!(changes_files(name), "{name} changes a file");
        }
        for name in [
            "read_file",
            "read_lines",
            "shell",
            "search_text",
            "list_dir",
        ] {
            assert!(!changes_files(name), "{name} changes nothing");
        }
    }

    #[test]
    fn the_stop_reason_is_named_for_the_wire() {
        assert_eq!(stop_reason().as_str(), "repeat_loop");
    }

    #[test]
    fn ordinals_read_the_way_a_person_writes_them() {
        assert_eq!(ordinal(3), "3rd");
        assert_eq!(ordinal(5), "5th");
        assert_eq!(ordinal(8), "8th");
        assert_eq!(ordinal(11), "11th");
    }
}
