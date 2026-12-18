use aivora_backend::{BackendError, ErrorInfo, TurnCompletion, TurnHandle, TurnOutcome};
use aivora_protocol::StopReason;

async fn resolve(outcome: TurnOutcome) -> TurnOutcome {
    let (completion, handle): (TurnCompletion, TurnHandle) = TurnHandle::channel();
    completion.complete(outcome.clone());
    assert_eq!(handle.outcome().await, outcome);
    outcome
}

#[tokio::test]
async fn handle_reports_the_planted_outcome() {
    resolve(TurnOutcome::Completed(StopReason::EndTurn)).await;
    resolve(TurnOutcome::Cancelled).await;
    resolve(TurnOutcome::Failed(ErrorInfo {
        code: "provider".to_string(),
        message: "401".to_string(),
    }))
    .await;
}

#[tokio::test]
async fn dropped_turn_reports_uncertain() {
    let (completion, handle) = TurnHandle::channel();
    drop(completion);
    assert_eq!(handle.outcome().await, TurnOutcome::Uncertain);
}

#[test]
fn outcome_maps_into_the_stop_vocabulary() {
    assert_eq!(
        TurnOutcome::Completed(StopReason::Refusal).stop_reason(),
        StopReason::Refusal
    );
    assert_eq!(TurnOutcome::Cancelled.stop_reason(), StopReason::Cancelled);
    assert_eq!(
        TurnOutcome::Failed(ErrorInfo {
            code: "tool".to_string(),
            message: "boom".to_string(),
        })
        .stop_reason(),
        StopReason::Error
    );
    assert_eq!(TurnOutcome::Uncertain.stop_reason(), StopReason::Other);
}

#[test]
fn refusals_say_why() {
    assert_eq!(
        BackendError::NoSession("s1".to_string()).to_string(),
        "no session named s1"
    );
    assert_eq!(
        BackendError::Busy("s1".to_string()).to_string(),
        "a turn is already running in s1"
    );
    assert_eq!(
        BackendError::Unsupported("compaction").to_string(),
        "unsupported: compaction"
    );
    assert_eq!(
        BackendError::ShuttingDown.to_string(),
        "backend is shutting down"
    );
    assert_eq!(
        BackendError::Transport("pipe closed".to_string()).to_string(),
        "transport: pipe closed"
    );
}
