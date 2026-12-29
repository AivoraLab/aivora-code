//! In-process contract between a surface and the core.
//!
//! `aivora-protocol` owns the wire vocabulary (`Event`, `Envelope`,
//! `ClientCommand`); this crate owns the trait a surface drives and the
//! futures it awaits. It depends on nothing but the protocol, `serde`,
//! `thiserror` and tokio's `sync` primitives, so an M4 daemon client can
//! link it without dragging in the agent, the store or a UI.
//!
//! The surface never learns what is behind the trait: the in-process
//! backend today, a socket-backed one later.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use aivora_protocol::{ApprovalOutcome, Envelope, PlanDecision, PromptRequest, StopReason};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, oneshot, Notify};

/// A boxed future returned by the contract. Kept explicit rather than
/// using `async fn` in the trait, so `AgentBackend` stays dyn-compatible
/// without an `async_trait` dependency.
pub type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Cooperative cancellation for one turn: stream, tool execution and a
/// pending approval all observe the same token.
///
/// Waking is event driven — awaiting [`CancellationToken::cancelled`]
/// returns as soon as `cancel` is called, with no polling interval.
/// `as_atomic` is for blocking code (a spawned tool) that can only
/// re-check a flag while it already waits on something else.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken {
    state: Arc<CancelState>,
}

#[derive(Debug, Default)]
struct CancelState {
    cancelled: AtomicBool,
    notify: Notify,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.state.cancelled.store(true, Ordering::SeqCst);
        self.state.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::SeqCst)
    }

    pub fn as_atomic(&self) -> &AtomicBool {
        &self.state.cancelled
    }

    /// Resolve once `cancel` has been called, whether it was called
    /// before or after this future started.
    pub async fn cancelled(&self) {
        loop {
            if self.is_cancelled() {
                return;
            }
            let mut notified = std::pin::pin!(self.state.notify.notified());
            // Register before the second check, so a cancel landing in
            // between cannot be missed.
            notified.as_mut().enable();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

/// Host services the core asks the surface for.
///
/// Approval is async: the surface renders `InteractionRequested`, the
/// user answers, and this future resolves. The core races it against the
/// turn's cancellation token, so no thread is held while waiting.
pub trait Host: Send + Sync {
    fn interact<'a>(
        &'a self,
        id: &'a str,
        tool: &'a str,
        arguments: &'a serde_json::Value,
    ) -> BackendFuture<'a, ApprovalOutcome>;
}

/// A failure the core reports without tearing down the backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    /// Stable machine code, e.g. `provider`, `tool`, `internal`.
    pub code: String,
    /// Human-readable detail.
    pub message: String,
}

/// How a turn ended. Every turn has exactly one outcome.
///
/// The final assistant text is deliberately absent: it reaches the
/// surface through the event stream, so it is never carried twice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnOutcome {
    /// The turn finished; `StopReason` says why, including `EndTurn` for
    /// a normal completion.
    Completed(StopReason),
    /// The turn was cancelled; the handle still resolved.
    Cancelled,
    /// The turn failed.
    Failed(ErrorInfo),
    /// The backend lost the turn without reporting one — edits or
    /// commands may already have run, so do not silently retry.
    Uncertain,
}

impl TurnOutcome {
    /// The outcome in the protocol's stop vocabulary.
    pub fn stop_reason(&self) -> StopReason {
        match self {
            TurnOutcome::Completed(stop) => *stop,
            TurnOutcome::Cancelled => StopReason::Cancelled,
            TurnOutcome::Failed(_) => StopReason::Error,
            TurnOutcome::Uncertain => StopReason::Other,
        }
    }
}

/// A running turn: await [`TurnHandle::outcome`] to learn how it ended.
#[derive(Debug)]
pub struct TurnHandle {
    outcome: oneshot::Receiver<TurnOutcome>,
}

impl TurnHandle {
    /// The sending half a backend keeps, and the handle it returns.
    pub fn channel() -> (TurnCompletion, Self) {
        let (tx, rx) = oneshot::channel();
        (TurnCompletion { tx }, Self { outcome: rx })
    }

    /// Wait for the turn to end. A backend that drops the turn without
    /// reporting reports [`TurnOutcome::Uncertain`].
    pub async fn outcome(self) -> TurnOutcome {
        self.outcome.await.unwrap_or(TurnOutcome::Uncertain)
    }
}

/// Completes a [`TurnHandle`] exactly once.
#[derive(Debug)]
pub struct TurnCompletion {
    tx: oneshot::Sender<TurnOutcome>,
}

impl TurnCompletion {
    pub fn complete(self, outcome: TurnOutcome) {
        let _ = self.tx.send(outcome);
    }
}

/// Why a request was refused before any work started.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    #[error("no session named {0}")]
    NoSession(String),
    #[error("a turn is already running in {0}")]
    Busy(String),
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    /// Steering reached a session with no turn running: there is nothing to
    /// fold the message into, and it is not queued behind the user's back.
    #[error("no turn is running in {0}; send it as a prompt instead")]
    Idle(String),
    #[error("backend is shutting down")]
    ShuttingDown,
    #[error("transport: {0}")]
    Transport(String),
}

/// The backend every surface drives.
///
/// `prompt` returns as soon as a turn is started: updates arrive on the
/// stream from [`AgentBackend::subscribe`] and the handle resolves once.
/// Taking `&self` is what lets a second client cancel or answer an
/// approval while the turn is still running.
pub trait AgentBackend: Send + Sync {
    /// All updates from every session of this backend. Subscribe before
    /// prompting so no update is missed, then route by
    /// [`Envelope::session`].
    fn subscribe(&self) -> broadcast::Receiver<Envelope>;

    /// Start a turn. Updates arrive on the stream; the handle resolves once.
    fn prompt<'a>(
        &'a self,
        request: PromptRequest,
    ) -> BackendFuture<'a, Result<TurnHandle, BackendError>>;

    /// Ask the running turn to stop. Returns immediately; the turn's
    /// handle still resolves.
    fn cancel(&self, session: &str);

    /// Answer the plan the agent offered in `Event::PlanReady`: run it, revise
    /// it with the reader's words, or drop it.
    ///
    /// Declared beside [`AgentBackend::prompt`] rather than beside the
    /// approvals because the three answers are three different turns, not one
    /// tool call going ahead or not. `Run` goes back to the posture the session
    /// held before it entered plan and starts a turn that executes the plan;
    /// `Revise` starts a planning turn with the feedback in front of the model;
    /// `Cancel` starts nothing and leaves the posture and the checklist exactly
    /// as they are.
    ///
    /// The answer is the handle of the turn that started, and `None` when none
    /// did. Nothing here waits: a surface that has no way to ask — a print run,
    /// a terminal with no key for it — simply never calls this, and its turn
    /// ends where the offer arrived instead of blocking on an answer nobody can
    /// give.
    fn plan_decision<'a>(
        &'a self,
        session: &'a str,
        decision: PlanDecision,
    ) -> BackendFuture<'a, Result<Option<TurnHandle>, BackendError>>;

    /// Answer a pending `InteractionRequested`.
    fn resolve_interaction(&self, id: &str, outcome: ApprovalOutcome);

    /// Whether the session has a turn running.
    fn is_busy(&self, session: &str) -> bool;

    /// Fold a message into the turn that is running.
    ///
    /// The in-process backend implements this (`InProcessBackend::steer`): it
    /// queues the text on the agent's steering queue and the turn drains it at
    /// its next round. The default here stays `Unsupported` so a backend that
    /// has not wired a queue says so instead of dropping the message.
    fn steer(&self, session: &str, content: String) -> Result<(), BackendError> {
        let _ = (session, content);
        Err(BackendError::Unsupported("steering"))
    }

    /// Queue a message that becomes its own turn once the running one ends.
    ///
    /// Steering folds into the turn in flight; a follow-up is the next turn,
    /// with its own `turn_started`. Like [`AgentBackend::steer`], the default
    /// is `Unsupported`; `InProcessBackend` implements it and answers `Idle`
    /// when no turn is running.
    fn follow_up(&self, session: &str, content: String) -> Result<(), BackendError> {
        let _ = (session, content);
        Err(BackendError::Unsupported("follow_up"))
    }

    /// Stop all work and release the backend's resources.
    fn shutdown<'a>(&'a self) -> BackendFuture<'a, ()>;
}
