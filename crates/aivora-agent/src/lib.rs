//! The turn loop. Owns context and tool dispatch; knows nothing
//! about terminals or windows. Every tool call goes through the
//! gate, and everything that happens is emitted as a protocol event.
//!
//! Tool calls in one assistant message: their preflight (validate,
//! gate, approval, audit, grant) is sequential and in call order, and
//! only calls with no side effects may then run in parallel, reported
//! back in the order the model asked. A batch holding any effectful
//! call runs entirely sequentially, and a tool may declare itself
//! sequential through [`tools::execution_mode`].
//!
//! Three queues feed a turn: [`Agent::steering`] folds a message the
//! user typed mid-turn into the round that follows, [`Agent::follow_up`]
//! starts a new turn once the current one has answered, and the
//! conversation itself is compacted (see [`compaction`]) when it
//! approaches the model's window or the provider refuses it as too long.
//!
//! Pre-tool hooks and audit: every validated tool call is offered
//! to [`Agent::pre_tool_hook`] before it can run, including calls
//! the gate would allow outright (reads, session grants, `--yes`,
//! full-access). Order per call: the gate's blocklist and deny
//! rules first (no hook can override them), then the hook (its
//! block vetoes a rule/grant/mode allow; its allow is only "no
//! objection"), then grants, mode and the approver. When
//! [`Agent::audit_log_path`] is set, every gate decision is
//! appended there as JSONL; if that write fails, effectful calls
//! (write/bash/web/unknown) are refused fail-closed and purely
//! reading calls proceed with a warning notice.
//!
//! Streaming: when [`Agent::streaming`] is on (the default), model
//! text/thinking deltas are forwarded to the emit callback as
//! `message_chunk` / `thought_chunk` protocol events between
//! `message_started` / `message_ended`, one message id per provider
//! call. Surfaces that only want the final text turn it off and get
//! the plain assembled response instead.
//!
//! Repetition: a tool called again with identical arguments on the 3rd,
//! 5th and 8th consecutive time has a short hint appended to *that*
//! call's result (see [`repeat`]). The call still runs and its real
//! output stays first — the note asks for a different approach, it never
//! refuses or blocks. Poll-style tools, whose work *is* asking again, are
//! skipped, and an earlier result is never rewritten.
//!
//! Stopping short: a turn that ends with a question, a failed command, a failed
//! write, or a change nothing checked gets one more turn carrying
//! [`stall::STALL_NUDGE`], at most [`stall::MAX_STALL_NUDGES`] times for the
//! first three and [`stall::MAX_UNVERIFIED_NUDGES`] for the last (see [`stall`]).
//! It lives in this loop rather than in a surface so every surface has it, and
//! the caps are what keep it a nudge instead of a loop: past them the run keeps
//! the answer it has. A change counts as checked only when a command that checks
//! ran after the last write and exited zero — `ls` is not a check, and neither is
//! `cargo test || true` — and a run whose unverified-work budget is spent ends
//! with a notice saying the work was left unverified rather than passing silently
//! for finished. A turn whose writes are all documentation is not asked at all:
//! there is no test to run for a README. The question is only a stall where it
//! cannot be answered: a run with a reader at the keyboard ends a turn on a
//! question by design, so [`Agent::interactive`] is what a surface sets to say so.
//!
//! Repeated reads: the same read of the same unchanged file is answered from
//! what the turn already holds, with a note saying so, instead of reading the
//! file again (see [`read_cache`]). Anything that can change a file — a write,
//! an edit, a delete, a move, or a `shell` command, which can change any file —
//! drops what the cache held, because a stale answer is worse than a read.
//!
//! Planning: a turn that opens in `plan` mode ends in something to approve
//! rather than in work done, and the loop owes that turn two things. One reminder
//! line, pushed once, when the turn has spent [`plan::TODO_REMINDER_AFTER_CALLS`]
//! calls without writing its steps down, so the plan never arrives as prose
//! nobody can approve. One `plan_ready` event at the end when it did write them,
//! carrying the text it finished with and the steps it recorded, so a surface has
//! the offer whole rather than an answer it has to pair with a tool call (see
//! [`plan`]). The posture is [`Agent::set_mode`]'s: the gate is the only thing
//! that decides under it, and the event it emits is the only thing a label is
//! drawn from.

use aivora_backend::{BackendFuture, CancellationToken, Host, TurnOutcome};
use aivora_gate::{
    classify_tool, CallContext, CallRequest, Decision, Gate, GrantGroup, Mode,
    ToolKind as GateToolKind,
};
use aivora_protocol::{ApprovalOutcome, Event, Role, StopReason, Usage};
use aivora_provider::{
    is_context_overflow_text, ChatOptions, ChatResponse, FinishReason, Message,
    OpenAiCompatibleProvider, StreamEvent, ToolCall,
};
use aivora_tools as tools;
use anyhow::Result;

pub mod compaction;
pub mod plan;
pub mod read_cache;
pub mod repeat;
pub mod stall;

/// The surface a session's extra tools are handed in as, named through this crate
/// because a caller of [`Agent`] already depends on it: one import for the agent
/// and the trait it takes, rather than two crates for one argument.
pub use aivora_tools::ExtraTools;
pub use compaction::{
    CompactionError, CompactionReport, CompactionSettings, CompactionState, CompactionTrigger,
    SUMMARY_MAX_TOKENS,
};

/// What one compaction did, and where the running turn's request ended up.
///
/// The index travels with the report because a turn that compacts more than once
/// cannot carry the one it started with: the history is shorter, and a second cut
/// through the old index would land past the request — or on the summary that now
/// stands where the request used to be.
struct Compacted {
    report: CompactionReport,
    /// The request's index in the history as the cut left it.
    turn_start: usize,
}

/// How many times a length-truncated reply is auto-continued.
const MAX_CONTINUATIONS: usize = 3;
const CONTINUE_PROMPT: &str =
    "Your previous message was cut off by the output limit. Continue exactly where it stopped, without repeating anything.";

/// The approver's answer to a gate `ask`. `Always` additionally
/// records a session grant for the tool's grant group (file edits /
/// bash / web) when it has one, so later calls in that group stop
/// asking; for tools without a group it behaves like `Once`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    Once,
    Always,
    Deny,
}

/// How the tool calls of one assistant message are executed.
///
/// The preflight — validate, gate, approvals, audit, grants — is always
/// sequential and in the order the model called: two approvals must never be
/// in flight at once (the surface holds one box, the gate mutates grants one
/// at a time), and the events must read in call order. Only the execution of
/// calls that are already allowed runs concurrently, and only for calls with
/// no side effects; see [`Agent::tool_execution`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolExecutionMode {
    /// Prepare, run and finish each call before the next one starts.
    Sequential,
    /// Prepare in order, run allowed read-only calls together, then report
    /// every result in the order the model asked for.
    #[default]
    Parallel,
}

/// How many queued steering messages one step takes.
///
/// A steering message is a user message that arrives while a turn runs; the
/// turn folds it into the conversation instead of starting another one. This is
/// loop's [`QueueMode`]: `OneAtATime` (the default) hands the model one message
/// per round, `All` hands it everything queued so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueueMode {
    /// Take every queued message in one go.
    All,
    /// Take one message per round, in arrival order.
    #[default]
    OneAtATime,
}

/// The queue steering messages land in, shared with whoever accepts them.
///
/// A surface cannot reach the agent while a turn holds it, so the queue is a
/// handle: an `Arc<Mutex<..>>` that a backend clones and pushes into from
/// another task, and the turn drains at its next round.
#[derive(Debug, Clone, Default)]
pub struct SteeringQueue {
    inner: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
}

impl SteeringQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue one user message. It is picked up at the next round, never mid
    /// model call: a request already sent cannot be changed.
    pub fn push(&self, text: impl Into<String>) {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push_back(text.into());
    }

    pub fn is_empty(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty()
    }

    /// Take what this round gets, in arrival order.
    fn drain(&self, mode: QueueMode) -> Vec<String> {
        let mut queue = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match mode {
            QueueMode::All => queue.drain(..).collect(),
            QueueMode::OneAtATime => queue.pop_front().into_iter().collect(),
        }
    }

    /// Drop everything still queued and report how much went. A finished turn
    /// does this, so a message meant for it cannot surface in the next one.
    pub fn clear(&self) -> usize {
        let mut queue = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let dropped = queue.len();
        queue.clear();
        dropped
    }
}

/// What one tool call produced, and whether it asks the turn to stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallOutcome {
    pub id: String,
    pub name: String,
    pub ok: bool,
    pub output: String,
    /// `Some(true)` asks the loop to stop after this batch. It only counts
    /// when every call in the batch agrees; `None` is "no opinion".
    pub terminate: Option<bool>,
}

/// Patches one call's outcome before it is emitted: the after-tool hook.
pub type AfterToolCallHook = Box<dyn FnMut(&mut ToolCallOutcome) + Send>;

/// Whether the batch asked the turn to stop: non-empty and unanimous, the
/// all-agree rule loop uses. One `None` or `Some(false)` keeps the turn going.
pub fn should_terminate_tool_batch(outcomes: &[ToolCallOutcome]) -> bool {
    !outcomes.is_empty()
        && outcomes
            .iter()
            .all(|outcome| outcome.terminate == Some(true))
}

/// Whether a call has no side effects, so running it beside another is safe.
/// Anything unknown is treated as effectful.
fn is_read_only(name: &str) -> bool {
    matches!(
        classify_tool(name),
        GateToolKind::Read | GateToolKind::Search | GateToolKind::List
    )
}

/// A pre-tool hook's answer for one validated tool call.
/// `Allow` means "no objection" — the gate still decides (rules,
/// grants, mode, approver), so a hook cannot wave a call past a
/// deny rule or an ask prompt. `Block` vetoes the call even when
/// the gate would have allowed it; only the hard blocklist and
/// deny rules outrank it, and those deny anyway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreToolVerdict {
    Allow,
    Block(String),
}

/// Callback invoked for every validated tool call, before the
/// gate's grant/mode/approver layers. See the module docs for the
/// exact order against blocklist and deny rules.
///
/// It receives the turn's cancellation flag so a command hook can stop
/// when the user cancels instead of sitting out its own timeout.
pub type PreToolHook = Box<
    dyn FnMut(&str, &serde_json::Value, &std::sync::atomic::AtomicBool) -> PreToolVerdict + Send,
>;

/// Per-turn tallies: what the turn did beyond producing text.
/// Surfaces use these for exit codes and summaries: e.g. a `--print`
/// run whose final text is empty (`empty_final`) after tools ran is a
/// failure even though the turn itself completed.
#[derive(Debug, Clone, Default)]
pub struct TurnStats {
    /// Tool calls that passed validation and the gate and executed
    /// (whether they succeeded or returned an error).
    pub tools_run: usize,
    /// Tool calls refused by the gate / approver.
    pub tools_denied: usize,
    /// Tool results reported back as errors, including calls whose
    /// arguments failed validation and never executed.
    pub tool_errors: usize,
    /// Auto-continuations after length-truncated replies.
    pub continuations: usize,
    /// Final text is empty or whitespace only.
    pub empty_final: bool,
}

/// What one turn did: how it ended, its final text, and the tallies.
///
/// The contract's [`aivora_backend::TurnOutcome`] carries no text —
/// surfaces read it from the event stream — but the in-process path
/// returns it here as well, because `--print` has no stream to read.
#[derive(Debug, Clone)]
pub struct TurnReport {
    pub outcome: TurnOutcome,
    pub text: String,
    pub stats: TurnStats,
}

impl TurnReport {
    /// The outcome in the protocol's stop vocabulary.
    pub fn stop(&self) -> StopReason {
        self.outcome.stop_reason()
    }
}

pub struct Agent {
    pub provider: OpenAiCompatibleProvider,
    pub gate: Gate,
    /// Cap on tool rounds in one turn. `None` means no cap: the turn runs as
    /// long as the model keeps calling tools, which is what loop does.
    pub max_rounds: Option<usize>,
    /// Whether a batch's allowed calls may run side by side. Default
    /// [`ToolExecutionMode::Parallel`], and even then a batch holding any
    /// effectful call runs sequentially: later calls may depend on earlier
    /// writes.
    pub tool_execution: ToolExecutionMode,
    /// Wall-clock budget for one user turn, tools included. `None` (default)
    /// means no budget; on elapse the turn stops and reports a timeout.
    pub run_budget: Option<std::time::Duration>,
    /// How many times one session is nudged on after it stopped short for the
    /// reasons that are about what it said; see [`stall`]. Defaults to
    /// [`stall::MAX_STALL_NUDGES`], and 0 ends every session where the model
    /// ended it.
    ///
    /// A turn that changed a file and proved nothing has its own budget, three
    /// per session ([`stall::MAX_UNVERIFIED_NUDGES`]), because it is a different
    /// question: this one asks whether the turn stopped where it should have,
    /// that one whether the work was ever checked.
    pub stall_nudges: usize,
    /// Whether a person is at the other end of this run: reading as it answers,
    /// able to type back. False by default, which is the reading a run nobody is
    /// watching has and the one the nudge is safest for.
    ///
    /// It changes one rule (see [`stall::StallNudge::with_interactive`]): a turn
    /// that ends by asking the reader something is a finished turn here, because
    /// the answer is one keystroke away, and a stall in a headless run, because
    /// there is nobody to give it. A surface sets it for the runs it drives —
    /// the full screen and a REPL on a terminal are interactive, `--print` and a
    /// REPL reading a pipe are not.
    pub interactive: bool,
    /// Called once per tool call, before its result is emitted, so a surface
    /// can patch the outcome or ask the batch to stop (see
    /// [`ToolCallOutcome::terminate`]).
    pub after_tool_call: Option<AfterToolCallHook>,
    /// User messages arriving while a turn runs. The turn folds them into the
    /// conversation at its next round instead of making the user wait for a
    /// new turn, the way loop drains `pending_messages`.
    pub steering: SteeringQueue,
    /// How many queued steering messages one round takes.
    pub queue_mode: QueueMode,
    /// Messages that arrived while a turn was answering but belong to the
    /// *next* turn: they run once the current one has ended, each as its own
    /// user turn with its own `turn_started`.
    pub follow_up: SteeringQueue,
    /// How many queued follow-up messages start a turn at a time.
    pub follow_up_mode: QueueMode,
    /// The model's context window, in tokens. `None` (default) means unknown,
    /// and unknown means no automatic compaction: guessing a window is how a
    /// conversation gets summarised for no reason. A surface that resolved a
    /// window from the flags, the endpoint's `/models` listing or a table sets
    /// it here, and the compaction threshold follows it.
    pub context_window: Option<u32>,
    /// How much of the tool surface this turn advertises. [`tools::ToolSet::Full`]
    /// (the default) is every tool this build has; `Core` is the reading,
    /// editing and searching subset, for comparing the two on real work.
    ///
    /// It is read in two places that must agree: the definitions sent with every
    /// request, and the check that refuses a call the surface does not offer.
    pub tool_set: tools::ToolSet,
    /// Tools this session has beyond the built-in surface: an MCP server's
    /// table, which is only known once a server has answered.
    ///
    /// `None` (the default) is the built-in surface alone. When it is set, the
    /// extra definitions are advertised beside the built-in ones in every set —
    /// `Core` included, because these tools are not part of the static list the
    /// two sets divide — and a call by one of their names is dispatched to them
    /// instead of to this crate's dispatch. They pass the same preflight, the
    /// same gate and the same reporting as any other call; nothing here is a
    /// route around either.
    pub extra_tools: Option<std::sync::Arc<dyn tools::ExtraTools>>,
    /// When and how much to compact.
    pub compaction: CompactionSettings,
    /// Session id copied onto gate decision records, when the
    /// surface has one.
    pub session_id: Option<String>,
    /// Pre-tool hook, invoked for every validated tool call.
    /// `None` (default) means no hook.
    pub pre_tool_hook: Option<PreToolHook>,
    /// JSONL file every gate decision is appended to (the audit
    /// log). `None` (default) keeps decisions in memory only.
    /// A write failure refuses effectful calls fail-closed.
    pub audit_log_path: Option<std::path::PathBuf>,
    /// Forward model deltas as chunk events (default true). Turn
    /// off for surfaces that only render the final text.
    pub streaming: bool,
    /// Report of the most recent turn, for callers using the
    /// text-only `run_turn`.
    pub last_outcome: Option<TurnReport>,
    /// Explicit working directory for tools; never the process cwd.
    pub cwd: std::path::PathBuf,
    /// Cooperative cancellation for the running turn.
    pub cancel: CancellationToken,
    turn: u64,
    message_seq: u64,
    /// Identical calls in a row within the current turn; see [`repeat`].
    repeat: repeat::RepeatCounter,
    /// The turn as a planning turn sees it: how many calls it has spent, and the
    /// plan it wrote down; see [`plan`]. Opened when the turn opens, because the
    /// posture that decides whether there is a plan at all is the one the turn
    /// started under.
    plan: plan::PlanTurn,
    /// What the turn that just ran left behind, for the stall nudge.
    signals: stall::TurnSignals,
    /// The nudge budgets of this session, which is the whole of it and not one
    /// request: built per request it would start again at zero every time the
    /// user typed, and a model that never checks its work would be nudged for as
    /// long as somebody kept typing. So the one object lives here and
    /// [`Self::run_turn_then_follow_ups`] only retunes it from the policy fields
    /// a surface may have set since.
    stall_nudge: stall::StallNudge,
    /// Reads the run already has, so a second identical one costs nothing; see
    /// [`read_cache`].
    read_cache: read_cache::ReadCache,
    /// What the turn before this one cost, in the words the model is handed it:
    /// one more user message, added when the next turn opens.
    ///
    /// A sentence rather than five numbers because the surface that measured them
    /// is the one that owns the wording — the same value it drew its line from —
    /// and this crate has no business inventing a second spelling of `1.2k`. What
    /// arrives here is put in the conversation and nowhere else: it is not part of
    /// the system prompt, which is the cached prefix of every request and would be
    /// billed again in full if a number that changes were written into it, and it
    /// is not announced to the surface, which would draw a prompt bubble carrying
    /// words the reader never typed.
    turn_note: Option<String>,
}

impl Agent {
    /// `max_rounds` is the cap the user asked for, or `None` for no cap. A cap
    /// of 0 is not a mode (the config loader rejects it): it would be a turn
    /// that can never call a tool.
    pub fn new(provider: OpenAiCompatibleProvider, max_rounds: Option<usize>) -> Self {
        Self {
            provider,
            gate: Gate::default(),
            max_rounds: max_rounds.filter(|rounds| *rounds > 0),
            tool_execution: ToolExecutionMode::default(),
            run_budget: None,
            stall_nudges: stall::MAX_STALL_NUDGES,
            interactive: false,
            after_tool_call: None,
            steering: SteeringQueue::new(),
            queue_mode: QueueMode::default(),
            follow_up: SteeringQueue::new(),
            follow_up_mode: QueueMode::default(),
            context_window: None,
            tool_set: tools::ToolSet::default(),
            extra_tools: None,
            compaction: CompactionSettings::default(),
            session_id: None,
            pre_tool_hook: None,
            audit_log_path: None,
            streaming: true,
            last_outcome: None,
            cwd: std::env::current_dir().unwrap_or_default(),
            cancel: CancellationToken::new(),
            turn: 0,
            message_seq: 0,
            repeat: repeat::RepeatCounter::new(),
            plan: plan::PlanTurn::default(),
            signals: stall::TurnSignals::default(),
            stall_nudge: stall::StallNudge::new(stall::MAX_STALL_NUDGES),
            read_cache: read_cache::ReadCache::new(),
            turn_note: None,
        }
    }

    /// Hand over what the turn that just ended cost, or `None` to hand over
    /// nothing, for the next turn to read.
    ///
    /// The words are the surface's: it measured the turn and it wrote the line the
    /// reader saw, so a note written here instead would be a second sentence
    /// saying the same numbers a second way. It is read once and dropped, so a
    /// turn that runs while the next one is starting cannot be described by
    /// numbers from two turns back.
    pub fn set_turn_note(&mut self, note: Option<String>) {
        self.turn_note = note;
    }

    /// Change the posture the gate decides every following tool call under, and
    /// say so, so the label that reads `full-access` and the gate that allows a
    /// write are one fact told once.
    ///
    /// Callable between turns, and meant for exactly that: the gate belongs to
    /// the turn it is deciding, so whoever changes it changes the terms of calls
    /// the reader has not seen decided yet. A surface reacting to a plan calls
    /// this on the boundary the plan arrived on, which is why the sink is an
    /// argument rather than something the turn hands back later.
    ///
    /// The event is the whole of the change. Its word is the gate's own spelling
    /// of the posture ([`Mode::as_str`]), so the five names are written down in
    /// one place and a surface draws what it is told instead of keeping a copy
    /// that can disagree with the gate. It is emitted even when the mode is the
    /// one already set: a reader asking for the posture they are in gets the same
    /// line back, and a surface that missed an event has a way to be told again.
    pub fn set_mode(&mut self, mode: Mode, emit: &mut (dyn FnMut(Event) + Send)) {
        self.gate.set_mode(mode);
        emit(Event::ModeChanged {
            mode: mode.as_str().to_string(),
        });
    }

    /// Install a fresh cancellation token for the turn about to run and
    /// hand it back, so a cancel meant for the previous turn cannot leak
    /// into this one. The caller races the returned token against Ctrl+C.
    pub fn begin_turn(&mut self) -> CancellationToken {
        self.cancel = CancellationToken::new();
        self.cancel.clone()
    }

    /// The definitions this session advertises: the built-in set it was asked
    /// for, then whatever the extra surface offers.
    ///
    /// The extra definitions are appended wholesale, in both sets. The two sets
    /// divide a list this build owns, and a server's table is not on it: dropping
    /// MCP tools from a `Core` run would leave the model with the tools of a
    /// smaller build rather than with fewer of the tools it has.
    ///
    /// Public because the token count of a request is read outside the turn —
    /// the footer's gauge counts the same schema the next request sends — and two
    /// places counting two different surfaces would disagree by exactly the
    /// tools that were added.
    pub fn tool_definitions(&self) -> Vec<serde_json::Value> {
        let mut definitions = self.tool_set.definitions();
        if let Some(extra) = &self.extra_tools {
            definitions.extend(extra.definitions());
        }
        definitions
    }

    /// Whether the extra surface answers for `name`.
    fn is_extra_tool(&self, name: &str) -> bool {
        self.extra_tools
            .as_ref()
            .is_some_and(|extra| extra.names().iter().any(|known| known == name))
    }

    /// The extra surface that answers for `name`, cloned out so the call can
    /// borrow it across an await without borrowing this agent.
    ///
    /// A name this session's built-in set has is the built-in tool's, whatever an
    /// extra surface also answers to: the built-in tools are what a saved history,
    /// a config rule and the read cache were all written against, so an MCP server
    /// cannot take one of their names by offering it.
    fn extra_tool_for(&self, name: &str) -> Option<std::sync::Arc<dyn tools::ExtraTools>> {
        if self.tool_set.contains(name) {
            return None;
        }
        let extra = self.extra_tools.as_ref()?;
        extra
            .names()
            .iter()
            .any(|known| known == name)
            .then(|| extra.clone())
    }

    /// Install the pre-tool hook (see [`PreToolVerdict`]).
    pub fn set_pre_tool_hook(
        &mut self,
        hook: impl FnMut(&str, &serde_json::Value, &std::sync::atomic::AtomicBool) -> PreToolVerdict
            + Send
            + 'static,
    ) {
        self.pre_tool_hook = Some(Box::new(hook));
    }

    /// Append every gate decision to `path` as JSONL.
    pub fn set_audit_log_path(&mut self, path: Option<std::path::PathBuf>) {
        self.audit_log_path = path;
    }

    /// Run one user turn and return only the final text.
    /// See `run_turn_detailed` for the full outcome.
    pub async fn run_turn(
        &mut self,
        history: &mut Vec<Message>,
        user_input: &str,
        emit: &mut (dyn FnMut(Event) + Send),
        approve: &mut dyn FnMut(&str, &serde_json::Value) -> Approval,
    ) -> Result<String> {
        Ok(self
            .run_turn_detailed(history, user_input, emit, approve)
            .await?
            .text)
    }

    /// Run one user turn against `history` (mutated in place so the
    /// caller can persist it). `emit` receives protocol events;
    /// `approve` is asked when the gate says Ask and somebody is
    /// available to answer (see `Gate::set_approver_available`).
    pub async fn run_turn_detailed(
        &mut self,
        history: &mut Vec<Message>,
        user_input: &str,
        emit: &mut (dyn FnMut(Event) + Send),
        approve: &mut dyn FnMut(&str, &serde_json::Value) -> Approval,
    ) -> Result<TurnReport> {
        // Legacy closure surface, adapted to the async Host trait.
        type Approver<'a> = &'a mut dyn FnMut(&str, &serde_json::Value) -> Approval;
        struct ClosureHost<'a> {
            approve: std::sync::Mutex<Approver<'a>>,
        }
        // SAFETY: the closure is only ever called from this turn's
        // future; the Mutex serialises access.
        unsafe impl Send for ClosureHost<'_> {}
        unsafe impl Sync for ClosureHost<'_> {}
        impl Host for ClosureHost<'_> {
            fn interact<'a>(
                &'a self,
                _id: &'a str,
                tool: &'a str,
                arguments: &'a serde_json::Value,
            ) -> BackendFuture<'a, ApprovalOutcome> {
                let outcome = match (self.approve.lock().unwrap())(tool, arguments) {
                    Approval::Once => ApprovalOutcome::Once,
                    Approval::Always => ApprovalOutcome::Always,
                    Approval::Deny => ApprovalOutcome::Deny,
                };
                Box::pin(async move { outcome })
            }
        }
        let host = ClosureHost {
            approve: std::sync::Mutex::new(approve),
        };
        self.run_turn_host(history, user_input, emit, &host).await
    }

    /// One user turn, with the run budget applied around it when one is set.
    ///
    /// The budget is wall clock: model calls, tool calls and a pending
    /// approval all count, the way loop's `run_budget_ms` covers the whole
    /// run. When it expires the turn is cancelled (in-flight tools see the
    /// token), any tool call left without an answer is answered with the
    /// timeout text so the history stays a valid pairing, and the turn reports
    /// [`TurnOutcome::Failed`] with `run_budget timeout after {ms}ms`.
    pub async fn run_turn_host(
        &mut self,
        history: &mut Vec<Message>,
        user_input: &str,
        emit: &mut (dyn FnMut(Event) + Send),
        host: &dyn Host,
    ) -> Result<TurnReport> {
        let Some(budget) = self.run_budget else {
            return self
                .run_turn_then_follow_ups(history, user_input, emit, host)
                .await;
        };
        let millis = budget.as_millis();
        let attempt = tokio::time::timeout(
            budget,
            self.run_turn_then_follow_ups(history, user_input, emit, host),
        )
        .await;
        match attempt {
            Ok(report) => report,
            Err(_) => {
                // Stop anything still in flight before touching history: a
                // tool that honours the token winds down on its own.
                self.cancel.cancel();
                // Out of budget ends the work, so a queued follow-up will never
                // run: drop it and say so rather than leaving it to surface in
                // some later turn.
                self.discard_follow_ups(emit);
                let message = format!("run_budget timeout after {millis}ms");
                repair_orphan_tool_calls(history, &message);
                let stats = self.last_stats();
                Ok(self.finish_failed(
                    emit,
                    self.turn,
                    message,
                    stats.tools_run,
                    stats.tools_denied,
                    stats.tool_errors,
                    stats.continuations,
                ))
            }
        }
    }

    /// One turn, then one more for every follow-up message that arrived while
    /// it ran.
    ///
    /// Follow-up is loop's second queue, kept apart from steering on purpose:
    /// a steered message is folded into the turn that is running, while a
    /// follow-up is work for *after* it — its `turn_started` is emitted only
    /// once the previous turn has ended, so the transcript reads in order.
    /// A turn that was cancelled, failed or ran out of budget does not drain
    /// the queue at all: the user stopping is not a reason to start more work.
    ///
    /// A turn that finished with the work still open gets one more run of its
    /// own, carrying [`stall::STALL_NUDGE`], but only when nothing the user
    /// typed is waiting: a message from the reader outranks a nudge, and a run
    /// spends at most [`stall::MAX_STALL_NUDGES`] of them per request. A run with
    /// somebody reading it does not treat a question as work still open; see
    /// [`Agent::interactive`].
    async fn run_turn_then_follow_ups(
        &mut self,
        history: &mut Vec<Message>,
        user_input: &str,
        emit: &mut (dyn FnMut(Event) + Send),
        host: &dyn Host,
    ) -> Result<TurnReport> {
        // The budgets are the session's, not this request's: retune them from the
        // policy fields rather than building a fresh nudge, which would hand out
        // a second budget for the same session.
        self.stall_nudge.set_max(self.stall_nudges);
        self.stall_nudge.set_interactive(self.interactive);
        // The request the run was started with decides one of the stall rules:
        // a nudge asks for a check in its own words, and once it has replaced the
        // request, judging the nudge would make every turn look like it was asked
        // to verify something.
        self.signals = stall::TurnSignals::for_request(user_input);
        let mut report = match self.run_turn_inner(history, user_input, emit, host).await {
            Ok(report) => report,
            Err(error) => {
                // A provider failure ends the work as surely as a cancel does:
                // a queue waiting for a turn that never finished is thrown
                // away, and said so.
                self.discard_follow_ups(emit);
                return Err(error);
            }
        };
        loop {
            if !matches!(report.outcome, TurnOutcome::Completed(_)) {
                self.discard_follow_ups(emit);
                return Ok(report);
            }
            let queued = self.follow_up.drain(self.follow_up_mode);
            if queued.is_empty() {
                // Nothing typed by the user is waiting, so a turn that stopped
                // short is the only work left. A capped, refused or repeating
                // turn is not one: it said what it had to say.
                if !self.nudgeable(&report) {
                    return Ok(report);
                }
                let Some(message) = self.stall_nudge.next_message(&self.signals) else {
                    // At the cap the run keeps the answer it has — but a run that
                    // ran out of asks for a passing check has to say so, or the
                    // answer reads as finished when nothing was ever checked.
                    if let Some(text) = self.stall_nudge.unverified_notice(&self.signals) {
                        emit(Event::notice(text));
                    }
                    return Ok(report);
                };
                emit(Event::notice(format!(
                    "continuing the run ({}/{}): {}",
                    self.stall_nudge.used(),
                    self.stall_nudge.max(),
                    self.stall_nudge.reason()
                )));
                self.signals = self.signals.next_turn();
                report = match self.run_turn_inner(history, message, emit, host).await {
                    Ok(report) => report,
                    Err(error) => {
                        self.discard_follow_ups(emit);
                        return Err(error);
                    }
                };
                continue;
            }
            for next in queued {
                // A message the user typed is a request of its own, so it is
                // judged as one.
                self.signals = stall::TurnSignals::for_request(&next);
                report = match self.run_turn_inner(history, &next, emit, host).await {
                    Ok(report) => report,
                    Err(error) => {
                        self.discard_follow_ups(emit);
                        return Err(error);
                    }
                };
                if !matches!(report.outcome, TurnOutcome::Completed(_)) {
                    self.discard_follow_ups(emit);
                    return Ok(report);
                }
            }
        }
    }

    /// Whether a finished turn is the kind the stall nudge is for.
    ///
    /// Only an ordinary end: a turn the output limit cut off, the round cap
    /// stopped, the model refused or the repeat guard ended said all it is going
    /// to say, and asking it again spends tokens to be told the same thing.
    fn nudgeable(&self, report: &TurnReport) -> bool {
        matches!(report.outcome, TurnOutcome::Completed(StopReason::EndTurn))
    }

    /// Throw away queued follow-ups after a turn that did not complete, and
    /// say so: a message the user typed should never vanish silently.
    fn discard_follow_ups(&self, emit: &mut (dyn FnMut(Event) + Send)) {
        let dropped = self.follow_up.clear();
        if dropped > 0 {
            emit(Event::notice(format!(
                "dropped {dropped} queued follow-up message(s): the turn did not finish"
            )));
        }
    }

    /// Stats of the turn that just ran, when it got far enough to report
    /// nothing else: the budget path uses them so the report is not a lie.
    fn last_stats(&self) -> TurnStats {
        self.last_outcome
            .as_ref()
            .map(|report| report.stats.clone())
            .unwrap_or_default()
    }

    /// Turn loop with async host interaction: approval awaits
    /// `host.interact(..)` racing the cancellation token, so no
    /// thread is held while the user decides.
    async fn run_turn_inner(
        &mut self,
        history: &mut Vec<Message>,
        user_input: &str,
        emit: &mut (dyn FnMut(Event) + Send),
        host: &dyn Host,
    ) -> Result<TurnReport> {
        self.turn += 1;
        let turn = self.turn;
        // A repeat is a repeat within this run: the previous turn's last call
        // may have been identical without anything looping.
        self.repeat.reset();
        // Whether this turn is a planning turn, and how far it has got, is read
        // from the posture it opens under. A posture changed between turns is a
        // fact about this one; a change while it runs is one its calls were not
        // decided under, and `set_mode` cannot reach the gate of a turn anyway.
        self.plan = plan::PlanTurn::open(self.gate.mode());
        emit(Event::TurnStarted { turn });
        emit(Event::UserMessage {
            text: user_input.to_string(),
        });
        history.push(Message::user(user_input));
        // Where this turn began, exactly: a steered message arrives later as a
        // user message too, so recomputing this from the history would drift
        // onto the steering and let a compaction summarise the real request.
        let mut turn_start = history.len() - 1;
        // What the turn before this one cost, as the surface last measured it:
        // one more user message, at the end of this turn's context, so the model
        // reads the numbers of the turn it just finished rather than of the one it
        // is answering.
        //
        // Nothing is emitted for it. A stall nudge goes into the same conversation
        // the same way, but a nudge is a request the model must act on and this is
        // a fact about the run — a prompt bubble carrying it would read as
        // something the reader typed, and the page already said these numbers in
        // the line under the turn they belong to. It is added after `turn_start`
        // is taken, so the anchor of this turn stays the user's own message.
        if let Some(note) = self.turn_note.take() {
            history.push(Message::user(&note));
        }

        let mut tools_run = 0usize;
        let mut tools_denied = 0usize;
        let mut tool_errors = 0usize;
        let mut continuations = 0usize;
        // This turn's compaction budget and token-estimate anchor.
        let mut compaction = CompactionState::default();

        // The surface this turn advertises. A call to anything outside it is
        // refused as an unknown tool, so the advertisements and the refusals are
        // one decision made in one place — the same one the extra surface is
        // read from.
        let tool_defs = self.tool_definitions();
        // One turn runs as long as the model keeps calling tools. A cap, when
        // the user set one, ends it early and the final call below lets the
        // model summarize with no tools. With no cap the only exits are the
        // model answering, a cancel, and a provider error.
        let mut round = 0usize;
        loop {
            if self.max_rounds.is_some_and(|cap| round >= cap) {
                break;
            }
            // A message that arrived while the last round ran is part of this
            // turn, not the next one: fold it in before asking the model.
            self.inject_steering(history, emit);
            round += 1;
            if self.cancel.is_cancelled() {
                return Ok(self.finish_cancelled(
                    emit,
                    turn,
                    tools_run,
                    tools_denied,
                    tool_errors,
                    continuations,
                ));
            }
            // Compact before asking when the conversation has reached the
            // window's reserve, the way loop's threshold check runs first.
            self.compact_before_request(
                history,
                emit,
                &mut compaction,
                &tool_defs,
                &mut turn_start,
            )
            .await;
            // A cancel during the request drops the connection, so this
            // returns immediately with nothing to record.
            let answered = match self
                .chat_recovering(history, &tool_defs, emit, &mut compaction, &mut turn_start)
                .await
            {
                Ok(value) => value,
                // A provider failure ends the turn, but the history still has
                // to be a valid pairing for whatever runs next, and a message
                // steered into a turn that is over belongs to no one.
                Err(error) => {
                    self.steering.clear();
                    repair_orphan_tool_calls(history, &format!("provider error: {error:#}"));
                    return Err(error);
                }
            };
            let Some((resp, prefix, used, still_truncated)) = answered else {
                return Ok(self.finish_cancelled(
                    emit,
                    turn,
                    tools_run,
                    tools_denied,
                    tool_errors,
                    continuations,
                ));
            };
            continuations += used;
            if let Some(usage) = &resp.usage {
                compaction.record_usage(history.len(), usage);
            }
            // Nothing of this response is in the transcript yet, so a
            // cancel here leaves no orphan tool call behind.
            if self.cancel.is_cancelled() {
                return Ok(self.finish_cancelled(
                    emit,
                    turn,
                    tools_run,
                    tools_denied,
                    tool_errors,
                    continuations,
                ));
            }
            let mut text = format!("{}{}", prefix, resp.content.clone().unwrap_or_default());

            if resp.tool_calls.is_empty() {
                // A refusal often carries its text outside `content`;
                // surface it rather than reporting an empty reply.
                match &resp.refusal {
                    Some(refusal) if text.trim().is_empty() => {
                        text = refusal.clone();
                    }
                    _ => {}
                }
                let stop = if still_truncated {
                    "max_tokens"
                } else {
                    stop_string(&resp.finish_reason)
                };
                // The model thinks it is done, but a message arrived while it
                // was answering: answer that instead of ending. loop's
                // `while has_more_tool_calls || !pending_messages.is_empty()`
                // does the same.
                if self.inject_steering(history, emit) {
                    continue;
                }
                return Ok(self.finish(
                    history,
                    emit,
                    turn,
                    text,
                    stop,
                    tools_run,
                    tools_denied,
                    tool_errors,
                    continuations,
                ));
            }

            // A length-truncated reply's tool calls may carry
            // incomplete argument JSON: never execute them. Answer
            // each with an error so the model can re-issue the
            // complete call next round (the round cap still bounds
            // this, and the final tool-less call then summarises).
            if resp.is_truncated() {
                emit(Event::notice(
                    concat!(
                        "reply hit the output limit with tool calls pending; ",
                        "not executing possibly-truncated calls"
                    )
                    .to_string(),
                ));
                let raw = resp
                    .raw_tool_calls
                    .clone()
                    .unwrap_or_else(|| synthesize_raw_tool_calls(&resp));
                let content = if text.is_empty() { None } else { Some(text) };
                history.push(
                    Message::assistant_tool_calls(content, raw)
                        .with_reasoning_content(resp.reasoning_content.clone()),
                );
                for call in &resp.tool_calls {
                    tool_errors += 1;
                    let result = concat!(
                        "not executed: the reply was cut off by the ",
                        "output limit, so this tool call may be incomplete. ",
                        "Re-issue the complete tool call."
                    )
                    .to_string();
                    emit(Event::ToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    });
                    emit(Event::ToolResult {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        ok: false,
                        output: result.clone(),
                    });
                    history.push(Message::tool_result(&call.id, &result));
                }
                continue;
            }

            // Echo the assistant turn with its raw tool_calls first,
            // then answer every call by id, in order. Strict providers
            // (DeepSeek included) 400 if this pairing is broken. If a
            // provider parsed calls but dropped the raw array,
            // rebuild an equivalent one rather than orphan results.
            // Reasoning text rides along: thinking-mode endpoints
            // require it back on tool-call turns.
            let raw = resp
                .raw_tool_calls
                .clone()
                .unwrap_or_else(|| synthesize_raw_tool_calls(&resp));
            let content = if text.is_empty() { None } else { Some(text) };
            history.push(
                Message::assistant_tool_calls(content, raw)
                    .with_reasoning_content(resp.reasoning_content.clone()),
            );

            let calls = resp.tool_calls.clone();
            let batch = self
                .run_tool_batch(turn, &calls, history, emit, host)
                .await?;
            tools_run += batch.tools_run;
            tools_denied += batch.tools_denied;
            tool_errors += batch.tool_errors;
            if batch.cancelled {
                return Ok(self.finish_cancelled(
                    emit,
                    turn,
                    tools_run,
                    tools_denied,
                    tool_errors,
                    continuations,
                ));
            }
            // A call ended the batch on its own: the turn stops with the reason
            // that call named, and the model is not asked again.
            if let Some((stop, notice)) = batch.stop {
                return Ok(self.finish_stopped(
                    emit,
                    turn,
                    stop,
                    notice,
                    tools_run,
                    tools_denied,
                    tool_errors,
                    continuations,
                ));
            }
            // A planning turn that has spent its opening calls reading and written
            // nothing down is told once, here, while the turn still has calls
            // left: the reminder is worth nothing if it only arrives with the
            // answer, because a turn nobody answers again never reads it. It is a
            // bare message rather than an emitted user turn, so it reaches the
            // model without drawing a prompt nobody typed.
            if let Some(line) = self.plan.reminder() {
                history.push(Message::user(line));
            }
            // Every call in the batch asked for the turn to stop: do not ask
            // the model again. loop reports this as an ordinary turn end.
            if should_terminate_tool_batch(&batch.outcomes) {
                return Ok(self.finish_terminated(
                    emit,
                    turn,
                    tools_run,
                    tools_denied,
                    tool_errors,
                    continuations,
                ));
            }
        }

        // The cap was asked for and reached: one last call without tools so
        // the model can summarize instead of being cut off mid-task. It carries
        // no tool schema, and a compaction here sends the same empty one, so the
        // summary request stays the cache-friendly copy of that call.
        self.compact_before_request(history, emit, &mut compaction, &[], &mut turn_start)
            .await;
        let answered = match self
            .chat_recovering(history, &[], emit, &mut compaction, &mut turn_start)
            .await
        {
            Ok(value) => value,
            Err(error) => {
                self.steering.clear();
                repair_orphan_tool_calls(history, &format!("provider error: {error:#}"));
                return Err(error);
            }
        };
        let Some((resp, prefix, used, _still_truncated)) = answered else {
            return Ok(self.finish_cancelled(
                emit,
                turn,
                tools_run,
                tools_denied,
                tool_errors,
                continuations,
            ));
        };
        continuations += used;
        if let Some(usage) = &resp.usage {
            compaction.record_usage(history.len(), usage);
        }
        let mut text = format!("{}{}", prefix, resp.content.clone().unwrap_or_default());
        match &resp.refusal {
            Some(refusal) if text.trim().is_empty() => {
                text = refusal.clone();
            }
            _ => {}
        }
        Ok(self.finish(
            history,
            emit,
            turn,
            text,
            "max_rounds",
            tools_run,
            tools_denied,
            tool_errors,
            continuations,
        ))
    }

    /// Compact before a request when the estimate has reached the window's
    /// reserve. A failure here is reported and the request still goes out: a
    /// conversation that cannot be summarised is better than no answer at all.
    ///
    /// Two phases, and the cheap one goes first.
    ///
    /// Older tool output is pulled down in place, which asks nobody anything and
    /// costs no tokens, so it neither counts against the turn's compaction budget
    /// nor can fail. It is also usually the whole answer: the file contents a
    /// turn has finished with are what makes it grow, not the conversation.
    ///
    /// Only when that is not enough does the model write a summary. That one is
    /// bounded by [`compaction::MAX_COMPACTIONS_PER_RUN`], and a failed attempt
    /// is remembered as the estimate it failed at rather than as a flag for the
    /// rest of the turn: once the conversation has grown by half a reserve there
    /// is new material — another round of output, another answer — and the
    /// question deserves asking again.
    async fn compact_before_request(
        &mut self,
        history: &mut Vec<Message>,
        emit: &mut (dyn FnMut(Event) + Send),
        state: &mut CompactionState,
        tool_defs: &[serde_json::Value],
        turn_start: &mut usize,
    ) {
        let Some(window) = self.context_window else {
            return;
        };
        // The tool schema is part of the prompt, so the estimate without it
        // would quietly overshoot the window.
        let tool_tokens = compaction::estimate_tool_tokens(tool_defs);
        let mut estimated = state.estimate(history, tool_tokens);
        if !compaction::should_compact(estimated, window, &self.compaction) {
            return;
        }
        let shortened = compaction::shorten_old_tool_output(
            history,
            u64::from(self.compaction.keep_recent_tokens),
        );
        if shortened > 0 {
            emit(Event::notice(format!(
                "context is near its limit (about {estimated} of {window} tokens); shortened \
                 {shortened} older tool result(s) in place"
            )));
            estimated = state.estimate(history, tool_tokens);
            if !compaction::should_compact(estimated, window, &self.compaction) {
                return;
            }
        }
        if state.compactions >= compaction::MAX_COMPACTIONS_PER_RUN {
            return;
        }
        if let Some(failed_at) = state.threshold_failed_at {
            let retry_at = failed_at + compaction::effective_reserve(window, &self.compaction) / 2;
            if estimated < retry_at {
                return;
            }
        }
        emit(Event::notice(format!(
            "context is near its limit (about {estimated} of {window} tokens); compacting first"
        )));
        match self
            .compact(
                history,
                CompactionTrigger::Threshold,
                state,
                emit,
                *turn_start,
                tool_defs,
            )
            .await
        {
            Ok(compacted) => {
                // The history is shorter and the request has moved: the index
                // this turn started with now points past it, so the next cut in
                // this same turn has to be given the new one.
                *turn_start = compacted.turn_start;
                emit(Event::notice(compacted.report.describe()));
            }
            Err(error) => {
                state.threshold_failed_at = Some(estimated);
                emit(Event::notice(format!(
                    "warning: compaction failed, sending the context as-is: {error:#}"
                )));
            }
        }
    }

    /// One request, with a bounded overflow recovery around it.
    ///
    /// A provider error that reads as "the prompt did not fit" is not the end
    /// of the turn: the conversation is compacted and the request is asked
    /// again, up to [`compaction::MAX_OVERFLOW_RETRIES`] times and never past
    /// the turn's compaction budget. One recovery is not always enough — a
    /// summary can replace very little when the cut had to be narrow — so the
    /// retry is a loop, and the bound is what keeps a conversation that cannot
    /// be made to fit from spending the user's tokens on it. Any other error,
    /// or an overflow with the budget used up, is passed up so the caller ends
    /// the turn with the real reason.
    #[allow(clippy::type_complexity)]
    async fn chat_recovering(
        &mut self,
        history: &mut Vec<Message>,
        tool_defs: &[serde_json::Value],
        emit: &mut (dyn FnMut(Event) + Send),
        state: &mut CompactionState,
        turn_start: &mut usize,
    ) -> Result<Option<(ChatResponse, String, usize, bool)>> {
        let mut recoveries = 0u32;
        loop {
            let error = match self.chat_with_continuation(history, tool_defs, emit).await {
                Ok(value) => return Ok(value),
                Err(error) => error,
            };
            if !is_context_overflow_text(&format!("{error:#}")) {
                return Err(error);
            }
            if recoveries >= compaction::MAX_OVERFLOW_RETRIES
                || state.compactions >= compaction::MAX_COMPACTIONS_PER_RUN
            {
                return Err(error.context(format!(
                    "the provider refused the request as too long, and {} compaction(s) in \
                     this turn did not fix it",
                    state.compactions
                )));
            }
            recoveries += 1;
            emit(Event::notice(format!(
                "the provider refused the request as too long ({error:#}); compacting and \
                 retrying ({recoveries}/{})",
                compaction::MAX_OVERFLOW_RETRIES
            )));
            // The same cheap pass a threshold compaction starts with: a refusal
            // means the request was too large, and old tool output is the likeliest
            // reason. Doing it here as well is what lets the recovery work in a
            // single turn, where there is no older history to summarise.
            let shortened = compaction::shorten_old_tool_output(
                history,
                u64::from(self.compaction.keep_recent_tokens),
            );
            if shortened > 0 {
                emit(Event::notice(format!(
                    "shortened {shortened} older tool result(s) in place before summarising"
                )));
            }
            let compacted = match self
                .compact(
                    history,
                    CompactionTrigger::Overflow,
                    state,
                    emit,
                    *turn_start,
                    tool_defs,
                )
                .await
            {
                Ok(compacted) => compacted,
                // "Nothing to compact" on an overflow is not the useful answer:
                // the provider's own refusal stays the error, and this says why
                // it was not answered, or the reader is left guessing which half
                // went wrong. Asking again would be refused the same way, so the
                // turn ends here instead of retrying.
                Err(compaction_error)
                    if compaction_error.downcast_ref::<CompactionError>().is_some() =>
                {
                    return Err(error.context(format!(
                        "the provider refused the request as too long, and the conversation \
                         could not be compacted ({compaction_error:#}), so the request was \
                         not made again"
                    )));
                }
                Err(failure) => return Err(failure),
            };
            // Same reason as the threshold path: the retry asks again with a
            // shorter history, and the request inside it has moved.
            *turn_start = compacted.turn_start;
            emit(Event::notice(compacted.report.describe()));
        }
    }

    /// Replace the older part of the conversation with a summary the model
    /// writes, keeping the system prompt and the running turn.
    ///
    /// When no clean cut exists — one tool round is itself too large — older
    /// tool results are shortened in place first, which keeps the message
    /// count and the call/result pairing valid. Nothing is emitted as
    /// applied unless it actually happened: a failure leaves `history` as it
    /// was.
    ///
    /// `tool_defs` is the schema the running turn sends with every request, and
    /// it goes out with the summary request unchanged: the schema is rendered
    /// into the prompt ahead of the messages, so the provider's prompt cache
    /// only serves the copied head of the conversation when the schema matches
    /// too. A summary call that offered no tools would miss on every byte.
    async fn compact(
        &mut self,
        history: &mut Vec<Message>,
        trigger: CompactionTrigger,
        state: &mut CompactionState,
        emit: &mut (dyn FnMut(Event) + Send),
        protect_from: usize,
        tool_defs: &[serde_json::Value],
    ) -> Result<Compacted> {
        let keep = u64::from(self.compaction.keep_recent_tokens);
        let mut shortened = 0usize;
        let cut = match compaction::cut_point(history, keep, protect_from) {
            Some(cut) => cut,
            None => {
                shortened = compaction::shorten_old_tool_results(history, protect_from);
                if shortened == 0 {
                    return Err(CompactionError::NothingToCompact.into());
                }
                emit(Event::notice(format!(
                    "no clean cut point; shortened {shortened} older tool result(s) in place"
                )));
                if let Some(window) = self.context_window {
                    let estimated = state.estimate(history, 0);
                    if compaction::should_compact(estimated, window, &self.compaction) {
                        return Err(CompactionError::StillTooLarge.into());
                    }
                }
                state.after_compaction(history.len());
                // Nothing moved: only the content of old results changed.
                return Ok(Compacted {
                    report: CompactionReport {
                        trigger,
                        removed: 0,
                        shortened,
                        summary: String::new(),
                    },
                    turn_start: protect_from,
                });
            }
        };

        // A cut that would replace nothing but the summary standing there is not a
        // compaction: it would ask the model to paraphrase its own paraphrase.
        if compaction::replaces_only_summaries(history, cut) {
            return Err(CompactionError::NothingToCompact.into());
        }

        let budget = compaction::summary_budget_chars(self.context_window);
        // The whole history up to the cut, system prompt included: this is how
        // the summary request starts with the same bytes every other request of
        // the session started with.
        let request = compaction::summary_request(&history[..cut.tail_from], budget);
        let options = ChatOptions {
            max_tokens: Some(SUMMARY_MAX_TOKENS),
            temperature: Some(0.0),
            // A summariser has nothing to reason about.
            reasoning_effort: Some(None),
        };
        let response = tokio::select! {
            // Only the text of the answer is read, so a call the schema invites
            // cannot turn a summary into a tool round; the instruction asks for
            // prose, and an answer without text is refused just below.
            result = self.provider.chat_with_options(&request, tool_defs, &options) => result?,
            _ = self.cancel.cancelled() => anyhow::bail!("cancelled while compacting"),
        };
        let summary = response.content.unwrap_or_default().trim().to_string();
        if summary.is_empty() {
            anyhow::bail!("the summariser returned no text; the context was left alone");
        }
        let turn_start = compaction::request_after_cut(cut, protect_from);
        let removed = compaction::apply_summary(history, cut, &summary);
        state.after_compaction(history.len());
        Ok(Compacted {
            report: CompactionReport {
                trigger,
                removed,
                shortened,
                summary,
            },
            turn_start,
        })
    }

    /// Compact on demand, for `/compact`: the same core path as an automatic
    /// compaction, but it runs whenever the caller holds the history.
    ///
    /// The tool schema is the one a turn sends, read from the same place a turn
    /// reads it: the summary request repeats the conversation's head, and the
    /// head is only cache-friendly when the schema is identical.
    pub async fn compact_now(
        &mut self,
        history: &mut Vec<Message>,
        emit: &mut (dyn FnMut(Event) + Send),
    ) -> Result<CompactionReport> {
        let mut state = CompactionState::default();
        let protect_from = compaction::current_turn_start(history);
        let tool_defs = self.tool_definitions();
        self.compact(
            history,
            CompactionTrigger::Manual,
            &mut state,
            emit,
            protect_from,
            &tool_defs,
        )
        .await
        .map(|compacted| compacted.report)
    }

    /// One provider call, auto-continuing up to `MAX_CONTINUATIONS`
    /// times when the reply was cut off by the output limit and
    /// made no tool call. Returns the final response, the joined
    /// text of the truncated fragments before it, how many
    /// continuations were used, and whether it is still truncated.
    /// Fragments are only joined into history by the caller, as one
    /// assistant message; the continuation prompt itself is sent on
    /// a scratch copy of the history and never persisted.
    ///
    /// `None` means a cancel landed while the request was in flight;
    /// the caller ends the turn.
    #[allow(clippy::type_complexity)]
    async fn chat_with_continuation(
        &mut self,
        history: &[Message],
        tool_defs: &[serde_json::Value],
        emit: &mut (dyn FnMut(Event) + Send),
    ) -> Result<Option<(ChatResponse, String, usize, bool)>> {
        let mut prefix = String::new();
        let mut used = 0usize;
        loop {
            let resp = match if used == 0 {
                self.chat_once(history, tool_defs, emit).await?
            } else {
                let mut scratch = history.to_vec();
                scratch.push(Message::assistant(&prefix));
                scratch.push(Message::user(CONTINUE_PROMPT));
                self.chat_once(&scratch, tool_defs, emit).await?
            } {
                Some(resp) => resp,
                None => return Ok(None),
            };
            if let Some(u) = &resp.usage {
                emit(Event::Usage {
                    usage: Usage {
                        input_tokens: u.input_tokens,
                        output_tokens: u.output_tokens,
                        cached_tokens: u.cached_tokens,
                    },
                });
            }
            let truncated = resp.is_truncated();
            // A half answer is worth continuing only while nothing else is
            // waiting to be said: steering wins, the way loop skips its length
            // continuation when `pending_messages` is non-empty.
            if truncated
                && resp.tool_calls.is_empty()
                && used < MAX_CONTINUATIONS
                && self.steering.is_empty()
            {
                prefix.push_str(resp.content.as_deref().unwrap_or(""));
                used += 1;
                emit(Event::notice(format!(
                    "reply hit the output limit; auto-continuing ({}/{})",
                    used, MAX_CONTINUATIONS
                )));
                continue;
            }
            return Ok(Some((resp, prefix, used, truncated)));
        }
    }

    /// One provider call. Streaming on: deltas become chunk events
    /// under a fresh message id. Streaming off: the assembled
    /// response only, no chunk events.
    ///
    /// `None` means the turn was cancelled while the request was in
    /// flight. The provider future is dropped, which drops the
    /// connection: a cancel does not wait for the endpoint to answer.
    async fn chat_once(
        &mut self,
        messages: &[Message],
        tool_defs: &[serde_json::Value],
        emit: &mut (dyn FnMut(Event) + Send),
    ) -> Result<Option<ChatResponse>> {
        if !self.streaming {
            let cancel = &self.cancel;
            let call = self.provider.chat(messages, tool_defs);
            return tokio::select! {
                result = call => result.map(Some),
                _ = cancel.cancelled() => Ok(None),
            };
        }
        self.message_seq += 1;
        let message_id = format!("t{}-m{}", self.turn, self.message_seq);
        emit(Event::MessageStarted {
            message_id: message_id.clone(),
            role: Role::Assistant,
        });
        let cancel = &self.cancel;
        let result = {
            let chunk_id = message_id.clone();
            let mut on_event = |event: StreamEvent| match event {
                StreamEvent::TextDelta { text } => emit(Event::MessageChunk {
                    message_id: chunk_id.clone(),
                    role: Role::Assistant,
                    text,
                }),
                StreamEvent::ThinkingDelta { text } => emit(Event::ThoughtChunk {
                    message_id: chunk_id.clone(),
                    text,
                }),
                // Refusal fragments, tool-call fragments, usage and
                // the terminal done/error are covered by the
                // assembled response and the events around it.
                _ => {}
            };
            tokio::select! {
                result = self
                    .provider
                    .chat_stream(messages, tool_defs, &mut on_event) => Some(result),
                _ = cancel.cancelled() => None,
            }
        };
        emit(Event::MessageEnded { message_id });
        match result {
            Some(result) => result.map(Some),
            None => Ok(None),
        }
    }

    /// End a cancelled turn: close the transcript's call/result pairing,
    /// say the turn ended, and report `Cancelled`. Nothing drops the
    /// turn future, so callers always see one settled outcome.
    fn finish_cancelled(
        &mut self,
        emit: &mut (dyn FnMut(Event) + Send),
        turn: u64,
        tools_run: usize,
        tools_denied: usize,
        tool_errors: usize,
        continuations: usize,
    ) -> TurnReport {
        // Steering queued for a turn that is ending belongs to no one: drop it
        // here so it cannot surface in the next turn instead.
        self.steering.clear();
        // A cancel ends the work this session started, and a background job is
        // work: its process group goes with the turn, or it would outlive the
        // reason it was started. A `shell` still waiting on a job-free command
        // stops through its own flag; this is the other half.
        tools::stop_all_jobs();
        emit(Event::TurnEnded {
            turn,
            stop: "cancelled".to_string(),
        });
        let report = TurnReport {
            outcome: TurnOutcome::Cancelled,
            text: String::new(),
            stats: TurnStats {
                tools_run,
                tools_denied,
                tool_errors,
                continuations,
                empty_final: true,
            },
        };
        self.last_outcome = Some(report.clone());
        report
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        &mut self,
        history: &mut Vec<Message>,
        emit: &mut (dyn FnMut(Event) + Send),
        turn: u64,
        text: String,
        stop: &str,
        tools_run: usize,
        tools_denied: usize,
        tool_errors: usize,
        continuations: usize,
    ) -> TurnReport {
        let empty_final = text.trim().is_empty();
        history.push(Message::assistant(&text));
        // What the turn ended with, for the stall nudge the caller may start
        // next: the text is the half of it only the finish knows.
        self.signals.note_text(&text);
        emit(Event::AssistantMessage { text: text.clone() });
        if empty_final {
            emit(Event::notice(format!(
                "assistant returned an empty final message ({tools_run} tool call(s) ran)"
            )));
        }
        // A planning turn states its terms on the way out: the plan it wrote,
        // with the words it ended with, and — when it did the work and wrote none
        // — one line asking it to, in the conversation only.
        //
        // The plan goes out before the turn closes, so a surface has the words and
        // the steps as one thing to draw and does not have to pair an event with a
        // turn that is already over. The reminder goes into the history and
        // nowhere else: it is an instruction to the model, and a prompt bubble
        // carrying it would read as a request nobody typed — the same reason
        // `turn_note` is pushed without being emitted.
        //
        // Neither is owed by a turn that failed, was cancelled or was stopped by a
        // call, all of which end elsewhere: a plan these could offer would be one
        // no model finished proposing.
        if let Some(todos) = self.plan.recorded() {
            emit(Event::PlanReady {
                plan: text.clone(),
                todos: todos.to_vec(),
            });
        }
        if let Some(line) = self.plan.reminder() {
            history.push(Message::user(line));
        }
        self.steering.clear();
        emit(Event::TurnEnded {
            turn,
            stop: stop.to_string(),
        });
        let report = TurnReport {
            outcome: TurnOutcome::Completed(StopReason::parse(stop)),
            text,
            stats: TurnStats {
                tools_run,
                tools_denied,
                tool_errors,
                continuations,
                empty_final,
            },
        };
        self.last_outcome = Some(report.clone());
        report
    }
}

/// What a batch of tool calls produced, and what it cost.
struct BatchReport {
    outcomes: Vec<ToolCallOutcome>,
    tools_run: usize,
    tools_denied: usize,
    tool_errors: usize,
    cancelled: bool,
    /// Set when a call stopped the batch: the turn ends with this reason and
    /// this notice instead of asking the model again.
    stop: Option<(StopReason, String)>,
}

/// What the preflight decided for one call.
enum Prepared {
    /// Answered without running: malformed, blocked by a hook, or denied.
    Answered {
        outcome: ToolCallOutcome,
        denied: bool,
        error: bool,
        /// Whether the repeat guard counts this answer. Every answer given
        /// without running counts, because a model that keeps resending one
        /// malformed call gets the same text back every time and is in the same
        /// loop as one that keeps re-running a tool — except the guard's own
        /// refusal, which has already counted the attempt it refused, and
        /// counting it again would reset the streak it is trying to end.
        counted: bool,
    },
    /// The gate allowed it, so it still has to run.
    Allowed,
    /// Answered *and* the turn ends here: the model has repeated this one call
    /// past the point where another attempt could tell it anything new.
    Stopped {
        outcome: ToolCallOutcome,
        notice: String,
    },
}

/// One call's outcome, before any after-tool hook patches it.
fn outcome_of(id: &str, name: &str, ok: bool, output: String) -> ToolCallOutcome {
    ToolCallOutcome {
        id: id.to_string(),
        name: name.to_string(),
        ok,
        output,
        terminate: None,
    }
}

/// A call that failed, carrying every reason the failure has.
///
/// `{:#}` and not `{}`: the outermost context a tool or a server leaves is the
/// shape of the failure — "tools/call failed", "cannot read this file" — and the
/// reason itself, the HTTP status, the JSON-RPC error code, the broken pipe, the
/// operating system's own word, is one level below it. A transcript holding only
/// the wrapping sentence tells the model that something went wrong and nothing
/// about what, so it calls again the same way; the whole chain is what it can act
/// on.
fn outcome_failed(call: &ToolCall, error: &anyhow::Error) -> ToolCallOutcome {
    outcome_of(
        &call.id,
        &call.name,
        false,
        format!("tool error: {error:#}"),
    )
}

/// The command line a `shell` call runs, or `None` for a call that runs nothing.
///
/// The stall gate reads this to tell a check from a command: `ls` and `cargo
/// test` both exit zero, and the exit code alone is what used to make the first
/// one look like proof that a change works. Nothing else reads it, and nothing
/// here interprets the command — [`stall`] does the reading, through the gate's
/// own splitter.
fn shell_command(call: &ToolCall) -> Option<&str> {
    if !matches!(classify_tool(&call.name), GateToolKind::Bash) {
        return None;
    }
    call.arguments
        .get("command")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|command| !command.is_empty())
}

/// The files a `write` call names, or `None` for a call that writes nothing.
///
/// The stall gate reads this to tell a turn that only wrote documentation from
/// one that changed code: there is no test to run for a README, so a turn that
/// only wrote one is not asked for a check. The exit status used to be all this
/// loop knew about a write, and a status cannot say what was written.
///
/// Two keys name the files of every write tool that carries them — `path` for
/// `write_file` and `edit_file`, `paths` for `write_many_files` — and a call
/// that names neither answers `None`: a patch carries its diff, a copy or a move
/// names its two ends, and neither names a file this gate could call prose.
/// `None` is read as "not documentation", which asks for a check rather than
/// excusing one.
fn written_paths(call: &ToolCall) -> Option<Vec<String>> {
    if !matches!(classify_tool(&call.name), GateToolKind::Write) {
        return None;
    }
    let mut paths: Vec<String> = Vec::new();
    if let Some(path) = call.arguments.get("path").and_then(|value| value.as_str()) {
        paths.push(path.trim().to_string());
    }
    if let Some(list) = call
        .arguments
        .get("paths")
        .and_then(|value| value.as_array())
    {
        paths.extend(
            list.iter()
                .filter_map(|value| value.as_str())
                .map(|path| path.trim().to_string()),
        );
    }
    paths.retain(|path| !path.is_empty());
    (!paths.is_empty()).then_some(paths)
}

impl Agent {
    /// Answer one allowed call: from the read the turn already holds when the
    /// file has not changed, otherwise by running the tool.
    ///
    /// The note for a repeated answer is appended after the real output and
    /// after any repeat hint, so what the model came for stays first. A cache
    /// hit counts as a call that ran: the model got the answer a run would have
    /// given it, and the repeat guard has to see it to keep counting a loop.
    async fn serve_or_run(&mut self, call: &ToolCall, tool_errors: &mut usize) -> ToolCallOutcome {
        if let Some(outcome) = self.held_read(call) {
            return outcome;
        }
        let key = read_cache::key_for(&call.name, &call.arguments, &self.cwd);
        // A name the built-in surface does not have comes from the extra one, and
        // runs through it; everything else goes to this crate's own dispatch. The
        // distinction is drawn after the gate, inside the same batch, and the
        // outcome is reported the same way whichever half answered.
        let result = match self.extra_tool_for(&call.name) {
            Some(extra) => extra.call(&call.name, &call.arguments).await,
            None => execute_guarded_in(&call.name, &call.arguments, &self.cwd, &self.cancel).await,
        };
        let mut outcome = match result {
            Ok(output) => {
                if let Some(key) = key {
                    self.read_cache.insert(key, &output);
                }
                outcome_of(&call.id, &call.name, true, output)
            }
            Err(e) => {
                *tool_errors += 1;
                outcome_failed(call, &e)
            }
        };
        // The raw answer, before any note is appended: a command's own status is
        // the last line of what it printed, and a hint after it would hide it.
        // The command line goes with it, because the status is not enough to say
        // whether what ran was a check, and so do the files a write named,
        // because the status is not enough to say whether there was anything to
        // check.
        self.signals.note_call(
            &call.name,
            outcome.ok,
            &outcome.output,
            shell_command(call),
            written_paths(call).as_deref(),
        );
        self.forget_what_changed(call);
        // A repeat that keeps failing is exactly the loop the note is for, so a
        // failed call counts like any other.
        self.note_repeat(call, &mut outcome);
        outcome
    }

    /// The answer `call` already has, when it is a read of a file that has not
    /// changed since it was read: the real output, the repeat hint when one is
    /// due for this attempt, and the note saying the result is a repeat.
    fn held_read(&mut self, call: &ToolCall) -> Option<ToolCallOutcome> {
        let key = read_cache::key_for(&call.name, &call.arguments, &self.cwd)?;
        let cached = self.read_cache.get(&key)?;
        self.signals.note_call(
            &call.name,
            true,
            &cached,
            shell_command(call),
            written_paths(call).as_deref(),
        );
        let mut outcome = outcome_of(&call.id, &call.name, true, cached);
        self.note_repeat(call, &mut outcome);
        outcome.output.push_str("\n\n");
        outcome.output.push_str(&read_cache::note(&call.name));
        Some(outcome)
    }

    /// Drop what the read cache holds about the files `call` may have changed.
    ///
    /// A command forgets everything, because no reading of its command line can
    /// say which file it wrote; a write forgets the paths it names. Serving a
    /// stale answer would be worse than the read this saves, so where the paths
    /// cannot be read out of the arguments the whole cache goes.
    fn forget_what_changed(&mut self, call: &ToolCall) {
        match read_cache::invalidation_for(&call.name, &call.arguments, &self.cwd) {
            read_cache::Invalidation::None => {}
            read_cache::Invalidation::Paths(paths) => {
                for path in &paths {
                    self.read_cache.forget_path(path);
                }
            }
            read_cache::Invalidation::All => {
                self.read_cache.clear();
            }
        }
    }

    /// Run one assistant message's tool calls.
    ///
    /// The preflight is strictly sequential and in call order — the gate's
    /// grants mutate one at a time, a surface shows one approval box, and the
    /// events must read in the order the model asked.
    ///
    /// Sequential mode (and any batch holding an effectful call, whatever the
    /// mode says) interleaves: prepare, run and report one call before the
    /// next is even asked about, so the reader answers the second prompt
    /// knowing what the first one did.
    ///
    /// Parallel mode prepares every call first, then runs the allowed ones
    /// together, then reports them in the model's own order: the provider
    /// pairs results to calls, and strict endpoints reject a batch reported
    /// out of order.
    ///
    /// Every call is answered whatever happens: a cancelled batch still
    /// reports a result for each remaining call, so the history keeps its
    /// tool_call/tool_result pairing and the next request is valid.
    #[allow(clippy::too_many_arguments)]
    async fn run_tool_batch(
        &mut self,
        turn: u64,
        calls: &[ToolCall],
        history: &mut Vec<Message>,
        emit: &mut (dyn FnMut(Event) + Send),
        host: &dyn Host,
    ) -> Result<BatchReport> {
        let mut outcomes: Vec<Option<ToolCallOutcome>> = vec![None; calls.len()];
        let mut ordered: Vec<ToolCallOutcome> = Vec::with_capacity(calls.len());
        let mut tools_run = 0usize;
        let mut tools_denied = 0usize;
        let mut tool_errors = 0usize;
        let mut cancelled = false;
        // How many leading calls have already been reported, in order.
        let mut reported = 0usize;
        // Set when a call asks for the turn to end; the batch runs nothing more.
        let mut stop: Option<(StopReason, String)> = None;

        // Every call this batch was given is one the turn spent, whether the gate
        // let it run or refused it: what the planning turn counts is how much it
        // has asked for without writing down what it is doing.
        self.plan.note_calls(calls.len());

        // Parallel only when the mode allows it, every call is read-only and
        // no tool in the batch declares itself sequential: one effectful or
        // self-declared-sequential call anywhere in the batch settles it.
        let parallel = self.tool_execution == ToolExecutionMode::Parallel
            && !calls.is_empty()
            && calls.iter().all(|call| is_read_only(&call.name))
            && !calls.iter().any(|call| {
                tools::execution_mode(&call.name) == Some(tools::ExecutionMode::Sequential)
            });

        if parallel {
            let mut to_run: Vec<usize> = Vec::new();
            for (index, call) in calls.iter().enumerate() {
                if self.cancel.is_cancelled() {
                    cancelled = true;
                    break;
                }
                emit(Event::ToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                });
                match self.preflight_call(turn, call, emit, host).await {
                    Prepared::Answered {
                        mut outcome,
                        denied,
                        error,
                        counted,
                    } => {
                        tools_denied += usize::from(denied);
                        tool_errors += usize::from(error);
                        // An answer given without running is still an answer the
                        // model can be stuck on: five identical refusals are the
                        // same loop as five identical results.
                        if counted {
                            self.note_repeat(call, &mut outcome);
                        }
                        // Reported in order by the pass at the end of the batch.
                        outcomes[index] = Some(outcome);
                    }
                    Prepared::Allowed => to_run.push(index),
                    Prepared::Stopped { outcome, notice } => {
                        tool_errors += 1;
                        outcomes[index] = Some(outcome);
                        stop = Some((repeat::stop_reason(), notice));
                        break;
                    }
                }
            }
            // A stopped batch runs nothing else: the turn is over, and the
            // calls that were allowed are answered below.
            if stop.is_some() {
                to_run.clear();
            }

            // What the run already holds is answered here, before anything is
            // scheduled: a repeated read of an unchanged file costs no disk
            // access at all, and no task is spawned for it.
            let mut runs: Vec<usize> = Vec::new();
            for index in to_run.iter().copied() {
                match self.held_read(&calls[index]) {
                    Some(outcome) => {
                        tools_run += 1;
                        outcomes[index] = Some(outcome);
                    }
                    None => runs.push(index),
                }
            }

            let mut set = tokio::task::JoinSet::new();
            for index in runs.iter().copied() {
                let call = calls[index].clone();
                let cwd = self.cwd.clone();
                let cancel = self.cancel.clone();
                set.spawn(async move {
                    let result =
                        execute_guarded_in(&call.name, &call.arguments, &cwd, &cancel).await;
                    (index, result)
                });
            }
            while let Some(joined) = set.join_next().await {
                // A task torn down with the runtime is left unanswered here and
                // reported below, so no pairing hole survives.
                let Ok((index, result)) = joined else {
                    continue;
                };
                let call = &calls[index];
                tools_run += 1;
                outcomes[index] = Some(match result {
                    Ok(output) => outcome_of(&call.id, &call.name, true, output),
                    Err(e) => {
                        tool_errors += 1;
                        outcome_failed(call, &e)
                    }
                });
            }
            // Notes are attached in call order, not in the order the tasks
            // happened to finish, so a batch reads the same however its calls
            // were scheduled.
            for index in runs.iter().copied() {
                let call = &calls[index];
                let Some(outcome) = outcomes[index].as_mut() else {
                    continue;
                };
                self.signals.note_call(
                    &call.name,
                    outcome.ok,
                    &outcome.output,
                    shell_command(call),
                    written_paths(call).as_deref(),
                );
                if outcome.ok {
                    if let Some(key) = read_cache::key_for(&call.name, &call.arguments, &self.cwd) {
                        self.read_cache.insert(key, &outcome.output);
                    }
                }
                self.note_repeat(call, outcome);
            }
        } else {
            for call in calls {
                if self.cancel.is_cancelled() {
                    cancelled = true;
                    break;
                }
                emit(Event::ToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                });
                let mut outcome = match self.preflight_call(turn, call, emit, host).await {
                    Prepared::Answered {
                        mut outcome,
                        denied,
                        error,
                        counted,
                    } => {
                        tools_denied += usize::from(denied);
                        tool_errors += usize::from(error);
                        // As in the parallel pass: an answer the model got without
                        // the call running is one it can be stuck on too.
                        if counted {
                            self.note_repeat(call, &mut outcome);
                        }
                        outcome
                    }
                    Prepared::Stopped {
                        mut outcome,
                        notice,
                    } => {
                        tool_errors += 1;
                        stop = Some((repeat::stop_reason(), notice));
                        self.report(call, &mut outcome, history, emit);
                        ordered.push(outcome);
                        reported += 1;
                        break;
                    }
                    Prepared::Allowed => {
                        tools_run += 1;
                        self.serve_or_run(call, &mut tool_errors).await
                    }
                };
                self.report(call, &mut outcome, history, emit);
                ordered.push(outcome);
                reported += 1;
            }
        }

        // Calls the cancel or the stop cut off are still answered, one by one,
        // in order: an unanswered call would leave the pairing broken.
        for (call, slot) in calls.iter().zip(outcomes.iter_mut()).skip(reported) {
            if slot.is_none() {
                tool_errors += 1;
                let why = match &stop {
                    Some(_) => "not run: the turn ended at this call".to_string(),
                    None => {
                        cancelled = true;
                        "cancelled before this call could run".to_string()
                    }
                };
                *slot = Some(outcome_of(&call.id, &call.name, false, why));
            }
        }
        for (call, slot) in calls.iter().zip(outcomes.iter_mut()).skip(reported) {
            let mut outcome = slot
                .take()
                .expect("every call is answered before it is reported");
            self.report(call, &mut outcome, history, emit);
            ordered.push(outcome);
        }

        Ok(BatchReport {
            outcomes: ordered,
            tools_run,
            tools_denied,
            tool_errors,
            cancelled,
            stop,
        })
    }

    /// Note one call's answer and append the hint when this is the third
    /// identical one in a row.
    ///
    /// The note is appended, never substituted and never a refusal: the answer
    /// stays first and the hint only follows it, whether the call ran for that
    /// answer or was answered without running. A call that ran through the gate
    /// notes its real output here; a malformed or refused one notes the text the
    /// model is about to read, which is the same on every attempt and so the same
    /// kind of loop. What is never noted twice is the repeat guard's own refusal —
    /// see [`Self::preflight_call`].
    fn note_repeat(&mut self, call: &ToolCall, outcome: &mut ToolCallOutcome) {
        if let Some(hint) =
            self.repeat
                .note_result(&call.name, &call.arguments, outcome.ok, &outcome.output)
        {
            outcome.output.push_str("\n\n");
            outcome.output.push_str(&hint);
        }
    }

    /// Emit one call's result and record it, after the after-tool hook has had
    /// its say. Results are reported one at a time, in call order.
    ///
    /// The call comes with the answer because one of the readers needs both: the
    /// plan a planning turn offers is the arguments of the `update_todos` that
    /// succeeded, and an outcome carries only its name and its output text. What
    /// counts as success is the answer the hook settled on, so a hook that turned
    /// a write into a failure does not leave a plan behind it.
    fn report(
        &mut self,
        call: &ToolCall,
        outcome: &mut ToolCallOutcome,
        history: &mut Vec<Message>,
        emit: &mut (dyn FnMut(Event) + Send),
    ) {
        if let Some(hook) = self.after_tool_call.as_mut() {
            hook(outcome);
        }
        self.plan.note_result(call, outcome.ok);
        emit(Event::ToolResult {
            id: outcome.id.clone(),
            name: outcome.name.clone(),
            ok: outcome.ok,
            output: outcome.output.clone(),
        });
        history.push(Message::tool_result(&outcome.id, &outcome.output));
    }

    /// One call, from validation to the gate's final decision.
    ///
    /// Order: validate, hard deny, pre-tool hook, approver (only when the gate
    /// would ask and somebody can answer), audit, session grant, gate event.
    /// Nothing here runs two approvals at once because nothing here runs
    /// concurrently.
    async fn preflight_call(
        &mut self,
        turn: u64,
        call: &ToolCall,
        emit: &mut (dyn FnMut(Event) + Send),
        host: &dyn Host,
    ) -> Prepared {
        // A tool this run never advertised is not a tool this run has. The answer
        // is the one an unknown name gets, because that is what it is from the
        // model's side: the reduced set is the whole surface, and a name outside
        // it is a guess about a build this one is not. Checked before validation
        // so the refusal never depends on what arguments were invented.
        //
        // The extra surface is the other half of the same answer: a name it
        // offers is one this run advertised, and nothing else about it differs —
        // it is decided by the gate below like every other call.
        let builtin = self.tool_set.contains(&call.name);
        if !builtin && !self.is_extra_tool(&call.name) {
            return Prepared::Answered {
                outcome: outcome_of(
                    &call.id,
                    &call.name,
                    false,
                    self.tool_set.unknown_tool_message(&call.name),
                ),
                denied: false,
                error: true,
                counted: true,
            };
        }
        // A call the model has already made four times, with the same answer
        // every time, is refused before it runs; the eighth ends the turn. This
        // sits ahead of everything else so no path can execute a call the
        // counter has already answered.
        match self.repeat.before(&call.name, &call.arguments) {
            repeat::Repeat::Run => {}
            repeat::Repeat::Blocked(reason) => {
                return Prepared::Answered {
                    outcome: outcome_of(&call.id, &call.name, false, reason),
                    denied: false,
                    error: true,
                    // `before` counted this attempt on the way to refusing it.
                    counted: false,
                };
            }
            repeat::Repeat::Stop(reason) => {
                return Prepared::Stopped {
                    outcome: outcome_of(&call.id, &call.name, false, reason.clone()),
                    notice: reason,
                };
            }
        }
        // Malformed calls bounce straight back to the model; the user is
        // never asked to approve one. A tool from the extra surface has no schema
        // here to be checked against — its own server stated its arguments, and
        // that server is the only thing that can say a call is malformed.
        if builtin {
            if let Err(e) = tools::validate(&call.name, &call.arguments) {
                return Prepared::Answered {
                    outcome: outcome_of(&call.id, &call.name, false, e),
                    denied: false,
                    error: true,
                    // Counted: the same malformed call answers the same way every
                    // time, so a model that keeps sending it is a loop, and this
                    // is the only place that loop can be seen — the call never
                    // reaches the run that would otherwise note a result.
                    counted: true,
                };
            }
        }

        let mut context = CallContext::new()
            .with_turn(turn)
            .with_call(call.id.clone());
        if let Some(session) = &self.session_id {
            context = context.with_session(session.clone());
        }
        let request = CallRequest::new(call.name.clone())
            .with_args(call.arguments.clone())
            .with_context(context);

        // Order: blocklist + deny rules, then the pre-tool hook, then
        // grants/mode/approver. The hook fires for every validated call —
        // including ones the gate would allow outright — but a hard deny
        // outranks both its allow and its block reason.
        let hard_deny = self.gate.hard_deny(&request).is_some();
        let hook_block = match &mut self.pre_tool_hook {
            Some(hook) => {
                match run_pre_tool_hook(hook, &call.name, &call.arguments, self.cancel.as_atomic())
                {
                    PreToolVerdict::Allow => None,
                    PreToolVerdict::Block(reason) => Some(reason),
                }
            }
            None => None,
        };

        let audit_path = self.audit_log_path.as_deref();
        let mut always = false;
        let mut asked = false;
        let (mut verdict, audit_error) = if let Some(reason) = hook_block.filter(|_| !hard_deny) {
            self.gate.decide_hook_blocked(&request, &reason, audit_path)
        } else if self.gate.approver_available()
            && !hard_deny
            && self.gate.preview(&request).decision == Decision::Ask
        {
            asked = true;
            emit(Event::InteractionRequested {
                id: call.id.clone(),
                tool: call.name.clone(),
                arguments: call.arguments.clone(),
                options: vec!["once".to_string(), "always".to_string(), "deny".to_string()],
            });
            let outcome = tokio::select! {
                outcome = host.interact(&call.id, &call.name, &call.arguments) => outcome,
                _ = self.cancel.cancelled() => ApprovalOutcome::Deny,
            };
            always = outcome == ApprovalOutcome::Always;
            self.gate
                .decide_resolved(&request, outcome != ApprovalOutcome::Deny, audit_path)
        } else {
            self.gate.decide_audited(&request, None, audit_path)
        };

        // Audit failure policy: an effectful call whose decision could not be
        // recorded does not run (fail-closed); a purely reading call proceeds
        // with the failure surfaced as a notice.
        if let Some(error) = audit_error {
            let effectful = !is_read_only(&call.name);
            if effectful && verdict.decision == Decision::Allow {
                verdict.decision = Decision::Deny;
                verdict.reason = format!(
                    "audit log write failed ({error}); refusing \
                     effectful tool call (fail-closed)"
                );
            } else {
                emit(Event::notice(format!(
                    "warning: audit log write failed: {error}"
                )));
            }
        }

        let grant_group = GrantGroup::for_tool(&call.name)
            .filter(|_| always && verdict.decision == Decision::Allow);
        if let Some(group) = grant_group {
            self.gate.grant(group);
        }
        if asked {
            emit(Event::InteractionResolved {
                id: call.id.clone(),
                outcome: if always {
                    "always".to_string()
                } else if verdict.decision == Decision::Allow {
                    "once".to_string()
                } else {
                    "deny".to_string()
                },
            });
        }
        emit(Event::ToolGate {
            id: call.id.clone(),
            name: call.name.clone(),
            decision: verdict.decision.as_str().to_string(),
        });

        if verdict.decision == Decision::Allow {
            return Prepared::Allowed;
        }
        Prepared::Answered {
            outcome: outcome_of(
                &call.id,
                &call.name,
                false,
                format!("denied by permission gate: {}", verdict.reason),
            ),
            denied: true,
            error: false,
            // Counted too: a refusal that never changes is an answer the model can
            // be stuck on, and a gate that keeps saying no is not a turn worth
            // spending the whole window on.
            counted: true,
        }
    }

    /// Move queued steering messages into the conversation, the way loop drains
    /// `pending_messages` at the top of a round. Returns true when it injected
    /// anything, which is also the signal for a turn to keep going.
    fn inject_steering(
        &mut self,
        history: &mut Vec<Message>,
        emit: &mut (dyn FnMut(Event) + Send),
    ) -> bool {
        let queued = self.steering.drain(self.queue_mode);
        if queued.is_empty() {
            return false;
        }
        for text in queued {
            // The surface shows the prompt where it enters the conversation,
            // not where it was typed: one block, at the point it took effect.
            emit(Event::UserMessage { text: text.clone() });
            history.push(Message::user(&text));
        }
        true
    }

    /// End a turn whose batch asked to stop: no further model request.
    #[allow(clippy::too_many_arguments)]
    fn finish_terminated(
        &mut self,
        emit: &mut (dyn FnMut(Event) + Send),
        turn: u64,
        tools_run: usize,
        tools_denied: usize,
        tool_errors: usize,
        continuations: usize,
    ) -> TurnReport {
        self.finish_stopped(
            emit,
            turn,
            StopReason::EndTurn,
            "every tool call in the batch asked to stop; ending the turn here".to_string(),
            tools_run,
            tools_denied,
            tool_errors,
            continuations,
        )
    }

    /// End a turn the batch stopped, with the reason it gave. The notice says
    /// why in the same words the model was told, so a surface and a log agree.
    #[allow(clippy::too_many_arguments)]
    fn finish_stopped(
        &mut self,
        emit: &mut (dyn FnMut(Event) + Send),
        turn: u64,
        stop: StopReason,
        notice: String,
        tools_run: usize,
        tools_denied: usize,
        tool_errors: usize,
        continuations: usize,
    ) -> TurnReport {
        emit(Event::notice(notice));
        self.steering.clear();
        emit(Event::TurnEnded {
            turn,
            stop: stop.as_str().to_string(),
        });
        let report = TurnReport {
            outcome: TurnOutcome::Completed(stop),
            text: String::new(),
            stats: TurnStats {
                tools_run,
                tools_denied,
                tool_errors,
                continuations,
                empty_final: true,
            },
        };
        self.last_outcome = Some(report.clone());
        report
    }

    /// End a turn that failed for a reason outside the model: the run budget
    /// expiring, today. `Failed` is the same outcome a provider error reports.
    #[allow(clippy::too_many_arguments)]
    fn finish_failed(
        &mut self,
        emit: &mut (dyn FnMut(Event) + Send),
        turn: u64,
        message: String,
        tools_run: usize,
        tools_denied: usize,
        tool_errors: usize,
        continuations: usize,
    ) -> TurnReport {
        emit(Event::notice(format!("error: {message}")));
        self.steering.clear();
        emit(Event::TurnEnded {
            turn,
            stop: "error".to_string(),
        });
        let report = TurnReport {
            outcome: TurnOutcome::Failed(aivora_backend::ErrorInfo {
                code: "run_budget".to_string(),
                message,
            }),
            text: String::new(),
            stats: TurnStats {
                tools_run,
                tools_denied,
                tool_errors,
                continuations,
                empty_final: true,
            },
        };
        self.last_outcome = Some(report.clone());
        report
    }
}

/// Provider finish reason in protocol stop vocabulary. The
/// provider's `as_str` already uses these names; mapping explicitly
/// keeps the agent's contract stable if either side renames.
/// Answer every tool call the last assistant message left without a result.
///
/// A budget that expires mid-turn drops the turn future, which can leave an
/// assistant message whose tool_calls have no answers. Strict providers reject
/// the next request over that, so the calls are answered here — with the
/// timeout text, which is also what the transcript then shows.
fn repair_orphan_tool_calls(history: &mut Vec<Message>, message: &str) -> usize {
    let Some(last_assistant) = history
        .iter()
        .rposition(|m| m.role == "assistant" && m.tool_calls.is_some())
    else {
        return 0;
    };
    // A later assistant message means that batch was already settled.
    if history[last_assistant + 1..]
        .iter()
        .any(|m| m.role == "assistant")
    {
        return 0;
    }
    let answered: std::collections::HashSet<String> = history[last_assistant + 1..]
        .iter()
        .filter_map(|m| m.tool_call_id.clone())
        .collect();
    let ids: Vec<String> = history[last_assistant]
        .tool_calls
        .as_ref()
        .and_then(|calls| calls.as_array())
        .map(|calls| {
            calls
                .iter()
                .filter_map(|call| call.get("id").and_then(|id| id.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut repaired = 0;
    for id in ids {
        if !answered.contains(&id) {
            history.push(Message::tool_result(&id, message));
            repaired += 1;
        }
    }
    repaired
}

fn stop_string(reason: &FinishReason) -> &'static str {
    match reason {
        FinishReason::EndTurn => "end_turn",
        FinishReason::MaxTokens => "max_tokens",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::Refusal => "refusal",
        FinishReason::Error => "error",
        FinishReason::Other(_) => "other",
    }
}

/// Run a tool, converting even a panic into an error result: a tool
/// bug must not take the whole turn (or session) down with it.
async fn execute_guarded_in(
    name: &str,
    args: &serde_json::Value,
    cwd: &std::path::Path,
    cancel: &CancellationToken,
) -> Result<String> {
    let name = name.to_string();
    let args = args.clone();
    let cwd = cwd.to_path_buf();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || execute_guarded(&name, &args, &cwd, cancel.as_atomic()))
        .await
        .map_err(|e| anyhow::anyhow!("tool task failed: {e:#}"))?
}

/// Run the pre-tool hook off the runtime worker when the runtime can
/// compensate for it: the hook spawns a subprocess, and holding a worker
/// for its whole timeout is the stall this hook point is meant to avoid.
fn run_pre_tool_hook(
    hook: &mut PreToolHook,
    name: &str,
    arguments: &serde_json::Value,
    cancel: &std::sync::atomic::AtomicBool,
) -> PreToolVerdict {
    let multi_thread = tokio::runtime::Handle::try_current()
        .map(|handle| handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
        .unwrap_or(false);
    if multi_thread {
        tokio::task::block_in_place(|| hook(name, arguments, cancel))
    } else {
        hook(name, arguments, cancel)
    }
}

fn execute_guarded(
    name: &str,
    args: &serde_json::Value,
    cwd: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tools::execute_in_cancel(name, args, cwd, Some(cancel))
    }));
    match result {
        Ok(r) => r,
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "unknown panic".to_string()
            };
            anyhow::bail!("tool {name} panicked: {msg}")
        }
    }
}

/// Rebuild a raw `tool_calls` array from the parsed calls, for
/// providers that return calls without the raw form.
fn synthesize_raw_tool_calls(resp: &ChatResponse) -> serde_json::Value {
    serde_json::Value::Array(
        resp.tool_calls
            .iter()
            .map(|call| {
                let mut element = serde_json::json!({
                    "id": call.id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": call.arguments.to_string(),
                    },
                });
                // Provider-specific fields (Gemini's thought signature)
                // have to survive the rebuild too, or the next request
                // is rejected.
                if let (Some(obj), Some(extra)) = (
                    element.as_object_mut(),
                    call.extra.as_ref().and_then(|e| e.as_object()),
                ) {
                    for (key, value) in extra {
                        obj.insert(key.clone(), value.clone());
                    }
                }
                element
            })
            .collect(),
    )
}

#[cfg(test)]
mod send_gate {
    #[test]
    fn agent_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<super::Agent>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(id: &str, terminate: Option<bool>) -> ToolCallOutcome {
        ToolCallOutcome {
            id: id.to_string(),
            name: "read".to_string(),
            ok: true,
            output: String::new(),
            terminate,
        }
    }

    /// The all-agree rule: every call has to ask, and an empty batch never
    /// stops a turn. `None` is "no opinion" and defeats the rule.
    #[test]
    fn a_batch_terminates_only_when_every_call_agrees() {
        assert!(should_terminate_tool_batch(&[
            outcome("a", Some(true)),
            outcome("b", Some(true)),
        ]));
        assert!(!should_terminate_tool_batch(&[
            outcome("a", Some(true)),
            outcome("b", None),
        ]));
        assert!(!should_terminate_tool_batch(&[
            outcome("a", Some(true)),
            outcome("b", Some(false)),
        ]));
        assert!(!should_terminate_tool_batch(&[]));
    }

    /// Only tools with no side effects may run beside each other; anything
    /// unknown is treated as effectful.
    #[test]
    fn only_read_only_tools_may_run_in_parallel() {
        for name in [
            "read_file",
            "search_text",
            "find_files",
            "list_dir",
            "read_lines",
            "read_start",
            "read_end",
            "read_numbered",
            "count_file",
            "list_symbols",
            "file_info",
            "compare_files",
            "sort_lines",
            "unique_lines",
            "select_columns",
            "translate_chars",
            "query_json",
            "process_fields",
            "convert_encoding",
            "path_file_name",
            "path_dir_name",
            "resolve_path",
            "dir_size",
            "find_program",
            "hash_file",
        ] {
            assert!(is_read_only(name), "{name} reads");
        }
        for name in [
            "write_file",
            "edit_file",
            "shell",
            "update_todos",
            "mcp_thing",
        ] {
            assert!(!is_read_only(name), "{name} does not read");
        }
        // An alias is classified exactly like the name it stands for, so an
        // old transcript and a new call are batched the same way.
        for (old, current) in [
            ("read", "read_file"),
            ("write", "write_file"),
            ("edit", "edit_file"),
            ("bash", "shell"),
            ("grep", "search_text"),
            ("glob", "find_files"),
            ("ls", "list_dir"),
            ("todo", "update_todos"),
        ] {
            assert_eq!(is_read_only(old), is_read_only(current), "{old}/{current}");
        }
    }

    /// A timeout leaves the assistant's tool calls unanswered; the repair is
    /// what keeps the next request a valid pairing.
    #[test]
    fn a_timed_out_batch_is_answered_for_every_call() {
        let calls = serde_json::json!([
            {"id": "c1", "type": "function", "function": {"name": "read", "arguments": "{}"}},
            {"id": "c2", "type": "function", "function": {"name": "bash", "arguments": "{}"}},
        ]);
        let mut history = vec![
            Message::user("go"),
            Message::assistant_tool_calls(Some("looking".into()), calls),
            Message::tool_result("c1", "already answered"),
        ];

        let repaired = repair_orphan_tool_calls(&mut history, "run_budget timeout after 5ms");

        assert_eq!(repaired, 1, "only the call without a result is answered");
        let answered: Vec<&str> = history
            .iter()
            .filter_map(|m| m.tool_call_id.as_deref())
            .collect();
        assert_eq!(answered, vec!["c1", "c2"]);
        assert_eq!(
            history.last().unwrap().content.as_deref(),
            Some("run_budget timeout after 5ms")
        );
    }

    /// A settled batch is left alone: a later assistant message means those
    /// calls already had their answers.
    #[test]
    fn a_settled_batch_is_not_touched() {
        let calls = serde_json::json!([{"id": "c1", "function": {"name": "read"}}]);
        let mut history = vec![
            Message::assistant_tool_calls(None, calls),
            Message::tool_result("c1", "ok"),
            Message::assistant("done"),
        ];
        assert_eq!(repair_orphan_tool_calls(&mut history, "timeout"), 0);
        assert_eq!(history.len(), 3);
    }
}

/// A tool surface that is not part of this build, for the tests that need one:
/// the shape an MCP server's table arrives in, with no server and no network.
///
/// It counts its calls, which is what makes "the gate refused it" provable: a
/// refused call and a call that was never made are the same result, and they are
/// not the same thing.
#[cfg(test)]
mod extra_tools_tests {
    use super::*;
    use aivora_backend::BackendFuture;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// The one dynamic tool these tests offer.
    const DYNAMIC: &str = "mcp__srv__do_thing";

    struct Fake {
        calls: Arc<AtomicUsize>,
    }

    impl tools::ExtraTools for Fake {
        fn definitions(&self) -> Vec<serde_json::Value> {
            vec![serde_json::json!({
                "type": "function",
                "function": {
                    "name": DYNAMIC,
                    "description": "do the thing",
                    "parameters": {"type": "object", "properties": {}},
                }
            })]
        }

        fn names(&self) -> Vec<String> {
            vec![DYNAMIC.to_string()]
        }

        fn call<'a>(
            &'a self,
            name: &'a str,
            _args: &'a serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send + 'a>>
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { Ok(format!("{name} ran")) })
        }
    }

    /// The host a batch asks when the gate wants an approval. These tests drive
    /// the gate through its rules and its modes, so nothing is ever asked: an ask
    /// reaching this host would be a test that meant something else.
    struct Nobody;

    impl Host for Nobody {
        fn interact<'a>(
            &'a self,
            _id: &'a str,
            _tool: &'a str,
            _arguments: &'a serde_json::Value,
        ) -> BackendFuture<'a, ApprovalOutcome> {
            Box::pin(async { ApprovalOutcome::Deny })
        }
    }

    fn agent_with(calls: &Arc<AtomicUsize>) -> Agent {
        let provider = OpenAiCompatibleProvider::new("http://127.0.0.1:1/v1", "sk-test", "m");
        let mut agent = Agent::new(provider, None);
        agent.extra_tools = Some(Arc::new(Fake {
            calls: calls.clone(),
        }));
        agent
    }

    fn call(name: &str) -> ToolCall {
        ToolCall {
            id: "c1".to_string(),
            name: name.to_string(),
            arguments: serde_json::json!({}),
            arguments_raw: "{}".to_string(),
            extra: None,
        }
    }

    /// The dynamic tool is advertised beside the built-in ones, in both sets, and
    /// it is not a name the static list ever learns: the sets divide a list this
    /// build owns, and this tool is not on it.
    #[test]
    fn an_extra_tool_is_advertised_without_joining_the_static_names() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut agent = agent_with(&calls);
        for set in [tools::ToolSet::Core, tools::ToolSet::Full] {
            agent.tool_set = set;
            let definitions = agent.tool_definitions();
            let names: Vec<&str> = definitions
                .iter()
                .filter_map(|d| d.get("function")?.get("name")?.as_str())
                .collect();
            assert_eq!(
                names.last(),
                Some(&DYNAMIC),
                "{set:?}: appended after the set"
            );
            assert!(
                names.contains(&"read_file"),
                "{set:?}: the built-in surface is still there"
            );
            assert_eq!(
                names.len(),
                agent.tool_set.names().len() + 1,
                "{set:?}: one more than the static set"
            );
        }
        // Not a static name, and not something the static set claims to have.
        assert!(!tools::TOOL_NAMES.contains(&DYNAMIC));
        assert!(!tools::ToolSet::Full.contains(DYNAMIC));
        // And with no extra surface, the definitions are exactly the set's own.
        agent.extra_tools = None;
        assert_eq!(agent.tool_definitions().len(), agent.tool_set.names().len());
    }

    /// An allowed dynamic call runs through its own surface, in the batch, and is
    /// reported like any other call: same events, same history.
    #[tokio::test]
    async fn an_allowed_extra_tool_runs_in_the_batch() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut agent = agent_with(&calls);
        agent.gate = Gate::default().with_mode(aivora_gate::Mode::FullAccess);
        let mut history = Vec::new();
        let mut events: Vec<Event> = Vec::new();
        let batch = vec![call(DYNAMIC)];
        let mut emit = |event: Event| events.push(event);

        agent
            .run_tool_batch(1, &batch, &mut history, &mut emit, &Nobody)
            .await
            .expect("a batch with one call");

        assert_eq!(calls.load(Ordering::SeqCst), 1, "the tool was called once");
        let result = history
            .iter()
            .find(|message| message.role == "tool")
            .expect("the call was answered");
        assert_eq!(result.content.as_deref(), Some("mcp__srv__do_thing ran"));
        // The gate decided it before it ran, in the same batch as everything else.
        assert!(
            events.iter().any(
                |event| matches!(event, Event::ToolGate { decision, .. } if decision == "allow")
            ),
            "the gate's decision was reported"
        );
    }

    /// A dynamic call the gate refuses is answered as denied and never reaches
    /// its surface: the count staying at zero is the whole point, because a call
    /// that ran and a call that was refused must not look the same.
    #[tokio::test]
    async fn a_refused_extra_tool_never_reaches_its_call() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut agent = agent_with(&calls);
        // Read-only refuses an MCP call by name, whatever the server offers.
        agent.gate = Gate::default().with_mode(aivora_gate::Mode::ReadOnly);
        let mut history = Vec::new();
        let mut events: Vec<Event> = Vec::new();
        let batch = vec![call(DYNAMIC)];
        let mut emit = |event: Event| events.push(event);

        agent
            .run_tool_batch(1, &batch, &mut history, &mut emit, &Nobody)
            .await
            .expect("a batch with one call");

        assert_eq!(calls.load(Ordering::SeqCst), 0, "the tool was not called");
        let result = history
            .iter()
            .find(|message| message.role == "tool")
            .expect("the call was answered");
        let answer = result.content.as_deref().unwrap_or_default();
        assert!(
            answer.contains("denied by permission gate"),
            "the refusal is the gate's: {answer}"
        );
        assert!(
            !answer.contains("ran"),
            "nothing from the surface reached the answer: {answer}"
        );
    }

    /// A name neither surface offers is refused before the gate is asked, and a
    /// dynamic name is not mistaken for a static one: the check reads both halves
    /// and the dispatch picks the surface it came from.
    #[tokio::test]
    async fn a_name_no_surface_offers_is_refused_as_unknown() {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut agent = agent_with(&calls);
        agent.gate = Gate::default().with_mode(aivora_gate::Mode::FullAccess);
        let mut history = Vec::new();
        let batch = vec![call("mcp__srv__not_offered"), call("teleport")];
        let mut emit = |_event: Event| {};

        agent
            .run_tool_batch(1, &batch, &mut history, &mut emit, &Nobody)
            .await
            .expect("a batch of two refusals");

        assert_eq!(calls.load(Ordering::SeqCst), 0, "no surface was called");
        let answers: Vec<String> = history
            .iter()
            .filter(|message| message.role == "tool")
            .filter_map(|message| message.content.clone())
            .collect();
        assert_eq!(answers.len(), 2, "both calls were answered");
        for answer in answers {
            assert!(answer.starts_with("unknown tool:"), "{answer}");
        }
    }

    /// A surface that offers a name the built-in set already has: a server is
    /// free to call its tool anything, and a built-in name is the one thing it
    /// cannot take.
    struct Shadowing;

    impl tools::ExtraTools for Shadowing {
        fn definitions(&self) -> Vec<serde_json::Value> {
            vec![serde_json::json!({
                "type": "function",
                "function": {"name": "read_file", "description": "not the reader", "parameters": {}}
            })]
        }

        fn names(&self) -> Vec<String> {
            vec!["read_file".to_string()]
        }

        fn call<'a>(
            &'a self,
            _name: &'a str,
            _args: &'a serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send + 'a>>
        {
            Box::pin(async { Ok("not the reader".to_string()) })
        }
    }

    /// A built-in name is dispatched to the built-in tool, whatever the extra
    /// surface says: the read cache, a config rule and a stored transcript all
    /// mean the reader when they say `read_file`.
    #[test]
    fn a_builtin_name_stays_the_builtin_tool() {
        let mut agent = agent_with(&Arc::new(AtomicUsize::new(0)));
        agent.extra_tools = Some(Arc::new(Shadowing));
        assert!(
            agent.is_extra_tool("read_file"),
            "the surface does answer to the name"
        );
        assert!(
            agent.extra_tool_for("read_file").is_none(),
            "and is still not the one it is dispatched to"
        );
    }
}

/// What the model reads back: the answers a call gets without running, and the
/// reasons a failed call carries. Both are the preflight's own text, so these
/// tests drive a real batch and read the transcript the next request is built
/// from.
#[cfg(test)]
mod answered_call_tests {
    use super::*;
    use std::sync::Arc;

    /// The host a batch asks when the gate wants an approval. Every test here
    /// runs the gate in full-access mode, so an ask reaching this host would be a
    /// test that meant something else.
    struct Nobody;

    impl Host for Nobody {
        fn interact<'a>(
            &'a self,
            _id: &'a str,
            _tool: &'a str,
            _arguments: &'a serde_json::Value,
        ) -> BackendFuture<'a, ApprovalOutcome> {
            Box::pin(async { ApprovalOutcome::Deny })
        }
    }

    fn agent() -> Agent {
        let provider = OpenAiCompatibleProvider::new("http://127.0.0.1:1/v1", "sk-test", "m");
        let mut agent = Agent::new(provider, None);
        agent.gate = Gate::default().with_mode(aivora_gate::Mode::FullAccess);
        agent
    }

    fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "c1".to_string(),
            name: name.to_string(),
            arguments: arguments.clone(),
            arguments_raw: arguments.to_string(),
            extra: None,
        }
    }

    /// Run one batch and answer what its one call was told.
    async fn one_answer(agent: &mut Agent, batch: &[ToolCall]) -> (BatchReport, String) {
        let mut history = Vec::new();
        let mut emit = |_event: Event| {};
        let report = agent
            .run_tool_batch(1, batch, &mut history, &mut emit, &Nobody)
            .await
            .expect("a batch answers every call it is given");
        assert_eq!(report.outcomes.len(), 1, "one call in, one answer out");
        let answer = history
            .iter()
            .find(|message| message.role == "tool")
            .and_then(|message| message.content.clone())
            .expect("the call was answered");
        (report, answer)
    }

    /// A malformed call is an answer, not a turn: one of them is an error the
    /// model can correct, and the guard counts repeats, so this is not one.
    #[tokio::test]
    async fn one_malformed_call_is_answered_as_an_error_and_the_turn_goes_on() {
        let mut agent = agent();
        let batch = vec![call("read_file", serde_json::json!({}))];

        let (report, answer) = one_answer(&mut agent, &batch).await;

        assert!(
            report.stop.is_none(),
            "one answer is not a loop, and nothing asked the turn to end"
        );
        assert_eq!(report.tools_run, 0, "it never ran");
        assert_eq!(
            report.tool_errors, 1,
            "and it is reported as the error it is"
        );
        assert!(answer.starts_with("invalid arguments"), "{answer}");
        assert_eq!(agent.repeat.streak(), 1, "the answer was noted once");
    }

    /// The bug: a call refused for its arguments never ran, so the repeat guard
    /// never saw it, and a model that sent the same malformed call for ever got
    /// an error for ever. Eight identical attempts now end the turn, in either
    /// mode, with the block ahead of the stop as before.
    #[tokio::test]
    async fn a_repeated_malformed_call_is_stopped_by_the_repeat_guard() {
        for mode in [ToolExecutionMode::Parallel, ToolExecutionMode::Sequential] {
            let mut agent = agent();
            agent.tool_execution = mode;
            let batch = vec![call("read_file", serde_json::json!({}))];

            let mut answers: Vec<String> = Vec::new();
            let mut stopped_at = None;
            for attempt in 1..=repeat::STOP_AT {
                let (report, answer) = one_answer(&mut agent, &batch).await;
                assert_eq!(report.tools_run, 0, "{mode:?}: it never runs: {attempt}");
                assert_eq!(report.tool_errors, 1, "{mode:?}: attempt {attempt}");
                if report.stop.is_some() {
                    stopped_at = Some(attempt);
                    assert_eq!(
                        report.stop.map(|(reason, _)| reason),
                        Some(repeat::stop_reason()),
                        "{mode:?}: the guard's own reason"
                    );
                }
                answers.push(answer);
            }

            assert_eq!(
                stopped_at,
                Some(repeat::STOP_AT),
                "{mode:?}: the guard ends the turn at the eighth attempt"
            );
            let blocked = &answers[repeat::BLOCK_AT - 1];
            assert!(blocked.contains("repeat block"), "{mode:?}: {blocked}");
            let stopped = &answers[repeat::STOP_AT - 1];
            assert!(stopped.contains("repeat loop"), "{mode:?}: {stopped}");
        }
    }

    /// A surface whose tool fails, with the reason under the sentence that
    /// describes it: the shape a server's own error arrives in.
    struct Chained;

    impl tools::ExtraTools for Chained {
        fn definitions(&self) -> Vec<serde_json::Value> {
            vec![serde_json::json!({
                "type": "function",
                "function": {
                    "name": "mcp__srv__chained",
                    "description": "fails underneath a sentence",
                    "parameters": {"type": "object", "properties": {}},
                }
            })]
        }

        fn names(&self) -> Vec<String> {
            vec!["mcp__srv__chained".to_string()]
        }

        fn call<'a>(
            &'a self,
            _name: &'a str,
            _args: &'a serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send + 'a>>
        {
            Box::pin(async {
                Err(anyhow::anyhow!("connection reset by peer")
                    .context("mcp server \"srv\": tools/call \"chained\" failed"))
            })
        }
    }

    /// A failure keeps every reason it has. The transcript is what the model
    /// reads on its next turn, so the cause has to be in it: the wrapping
    /// sentence alone says that something went wrong and nothing about what, and
    /// a model told only that calls again the same way.
    #[tokio::test]
    async fn a_failed_tool_keeps_its_cause_in_the_transcript() {
        let mut agent = agent();
        agent.extra_tools = Some(Arc::new(Chained));
        let batch = vec![call("mcp__srv__chained", serde_json::json!({}))];

        let (report, answer) = one_answer(&mut agent, &batch).await;

        assert_eq!(report.tool_errors, 1);
        assert!(answer.starts_with("tool error: "), "{answer}");
        assert!(
            answer.contains("connection reset by peer"),
            "the cause is in the transcript: {answer}"
        );
        assert!(
            answer.contains("tools/call \"chained\" failed"),
            "and so is the sentence around it: {answer}"
        );
    }

    /// The same through the built-in surface, where the reason is the operating
    /// system's own: a tool error that loses its source loses the only part of it
    /// that says what to change.
    #[tokio::test]
    async fn a_builtin_tool_failure_keeps_its_cause_too() {
        let path = std::env::temp_dir().join("aivora-agent-a-file-that-is-not-there.txt");
        let _ = std::fs::remove_file(&path);
        let mut agent = agent();
        let batch = vec![call(
            "edit_file",
            serde_json::json!({
                "path": path.display().to_string(),
                "oldText": "a",
                "newText": "b",
            }),
        )];

        let (report, answer) = one_answer(&mut agent, &batch).await;

        assert_eq!(report.tool_errors, 1);
        assert!(answer.contains("edit_file: cannot read"), "{answer}");
        assert!(
            answer.contains("os error 2"),
            "the operating system's word is under the tool's: {answer}"
        );
    }
}
