//! What a planning turn owes the reader: the steps it wrote down, and, when it
//! wrote none, one line asking it to.
//!
//! Plan mode is read-only, so a planning turn ends with words and nothing else,
//! and the reader has to approve those words before any of it happens. Two
//! things go wrong on the way there. A turn can investigate until it runs out of
//! room without ever writing the steps down, so the plan arrives as prose nobody
//! can approve; [`TODO_REMINDER`] is one sentence, pushed once, for that. Or it
//! writes them down, and then the reader needs the words the model used and the
//! steps it recorded as one thing: the agent offers that as `plan_ready`, built
//! here from the call the turn made and the text it ended with.
//!
//! All of it is one turn's. A plan is about one turn — the posture that decides
//! whether there is a plan at all is fixed at its start — so [`PlanTurn`] stores
//! a turn's plan and a turn's count, and a posture changed between turns decides
//! the next turn rather than this one.

use aivora_gate::Mode;
use aivora_protocol::{PlanEntry, PlanStatus};
use aivora_provider::ToolCall;

/// The tool whose success *is* the plan.
const TODO_TOOL: &str = "update_todos";

/// How many tool calls a planning turn may make before it is asked, once, to
/// write the plan down.
///
/// Four: a plan worth approving has read a few things — the entry point, the file
/// it changes, the test that covers it — and by then the shape of the work is
/// clear enough to survive being written as steps. Fewer would interrupt a turn
/// that is still finding out what it is looking at, and more spends the window on
/// a plan the reader only sees once it is over.
pub const TODO_REMINDER_AFTER_CALLS: usize = 4;

/// What a planning turn is told when it has done the work and written no steps.
///
/// One user message, pushed into the conversation at the end of the turn and not
/// announced to the surface: it is an instruction to the model, not something the
/// reader typed, and a prompt bubble carrying it would read as a request nobody
/// made. The words say which tool and which shape, because a line that only said
/// "record the plan" leaves a model guessing at the schema it already has.
pub const TODO_REMINDER: &str = "You have not written the plan down yet: call \
update_todos now with the whole list of steps you intend to take, each with its \
content and its status, before you go further.";

/// One turn as a planning turn sees it: how far it got, and the plan it wrote.
#[derive(Debug, Default)]
pub struct PlanTurn {
    /// Whether the turn opened in plan mode. Read once, at the start: a posture
    /// changed while a turn runs is one its calls were not decided under.
    planning: bool,
    /// Tool calls the turn announced.
    calls: usize,
    /// The steps the turn last wrote, `None` until it writes some.
    recorded: Option<Vec<PlanEntry>>,
    /// Whether the reminder has been handed over already, so it is one per turn
    /// and not one per round after the threshold.
    reminded: bool,
}

impl PlanTurn {
    /// A turn opening under `mode`. Only `plan` is a planning turn: it is the one
    /// posture that ends in something to approve rather than in work done.
    pub fn open(mode: Mode) -> Self {
        Self {
            planning: mode == Mode::Plan,
            ..Self::default()
        }
    }

    /// Count the calls a batch announced.
    ///
    /// Every call the model asked for counts, whether the gate let it run or
    /// refused it: the question the reminder answers is how much this turn has
    /// asked for without saying what it is doing, and a refusal is an answer it
    /// asked for too.
    pub fn note_calls(&mut self, calls: usize) {
        self.calls += calls;
    }

    /// Note one call's answer. The last successful `update_todos` of the turn is
    /// the plan the turn ends with, because the tool replaces the list whole.
    pub fn note_result(&mut self, call: &ToolCall, ok: bool) {
        if !self.planning || !ok || call.name != TODO_TOOL {
            return;
        }
        self.recorded = entries(&call.arguments);
    }

    /// The one line this turn owes the model, or `None` when it owes none.
    ///
    /// Once per turn, and only to a planning turn that has spent enough calls to
    /// have a plan in mind while writing none of it down. A turn that wrote one
    /// owes nothing: the reminder is for the plan that was never recorded, not a
    /// second opinion on the one that was.
    pub fn reminder(&mut self) -> Option<&'static str> {
        if !self.planning || self.reminded || self.recorded.is_some() {
            return None;
        }
        if self.calls < TODO_REMINDER_AFTER_CALLS {
            return None;
        }
        self.reminded = true;
        Some(TODO_REMINDER)
    }

    /// The plan this turn recorded, if it recorded one.
    pub fn recorded(&self) -> Option<&[PlanEntry]> {
        self.recorded.as_deref()
    }
}

/// The steps an `update_todos` call was given, in the protocol's shape, or `None`
/// for a call that wrote no plan.
///
/// A list cleared on purpose — `{"todos": []}` — is a plan withdrawn, and a turn
/// that ends with one has nothing to offer. The statuses are read with the
/// protocol's own parser: the tool's validation admits exactly the three words
/// the schema names, and this runs on a call that got past it.
fn entries(arguments: &serde_json::Value) -> Option<Vec<PlanEntry>> {
    let todos = arguments.get("todos")?.as_array()?;
    if todos.is_empty() {
        return None;
    }
    Some(
        todos
            .iter()
            .map(|todo| {
                PlanEntry::new(
                    todo.get("content")
                        .and_then(|content| content.as_str())
                        .unwrap_or_default(),
                    PlanStatus::parse(
                        todo.get("status")
                            .and_then(|status| status.as_str())
                            .unwrap_or_default(),
                    ),
                )
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "c1".to_string(),
            name: name.to_string(),
            arguments,
            arguments_raw: String::new(),
            extra: None,
        }
    }

    fn steps() -> serde_json::Value {
        json!({"todos": [
            {"content": "read the parser", "status": "completed"},
            {"content": "add the branch", "status": "in_progress"},
            {"content": "run the tests", "status": "pending"},
        ]})
    }

    #[test]
    fn a_recorded_plan_keeps_its_steps_and_their_words() {
        let mut turn = PlanTurn::open(Mode::Plan);
        turn.note_result(&call("update_todos", steps()), true);
        let plan = turn.recorded().expect("the call wrote a plan");
        assert_eq!(plan.len(), 3);
        assert_eq!(plan[0].content, "read the parser");
        assert_eq!(plan[0].status, PlanStatus::Completed);
        assert_eq!(plan[1].status, PlanStatus::InProgress);
        assert_eq!(plan[2].status, PlanStatus::Pending);
    }

    #[test]
    fn a_call_that_wrote_no_plan_is_no_plan() {
        let mut turn = PlanTurn::open(Mode::Plan);
        // A clear is a plan withdrawn, and a failed call never wrote one.
        turn.note_result(&call("update_todos", json!({"todos": []})), true);
        assert!(turn.recorded().is_none());
        turn.note_result(&call("update_todos", steps()), false);
        assert!(turn.recorded().is_none());
        // And no other tool writes the plan, whatever it is called.
        turn.note_result(&call("write_file", steps()), true);
        assert!(turn.recorded().is_none());
    }

    /// The reminder is one sentence about a turn that wrote nothing, and it comes
    /// once, after the call that took the turn past the threshold.
    #[test]
    fn the_reminder_waits_for_the_threshold_and_comes_once() {
        let mut turn = PlanTurn::open(Mode::Plan);
        turn.note_calls(TODO_REMINDER_AFTER_CALLS - 1);
        assert!(turn.reminder().is_none(), "not before the threshold");
        turn.note_calls(1);
        assert_eq!(turn.reminder(), Some(TODO_REMINDER));
        assert!(turn.reminder().is_none(), "once per turn");
        turn.note_calls(4);
        assert!(turn.reminder().is_none(), "and never a second one");
    }

    #[test]
    fn a_turn_that_is_not_a_planning_turn_owes_nothing() {
        let mut turn = PlanTurn::open(Mode::Ask);
        turn.note_calls(10);
        turn.note_result(&call("update_todos", steps()), true);
        assert!(turn.reminder().is_none());
        assert!(turn.recorded().is_none());
    }

    #[test]
    fn a_planning_turn_that_recorded_its_plan_is_not_reminded() {
        let mut turn = PlanTurn::open(Mode::Plan);
        turn.note_result(&call("update_todos", steps()), true);
        turn.note_calls(10);
        assert!(turn.reminder().is_none());
    }
}
