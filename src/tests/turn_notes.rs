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
