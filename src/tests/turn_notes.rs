use super::*;

/// A turn that ran out of rounds leaves a note, so its last words do not
/// pass for a finished answer.
#[test]
fn a_round_capped_turn_says_so() {
    // The agent says `max_rounds`; the canonical spelling of the same
    // reason must not slip through as a normal finish.
    for stop in ["max_rounds", "max_turn_requests"] {
        let (tx, rx) = mpsc::channel();
        forward_ui_event(
            &tx,
            &Event::TurnEnded {
                turn: 1,
                stop: stop.into(),
            },
        );
        match rx.try_recv() {
            Ok(aivora_tui::UiEvent::Line(text)) => assert_eq!(text, MAX_ROUNDS_NOTE),
            Ok(_) => panic!("a capped turn must leave a line, not another event"),
            Err(e) => panic!("a capped turn must leave a note: {e}"),
        }
    }
}

/// The status row is fed by the two things the run really holds: the todo
/// list the agent last wrote, and the jobs still running.
#[test]
fn the_status_row_reads_the_todo_list_the_agent_wrote() {
    let write = serde_json::json!({"todos": [
        {"content": "a", "status": "completed"},
        {"content": "b", "status": "in_progress"},
        {"content": "c", "status": "pending"},
    ]});
    assert_eq!(todo_progress("update_todos", &write), Some((1, 3)));
    // Only that one call carries the list, and only a whole list counts.
    assert_eq!(todo_progress("read_file", &write), None);
    assert_eq!(todo_progress("update_todos", &serde_json::json!({})), None);
    assert_eq!(
        todo_progress("update_todos", &serde_json::json!({"todos": []})),
        Some((0, 0))
    );

    // A tool call moves the count; the turn ending says what is left. A
    // delta says nothing at all, because the row does not change under one.
    let (tx, rx) = mpsc::channel();
    let mut todos = None;
    forward_activity(
        &tx,
        &Event::ToolCall {
            id: "call-1".into(),
            name: "update_todos".into(),
            arguments: write,
        },
        &mut todos,
    );
    match rx.try_recv() {
        Ok(aivora_tui::UiEvent::Activity(activity)) => {
            assert_eq!(activity.todos, Some((1, 3)));
        }
        Ok(_) => panic!("the row was told something else"),
        Err(e) => panic!("the row was not told: {e}"),
    }
    assert_eq!(todos, Some((1, 3)), "the list is remembered for later");

    forward_activity(
        &tx,
        &Event::ThoughtChunk {
            message_id: "msg-1".into(),
            text: "hm".into(),
        },
        &mut todos,
    );
    assert!(rx.try_recv().is_err(), "a delta does not redraw the row");
}

/// Every other stop is a normal finish: no note, nothing said.
#[test]
fn a_finished_turn_leaves_no_note() {
    let (tx, rx) = mpsc::channel();
    for stop in ["end_turn", "cancelled", "max_tokens", "refusal"] {
        forward_ui_event(
            &tx,
            &Event::TurnEnded {
                turn: 1,
                stop: stop.into(),
            },
        );
    }
    assert!(
        rx.try_recv().is_err(),
        "only max_rounds earns a note, and {rx:?} says otherwise"
    );
}

// -----------------------------------------------------------------
// Continue nudge (issue #15, item 2)
// -----------------------------------------------------------------

/// The event one tool call produces.
fn called(name: &str) -> Event {
    Event::ToolCall {
        id: format!("{name}-call"),
        name: name.to_string(),
        arguments: serde_json::json!({}),
    }
}

/// What one turn left behind: its events in order, and whether the request
/// the run started with asked for a check.
fn signals(prompt: &str, events: &[Event]) -> TurnSignals {
    let mut signals = TurnSignals {
        asked_for_verification: asks_for_verification(prompt),
        ..TurnSignals::default()
    };
    for event in events {
        signals.observe(event);
    }
    signals
}

/// Reason one: the turn asked the user something, or said it cannot go on,
/// or handed the decision back in the words of a policy it will not set.
#[test]
fn a_turn_that_asks_or_gives_up_is_nudged_on() {
    let mut nudge = ContinueNudge::new();
    let asked = signals(
        "go",
        &[said(
            "Which crate should I change, and shall I update the docs?",
        )],
    );
    assert_eq!(nudge.next_message(&asked), Some(CONTINUE_NUDGE));
    assert!(
        nudge.reason().contains("asked the user"),
        "{}",
        nudge.reason()
    );

    for text in [
        "I cannot proceed without the schema dump.",
        "Applying that rule requires your approval.",
        "This needs your decision before I go on.",
        "Rewriting the module is a policy change.",
        "The next step is up to you.",
        "Waiting for your answer on the layout.",
    ] {
        let mut nudge = ContinueNudge::new();
        let turn = signals("go", &[said(text)]);
        assert_eq!(nudge.next_message(&turn), Some(CONTINUE_NUDGE), "{text}");
    }
}

/// A question mark inside a fence is prose, not a question to the user: only
/// the end of the answer counts, plus the plain give-up phrasings.
#[test]
fn a_question_mark_mid_answer_is_not_a_question_to_the_user() {
    let finished = signals(
        "rename it",
        &[
            called("shell"),
            ran(0),
            said("Renamed `is_ok?` to `is_ok` and the tests pass."),
        ],
    );
    assert!(
        ContinueNudge::new().next_message(&finished).is_none(),
        "nothing was asked and nothing failed"
    );
}

/// The turn this package is about: a `write`/`edit` that worked, then a plain
/// "done". Nothing is open, so the run ends here and the turn costs the two
/// requests it already spent. The old rule spent a third on every one of these.
#[test]
fn a_plain_write_and_a_done_answer_is_not_nudged_on() {
    let turn = signals(
        "add a section to README.md",
        &[
            called("read_file"),
            answered("read_file", true, "the file"),
            called("edit_file"),
            answered("edit_file", true, "edited README.md"),
            said("DONE: the section is there."),
        ],
    );
    assert!(
        ContinueNudge::new().next_message(&turn).is_none(),
        "a finished turn is not a stalled one"
    );
}

/// Reason two: the last command of the turn exited non-zero, or ran out of
/// time and is still running, and nothing ran after it.
#[test]
fn a_last_command_that_failed_is_nudged_on() {
    let mut nudge = ContinueNudge::new();
    let failed = signals("go", &[called("shell"), ran(1), said("DONE")]);
    assert_eq!(nudge.next_message(&failed), Some(CONTINUE_NUDGE));
    assert!(
        nudge.reason().contains("exited non-zero"),
        "{}",
        nudge.reason()
    );

    // A command that passed is a check that passed.
    let passed = signals("go", &[called("shell"), ran(0), said("DONE")]);
    assert!(ContinueNudge::new().next_message(&passed).is_none());

    // A failure the turn then fixed leaves nothing open.
    let fixed = signals(
        "go",
        &[
            called("shell"),
            ran(1),
            called("shell"),
            ran(0),
            said("DONE"),
        ],
    );
    assert!(ContinueNudge::new().next_message(&fixed).is_none());

    // A command that outlived its timeout is still running, which is not a
    // check that passed.
    let timed_out = signals(
        "go",
        &[
            called("shell"),
            answered(
                "shell",
                true,
                "[timeout after 120000 ms: the command is still running as job 1; it was \
                 not killed]\npartial output",
            ),
            said("DONE"),
        ],
    );
    assert!(ContinueNudge::new().next_message(&timed_out).is_some());
}

/// Reason three: the turn's last write failed and nothing was written after
/// it, so the change the user asked for never landed.
#[test]
fn a_last_write_that_failed_is_nudged_on() {
    let mut nudge = ContinueNudge::new();
    let failed = signals(
        "edit it",
        &[
            called("edit_file"),
            answered("edit_file", false, "oldText was not found in the file"),
            said("DONE"),
        ],
    );
    assert_eq!(nudge.next_message(&failed), Some(CONTINUE_NUDGE));
    assert!(
        nudge.reason().contains("last write failed"),
        "{}",
        nudge.reason()
    );

    // A failed write the turn then made work is a change that landed.
    let fixed = signals(
        "edit it",
        &[
            called("edit_file"),
            answered("edit_file", false, "oldText was not found"),
            called("edit_file"),
            answered("edit_file", true, "edited"),
            said("DONE"),
        ],
    );
    assert!(ContinueNudge::new().next_message(&fixed).is_none());
}

/// Reason four: the request asked for a check, the turn wrote, and no command
/// ran afterwards. The request is what makes this a stall rather than a
/// finished turn.
#[test]
fn a_request_that_asked_for_a_check_is_nudged_when_none_ran() {
    let mut nudge = ContinueNudge::new();
    let unchecked = signals(
        "add the flag and run the tests",
        &[
            called("edit_file"),
            answered("edit_file", true, "edited"),
            said("Wrote the flag."),
        ],
    );
    assert_eq!(nudge.next_message(&unchecked), Some(CONTINUE_NUDGE));
    assert!(
        nudge.reason().contains("asked for a check"),
        "{}",
        nudge.reason()
    );

    // The same turn with the check it was asked for.
    let checked = signals(
        "add the flag and run the tests",
        &[
            called("edit_file"),
            answered("edit_file", true, "edited"),
            called("shell"),
            ran(0),
            said("The tests pass."),
        ],
    );
    assert!(ContinueNudge::new().next_message(&checked).is_none());

    // The same events, from a request that asked for no check: the write is
    // the whole task, and the turn finished it.
    let quiet = signals(
        "rename the function",
        &[
            called("edit_file"),
            answered("edit_file", true, "edited"),
            said("Renamed."),
        ],
    );
    assert!(ContinueNudge::new().next_message(&quiet).is_none());
}

/// The words that turn a turn into a stall are whole words: `run` is one in
/// "run the tests" and not one in "truncate".
#[test]
fn the_words_that_ask_for_a_check_are_whole_words() {
    for prompt in [
        "run the tests",
        "Build it and verify",
        "please check the output",
        "lint the crate",
        "chạy cargo test giúp anh",
        "kiểm tra lại giúp anh",
    ] {
        assert!(asks_for_verification(prompt), "{prompt}");
    }
    for prompt in [
        "rename the function",
        "truncate the log file",
        "review the diff",
        "update the README",
    ] {
        assert!(!asks_for_verification(prompt), "{prompt}");
    }
}

/// The cap: two nudges per run, and the third turn is left alone however it
/// ends.
#[test]
fn the_continue_nudge_is_capped_at_two_per_run() {
    let mut nudge = ContinueNudge::new();
    let asking = signals("go", &[said("Should I run the full suite?")]);
    assert!(nudge.next_message(&asking).is_some(), "1st");
    assert_eq!(nudge.used(), 1);
    assert!(nudge.next_message(&asking).is_some(), "2nd");
    assert_eq!(nudge.used(), 2);
    assert!(
        nudge.next_message(&asking).is_none(),
        "a third nudge is one too many"
    );
    assert_eq!(nudge.used(), MAX_CONTINUE_NUDGES);
    // The cap holds for the other reasons too: one counter, one run.
    let failed = signals("go", &[called("shell"), ran(1), said("DONE")]);
    assert!(nudge.next_message(&failed).is_none());
}

/// A turn that needs nothing is never nudged, and a run that was never nudged
/// leaves no stale reason behind.
#[test]
fn a_nudge_is_never_spent_on_a_plain_finish() {
    let mut nudge = ContinueNudge::new();
    let quiet = signals(
        "go",
        &[
            called("shell"),
            ran(0),
            said("All done: `cargo fmt --check` prints nothing."),
        ],
    );
    assert!(nudge.next_message(&quiet).is_none());
    assert_eq!(nudge.used(), 0);
    assert_eq!(nudge.reason(), "", "no stale reason survives a None");
}
// -----------------------------------------------------------------
// The Skills panel: what it lists, what it writes, what it counts.
// -----------------------------------------------------------------
