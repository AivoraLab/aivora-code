//! Noticing a tool call that is going round in circles.
//!
//! A model that repeats one identical call gets the same answer every time, so
//! the third identical answer is usually where a run stops making progress. The
//! counter here follows the calls of one run and, on the 3rd, 5th and 8th
//! identical call in a row, hands back a short hint for the turn loop to append
//! to that call's result.
//!
//! The hint is never a block: the call still runs through the gate, still
//! executes, and its real output stays first in the result. Nothing here
//! rewrites an earlier result either — the note is added to the call it is
//! about, before that result is emitted.

use serde_json::Value;

/// The consecutive counts that earn a hint.
///
/// Deliberately sparse rather than every call past the second: a reminder on
/// every repeat is noise the model learns to skip, while a note at the 3rd, the
/// 5th and the 8th leaves room for a call that legitimately repeats twice.
const HINT_AT: [usize; 3] = [3, 5, 8];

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

/// Counts identical tool calls in a row, and says when that is worth a hint.
///
/// One counter belongs to one run: the turn loop resets it when a turn starts,
/// so a repeat is always a repeat *within* the work in hand, never across two
/// unrelated requests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RepeatCounter {
    /// The last call seen: its tool name and its arguments as sent.
    last: Option<(String, Value)>,
    /// How many times that exact call has now been seen in a row.
    count: usize,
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

    /// Note one executed call and answer the hint to append to its result, when
    /// this is a stubborn repeat.
    ///
    /// "Identical" is the same tool name and equal arguments: a call to a
    /// different path, pattern or command may well be honest work, so it starts
    /// the streak over. The name is compared as the model sent it; the aliases
    /// the tool layer still answers to are separate spellings here, which can
    /// only make the counter miss a repeat, never invent one.
    pub fn note(&mut self, name: &str, arguments: &Value) -> Option<String> {
        let same = self
            .last
            .as_ref()
            .is_some_and(|(last_name, last_args)| last_name == name && last_args == arguments);
        // Consecutive means consecutive: any other call in between, polling
        // included, starts the count over, because the model changed what it
        // was doing rather than staying stuck on one call.
        self.count = if same { self.count + 1 } else { 1 };
        self.last = Some((name.to_string(), arguments.clone()));
        if is_polling_tool(name) || !HINT_AT.contains(&self.count) {
            return None;
        }
        Some(hint(name, self.count))
    }

    /// How many identical calls in a row have been noted, for a caller that
    /// wants to report it.
    pub fn streak(&self) -> usize {
        self.count
    }
}

/// The hint appended to a repeated call's result.
///
/// Short on purpose: it names what is repeating and says to change approach,
/// which is the whole message. Anything longer reads as a lecture and pushes
/// the call's real output out of view.
fn hint(name: &str, count: usize) -> String {
    format!(
        "repeat hint: this is the {} identical `{name}` call in a row, with the same \
         arguments. The output above is the one you already have, so calling it again \
         will not move the task forward. Change the approach instead: different \
         arguments, a different tool, or a different plan.",
        ordinal(count)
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

    /// The third identical call is the first one worth mentioning, and the one
    /// right after it is not: the note is a reminder, not a running commentary.
    #[test]
    fn the_third_identical_call_earns_a_hint_and_the_fourth_does_not() {
        let mut counter = RepeatCounter::new();
        let args = json!({"path": "src/main.rs"});
        assert_eq!(counter.note("read_file", &args), None, "1st");
        assert_eq!(counter.note("read_file", &args), None, "2nd");
        let third = counter.note("read_file", &args).expect("3rd gets the note");
        assert!(third.contains("3rd"), "{third}");
        assert!(third.contains("read_file"), "it names the tool: {third}");
        assert!(third.contains("Change the approach"), "{third}");
        assert_eq!(counter.note("read_file", &args), None, "4th stays quiet");
    }

    /// Counting carries on past the first note, so the 5th and the 8th get
    /// their own reminder and the 9th does not.
    #[test]
    fn the_fifth_and_eighth_calls_remind_again() {
        let mut counter = RepeatCounter::new();
        let args = json!({"command": "cargo test"});
        let mut noted: Vec<usize> = Vec::new();
        for _ in 1..=8 {
            if counter.note("shell", &args).is_some() {
                noted.push(counter.streak());
            }
        }
        assert_eq!(noted, vec![3, 5, 8]);
        assert_eq!(counter.note("shell", &args), None, "9th is quiet again");
    }

    /// Different arguments are not the same call: a model reading four files,
    /// or running four different commands, is working, not looping.
    #[test]
    fn a_different_argument_starts_the_streak_over() {
        let mut counter = RepeatCounter::new();
        for path in ["a.rs", "b.rs", "c.rs"] {
            assert_eq!(counter.note("read_file", &json!({ "path": path })), None);
            assert_eq!(counter.streak(), 1, "{path} is its own streak");
        }
        // The same is true of the tool name: same arguments, other tool.
        let args = json!({"path": "a.rs"});
        assert_eq!(counter.note("read_file", &args), None);
        assert_eq!(counter.note("count_file", &args), None);
        assert_eq!(counter.streak(), 1);
    }

    /// A poll tool is doing its job by asking again, so it never gets the note
    /// — however many times it is called.
    #[test]
    fn a_polling_tool_never_gets_the_hint() {
        let mut counter = RepeatCounter::new();
        let args = json!({"job": "build-42"});
        for call in 1..=10 {
            assert_eq!(
                counter.note("job_status", &args),
                None,
                "call {call} of a poll tool"
            );
        }
        // The count still runs, so ten polls are ten calls, not one; it is only
        // the note that a poll never earns.
        assert_eq!(counter.streak(), 10);
    }

    /// The streak is a run of *consecutive* identical calls: a call in between
    /// — a poll, an edit, anything — means the model changed what it was doing,
    /// so the count starts over rather than carrying on.
    #[test]
    fn a_call_in_between_ends_the_streak() {
        let mut counter = RepeatCounter::new();
        let args = json!({"path": "a.rs"});
        assert_eq!(counter.note("read_file", &args), None);
        assert_eq!(counter.note("read_file", &args), None);
        assert_eq!(counter.note("job_status", &json!({"job": "j"})), None);
        assert_eq!(
            counter.note("read_file", &args),
            None,
            "after the poll this is the first read again"
        );
        assert_eq!(counter.streak(), 1);
    }

    /// A new run starts from zero: a call that ended the last run is not the
    /// first call of the next one.
    #[test]
    fn reset_forgets_the_streak() {
        let mut counter = RepeatCounter::new();
        let args = json!({"path": "a.rs"});
        counter.note("read_file", &args);
        counter.note("read_file", &args);
        counter.reset();
        assert_eq!(counter.streak(), 0);
        assert_eq!(counter.note("read_file", &args), None, "it is the 1st");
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

    #[test]
    fn ordinals_read_the_way_a_person_writes_them() {
        assert_eq!(ordinal(3), "3rd");
        assert_eq!(ordinal(5), "5th");
        assert_eq!(ordinal(8), "8th");
        assert_eq!(ordinal(11), "11th");
    }
}
