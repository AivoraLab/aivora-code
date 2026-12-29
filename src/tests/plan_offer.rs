use super::*;

/// A plan the agent offered reaches the surface whole: the words it used and the
/// steps it recorded, in the states the checklist draws them in. A surface handed
/// only one half would have to pair an event with a tool call that has already gone
/// by, or show a plan with no steps under it.
#[test]
fn the_plan_reaches_the_surface_whole() {
    use aivora_protocol::{PlanEntry, PlanStatus};
    let (tx, rx) = mpsc::channel();
    forward_ui_event(
        &tx,
        &Event::PlanReady {
            plan: "read it, then draw it".into(),
            todos: vec![
                PlanEntry::new("read the layout", PlanStatus::Completed),
                PlanEntry::new("draw the panel", PlanStatus::InProgress),
                PlanEntry::new("write it down", PlanStatus::Pending),
            ],
        },
    );
    match rx.try_recv() {
        Ok(aivora_tui::UiEvent::Plan { plan, todos }) => {
            assert_eq!(plan, "read it, then draw it", "the model's own words");
            let states: Vec<(String, aivora_tui::TodoStatus)> = todos
                .into_iter()
                .map(|item| (item.content, item.status))
                .collect();
            assert_eq!(
                states,
                vec![
                    (
                        "read the layout".to_string(),
                        aivora_tui::TodoStatus::Completed
                    ),
                    (
                        "draw the panel".to_string(),
                        aivora_tui::TodoStatus::InProgress
                    ),
                    ("write it down".to_string(), aivora_tui::TodoStatus::Pending),
                ],
                "the steps, in the order the agent wrote them"
            );
        }
        Ok(_) => panic!("a plan must reach the surface as a plan"),
        Err(error) => panic!("a plan must reach the surface: {error}"),
    }
}

/// A state this build does not know claims nothing: a step guessed into `completed`
/// would tick a box the run never closed.
#[test]
fn a_step_state_nobody_knows_claims_nothing() {
    use aivora_protocol::{PlanEntry, PlanStatus};
    let (tx, rx) = mpsc::channel();
    forward_ui_event(
        &tx,
        &Event::PlanReady {
            plan: "a plan".into(),
            todos: vec![PlanEntry::new("something", PlanStatus::Other)],
        },
    );
    match rx.try_recv() {
        Ok(aivora_tui::UiEvent::Plan { todos, .. }) => {
            assert_eq!(todos[0].status, aivora_tui::TodoStatus::Pending);
        }
        Ok(_) => panic!("a plan must reach the surface as a plan"),
        Err(error) => panic!("a plan must reach the surface: {error}"),
    }
}

/// The posture the agent reported is the word the label draws, exactly as it was
/// said: the surface has no vocabulary of its own here, and a word it invented would
/// be a name for a gate nobody set.
#[test]
fn the_posture_reaches_the_surface_as_the_word_it_was_told() {
    for word in ["ask", "plan", "accept-edits", "full-access", "read-only"] {
        let (tx, rx) = mpsc::channel();
        forward_ui_event(
            &tx,
            &Event::ModeChanged {
                mode: word.to_string(),
            },
        );
        match rx.try_recv() {
            Ok(aivora_tui::UiEvent::Mode(mode)) => assert_eq!(mode, word),
            Ok(_) => panic!("a posture must reach the surface as a posture"),
            Err(error) => panic!("a posture must reach the surface: {error}"),
        }
    }
}

/// A decision that runs nothing is answered and ends there: `Cancel` starts no turn,
/// so the call resolves instead of waiting for one to watch. That is what keeps a
/// plan nobody can answer from hanging a run — print mode and the line REPL never ask
/// at all, and a surface that cannot answer simply ends where the offer arrived.
#[tokio::test]
async fn a_decision_that_runs_nothing_ends_without_a_turn() {
    let dir = TempDir::new("plan");
    let backend = Arc::new(prompt_backend(&dir.0, "a system prompt"));
    let ask: Approver = Arc::new(|_: &str, _: &str| ApprovalOutcome::Deny);
    let outcome = drive_decision(
        backend.clone(),
        "s-prompt",
        aivora_protocol::PlanDecision::Cancel,
        false,
        ask,
        |_| {},
    )
    .await
    .expect("dropping a plan is not a failure");
    assert!(
        outcome.is_none(),
        "nothing ran, so there is no outcome to wait for"
    );
    assert!(
        !backend.is_busy("s-prompt"),
        "and no turn was started behind the answer"
    );
}
