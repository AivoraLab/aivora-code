//! In-process backend: owns the turn state (agent, history, recorder,
//! hooks) and drives `Agent::run_turn_host` for every surface.
//!
//! Surfaces never touch the agent. They call `prompt`, read the update
//! stream from `subscribe`, answer approvals through
//! `resolve_interaction`, answer a plan through `plan_decision`, and stop a
//! turn through `cancel`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aivora_agent::compaction::{
    effective_reserve, estimate_messages_tokens, estimate_text_tokens, estimate_tool_tokens,
    CompactionSettings,
};
use aivora_agent::Agent;
use aivora_backend::{
    AgentBackend, BackendError, BackendFuture, CancellationToken, ErrorInfo, Host, TurnHandle,
    TurnOutcome,
};
use aivora_config::{run_hooks_cancellable, Hook, HookEventKind};
use aivora_protocol::{ApprovalOutcome, Envelope, Event, Origin, PlanDecision, PromptRequest};
use aivora_provider::{Endpoint, Message};
use aivora_telemetry::TelemetrySink;
use tokio::sync::{broadcast, oneshot};

use crate::SessionStore;

/// Events kept per subscriber before it lags. Wide enough that a fast
/// streaming turn does not drop frames for a surface rendering them.
const UPDATE_BUFFER: usize = 1024;

/// The posture a planning turn runs in, spelled the way the config file spells
/// it. `Revise` keeps the session there: the reader asked for another plan, not
/// for work.
const PLAN_MODE: &str = "plan";

/// The posture a session starts in, for a plan whose pre-plan posture nobody
/// recorded: a session configured to open in plan never left a posture behind,
/// and the gate's own default is the one answer that widens nothing.
const DEFAULT_MODE: &str = "ask";

/// The words `Run` puts in front of the model: the plan is the one it wrote, so
/// this says what to do with it rather than repeating it.
///
/// A harness line in the language the system prompt is written in, not in the
/// language the surface speaks: the reader's own words travel unchanged through
/// `Revise`, and this is the one message here that is nobody's own.
const PLAN_APPROVED: &str = "The plan is approved: execute it step by step now, and keep the \
                             checklist current as you go — mark each step `in_progress` when you \
                             start it and `completed` when it is done, with `update_todos`.";

/// Read the posture in `word` and set it through the agent, which is the one
/// place the posture changes and the one place that says so. Answers whether the
/// word was one this build knows.
///
/// The word is parsed here rather than carried as the gate's own type: this
/// module speaks the config file's words, and a surface that names a posture
/// never learns what the gate is made of. A word nobody here knows changes
/// nothing — the callers have already read the posture back from the gate they
/// meant to move.
fn announce_mode(shared: &Shared, state: &mut State, word: &str) -> bool {
    let Ok(mode) = word.parse() else {
        return false;
    };
    let State {
        agent, recorder, ..
    } = state;
    let updates = shared.updates.clone();
    let mut emit = move |event: Event| {
        let envelope = recorder.record(event);
        let _ = updates.send(envelope);
    };
    agent.set_mode(mode, &mut emit);
    true
}

/// Records one session: assigns sequence numbers, stores each envelope,
/// mirrors it to telemetry, and holds the session lease.
pub struct Recorder {
    session: String,
    seq: u64,
    store: Arc<Mutex<SessionStore>>,
    telemetry: Option<TelemetrySink>,
    /// Turn the current events belong to, tracked from
    /// turn_started/turn_ended so envelopes carry it.
    turn: Option<u64>,
    /// This process holds the session lease; Drop releases it.
    lease_held: bool,
    last_heartbeat: std::time::Instant,
    /// The streamed text gathered so far, waiting for the next durable
    /// boundary; see [`Recorder::gather_frame`].
    pending_frame: Option<Envelope>,
}

impl Recorder {
    pub fn new(
        session: String,
        seq: u64,
        store: Arc<Mutex<SessionStore>>,
        telemetry: Option<TelemetrySink>,
    ) -> Self {
        Self {
            session,
            seq,
            store,
            telemetry,
            turn: None,
            lease_held: true,
            last_heartbeat: std::time::Instant::now(),
            pending_frame: None,
        }
    }

    /// Assign an envelope to `event`, persist it, and hand it back so the
    /// caller broadcasts exactly what was stored.
    pub fn record(&mut self, event: Event) -> Envelope {
        if let Event::TurnStarted { turn } = &event {
            self.turn = Some(*turn);
        }
        let turn_ended = matches!(event, Event::TurnEnded { .. });
        let mut envelope = Envelope::new(&self.session, self.seq, event).with_origin(Origin::Live);
        if let Some(turn) = self.turn {
            envelope = envelope.with_turn(turn);
        }
        if turn_ended {
            self.turn = None;
        }
        self.seq += 1;
        let json = envelope.to_json();
        {
            let store = self.store.lock().unwrap();
            // A lost event is not fatal mid-turn, but it must not be
            // silent: a session that cannot record cannot be replayed.
            if let Err(error) = store.append_event(&self.session, envelope.seq, &json) {
                eprintln!(
                    "warning: session {}: could not record event {}: {error:#}",
                    self.session, envelope.seq
                );
            }
            // Belt and braces next to the heartbeat task: event flow
            // (streaming chunks included) also refreshes the lease.
            if self.lease_held && self.last_heartbeat.elapsed().as_secs() >= 20 {
                if let Err(error) = store.heartbeat_lease(&self.session, std::process::id()) {
                    eprintln!(
                        "warning: session {}: could not refresh the lease: {error:#}",
                        self.session
                    );
                }
                self.last_heartbeat = std::time::Instant::now();
            }
        }
        // Nothing gathers when there is no trail to write: a run without a sink
        // would otherwise copy every frame of every reply for nothing.
        if self.telemetry.is_some() {
            // A streaming frame is gathered for the trail; every other event is a
            // durable boundary, so whatever has gathered is handed over first.
            match &envelope.event {
                Event::MessageChunk { .. } | Event::ThoughtChunk { .. } => {
                    self.gather_frame(envelope.clone())
                }
                _ => {
                    self.flush_frames();
                    self.record_telemetry(&envelope);
                }
            }
        }
        envelope
    }

    /// Hand `frame` to telemetry, printing rather than failing: the turn runs on
    /// whether or not the trail was written.
    fn record_telemetry(&self, envelope: &Envelope) {
        if let Some(t) = &self.telemetry {
            if let Err(error) = t.record(envelope) {
                eprintln!(
                    "warning: session {}: telemetry could not record event {}: {error:#}",
                    self.session, envelope.seq
                );
            }
        }
    }

    /// Take in one streaming frame for the telemetry trail.
    ///
    /// A reply arrives one frame per token, and the sink used to write a row —
    /// and a commit — for each of them. The durable store keeps every frame; the
    /// trail only needs to say what was said, so the frames of one message are
    /// folded into the envelope of the first and handed over at the next
    /// boundary. Keeping the first envelope rather than minting a new one is what
    /// keeps the trail's sequence numbers consistent with the store's: the folded
    /// record stands in the slot of the first frame it swallowed, and the frames
    /// after it leave no slot to collide with.
    fn gather_frame(&mut self, frame: Envelope) {
        match self.pending_frame.take() {
            None => self.pending_frame = Some(frame),
            Some(mut carried) => {
                if fold_frame(&mut carried.event, &frame.event) {
                    self.pending_frame = Some(carried);
                } else {
                    // A different message, or a thought after a reply: the run
                    // that was gathering ends here.
                    self.record_telemetry(&carried);
                    self.pending_frame = Some(frame);
                }
            }
        }
    }

    /// Hand over the gathered frames, if any. Called at every durable boundary
    /// and once more when the recorder goes away, so no text is left behind.
    fn flush_frames(&mut self) {
        if let Some(carried) = self.pending_frame.take() {
            self.record_telemetry(&carried);
        }
    }

    /// Replace the stored transcript with `history`.
    pub fn save_history(&self, history: &[Message]) {
        let lines: Vec<String> = history
            .iter()
            .filter_map(|m| serde_json::to_string(m).ok())
            .collect();
        let store = self.store.lock().unwrap();
        if let Err(error) = store.replace_messages(&self.session, &lines) {
            eprintln!(
                "warning: session {}: could not save the transcript: {error:#}",
                self.session
            );
        }
    }

    /// Persist the gate's session grants so a resumed session keeps its
    /// "always" answers. The blob is opaque to the store.
    pub fn persist_grants(&self, agent: &Agent) {
        if let Ok(json) = serde_json::to_string(&agent.gate.grants()) {
            let store = self.store.lock().unwrap();
            if let Err(error) = store.set_permission_grants(&self.session, Some(&json)) {
                eprintln!(
                    "warning: session {}: could not save permission grants: {error:#}",
                    self.session
                );
            }
        }
    }
}

/// Fold `frame`'s text onto `carried` when both belong to the same streamed
/// message, and answer whether it did.
///
/// Two frames belong together only when they speak about the same message and
/// the same stream: a reply's visible text and its reasoning are kept apart on
/// the wire, so a run of one cannot swallow a run of the other.
fn fold_frame(carried: &mut Event, frame: &Event) -> bool {
    match (carried, frame) {
        (
            Event::MessageChunk {
                message_id, text, ..
            },
            Event::MessageChunk {
                message_id: other,
                text: more,
                ..
            },
        ) if message_id == other => {
            text.push_str(more);
            true
        }
        (
            Event::ThoughtChunk { message_id, text },
            Event::ThoughtChunk {
                message_id: other,
                text: more,
            },
        ) if message_id == other => {
            text.push_str(more);
            true
        }
        _ => false,
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // Anything still gathered is text the trail has not seen.
        self.flush_frames();
        if self.lease_held {
            let store = self.store.lock().unwrap();
            if let Err(error) = store.release_lease(&self.session, std::process::id()) {
                eprintln!(
                    "warning: session {}: could not release the lease: {error:#}",
                    self.session
                );
            }
        }
    }
}

/// Everything one running turn needs; `None` in [`Shared::state`] means
/// a turn is in flight.
struct State {
    agent: Agent,
    history: Vec<Message>,
    recorder: Recorder,
}

struct Shared {
    session: String,
    cwd: PathBuf,
    store: Arc<Mutex<SessionStore>>,
    updates: broadcast::Sender<Envelope>,
    pending: Mutex<HashMap<String, oneshot::Sender<ApprovalOutcome>>>,
    state: Mutex<Option<State>>,
    cancel: Mutex<Option<CancellationToken>>,
    /// The running turn's steering queue: a message accepted here is folded
    /// into the conversation at the turn's next round.
    steering: aivora_agent::SteeringQueue,
    /// The queue a follow-up lands in: it starts the next turn, once the
    /// running one has ended.
    follow_up: aivora_agent::SteeringQueue,
    /// The word of the posture this session held before it entered plan, while it
    /// is in plan: what `Run` puts back before executing.
    ///
    /// Kept here rather than asked of the surface because the runtime is what set
    /// the mode, so it is the only thing that knows where the session came from.
    /// The word rather than the gate's own type, for the reason
    /// [`InProcessBackend::set_permission_mode`] gives.
    pre_plan: Mutex<Option<String>>,
    hooks: Vec<Hook>,
    pending_hook_context: Arc<Mutex<Vec<String>>>,
}

impl Shared {
    /// Note the posture a session is leaving as it enters plan, because that is
    /// what `Run` puts back.
    ///
    /// Nothing else is remembered. A move that is not into plan says nothing about
    /// where a plan would be run from, and asking for the posture already in force
    /// is not a move at all; a later trip into plan replaces the word, so the
    /// memory is never older than the offer it answers.
    fn remember_plan(&self, from: &str, to: &str) {
        if from == to || to != PLAN_MODE {
            return;
        }
        *self.pre_plan.lock().unwrap() = Some(from.to_string());
    }

    /// The word `Run` puts the session back under. The memory is spent: one plan
    /// is run once, and a second decision answers a plan that has not arrived yet.
    fn take_pre_plan(&self) -> String {
        self.pre_plan
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| DEFAULT_MODE.to_string())
    }
}

/// Where one window stands, in the parts a surface shows for `/context`.
///
/// Every number comes from `aivora-agent`'s own estimators — the ones the
/// compaction decision is made on — so the panel cannot call a conversation
/// roomy while the next request is already being compacted. The window itself
/// stays an `Option` because a model nobody resolved one for has no threshold,
/// and this type says so rather than inventing a size to divide by.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WindowFacts {
    /// The window a turn would compact against; `None` when nobody resolved it.
    pub window: Option<u32>,
    /// What is held back for the answer: the same reserve the turn compacts at.
    pub reserve: u64,
    /// The system prompt at the head of the history.
    pub system: u64,
    /// The tool definitions sent with every request.
    pub tools: u64,
    /// Everything after the system prompt.
    pub conversation: u64,
}

/// Count [`WindowFacts`] out of the pieces a request is about to carry.
///
/// Kept apart from [`InProcessBackend::window_facts`] so the arithmetic can be
/// tested with no provider and no lock: what a surface shows is these four
/// counts, and taking them is the whole substance of the reading.
pub fn count_window(
    window: Option<u32>,
    compaction: &CompactionSettings,
    tool_definitions: &[serde_json::Value],
    history: &[Message],
) -> WindowFacts {
    // Only the head of the history is the system prompt. Anything a hook
    // appended arrives at the end of the request, and a `system` message further
    // down is a summary or an injection — counting it as the prompt would take
    // it out of the conversation it is really part of.
    let (system, conversation) = match history.split_first() {
        Some((head, tail)) if head.role == "system" => (
            head.content
                .as_deref()
                .map(estimate_text_tokens)
                .unwrap_or(0),
            estimate_messages_tokens(tail),
        ),
        _ => (0, estimate_messages_tokens(history)),
    };
    WindowFacts {
        window,
        // Without a window there is no fraction to cut the reserve down to, so
        // the configured reserve is the only reserve there is; with one, the
        // panel must show the reserve the turn will actually use.
        reserve: match window {
            Some(window) => effective_reserve(window, compaction),
            None => u64::from(compaction.reserve_tokens),
        },
        system,
        tools: estimate_tool_tokens(tool_definitions),
        conversation,
    }
}

/// The in-process backend shared by the CLI surfaces today and the M4
/// daemon tomorrow.
pub struct InProcessBackend {
    shared: Arc<Shared>,
}

impl InProcessBackend {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session: String,
        cwd: PathBuf,
        store: Arc<Mutex<SessionStore>>,
        agent: Agent,
        history: Vec<Message>,
        recorder: Recorder,
        hooks: Vec<Hook>,
        pending_hook_context: Arc<Mutex<Vec<String>>>,
    ) -> Self {
        let (updates, _) = broadcast::channel(UPDATE_BUFFER);
        // The turn owns the agent; the queues are the handles a surface
        // reaches it through.
        let steering = agent.steering.clone();
        let follow_up = agent.follow_up.clone();
        Self {
            shared: Arc::new(Shared {
                session,
                cwd,
                store,
                updates,
                pending: Mutex::new(HashMap::new()),
                state: Mutex::new(Some(State {
                    agent,
                    history,
                    recorder,
                })),
                cancel: Mutex::new(None),
                steering,
                follow_up,
                pre_plan: Mutex::new(None),
                hooks,
                pending_hook_context,
            }),
        }
    }

    pub fn session(&self) -> &str {
        &self.shared.session
    }

    /// The session store, shared with the recorder.
    pub fn store(&self) -> Arc<Mutex<SessionStore>> {
        self.shared.store.clone()
    }

    /// The model the next turn will use, when no turn is running.
    pub fn model(&self) -> Option<String> {
        self.shared
            .state
            .lock()
            .unwrap()
            .as_ref()
            .map(|state| state.agent.provider.model.clone())
    }

    /// Point the agent and the stored session at `model`. Returns false
    /// while a turn is running, since the agent is out of the lock.
    pub fn set_model(&self, model: &str) -> bool {
        let mut guard = self.shared.state.lock().unwrap();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        state.agent.provider.model = model.to_string();
        let store = self.shared.store.lock().unwrap();
        let _ = store.set_model(&self.shared.session, Some(model));
        true
    }

    /// Point the next request at another endpoint: the base URL it goes to, the
    /// key it carries, and the attribution headers the profile sets.
    ///
    /// This is the other half of [`Self::set_model`]. A profile is an endpoint, a
    /// key and a model, and a panel that moved only the model left the request
    /// going to the previous vendor with the previous credential — a switch that
    /// looked like it took and answered from somewhere else. The provider keeps
    /// its client, its timeouts and its reasoning switch: what moved is where the
    /// request goes, not how the session was told to think.
    ///
    /// Returns false while a turn is running, for the reason [`Self::set_model`]
    /// does: the agent belongs to the turn then, and the request it already sent
    /// cannot be recalled.
    pub fn set_endpoint(&self, endpoint: &Endpoint) -> bool {
        let mut guard = self.shared.state.lock().unwrap();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        state.agent.provider.set_endpoint(endpoint);
        true
    }

    /// The endpoint the next request will use. `None` while a turn runs, like
    /// [`Self::model`]: the agent is out of the lock with it.
    pub fn endpoint(&self) -> Option<Endpoint> {
        self.shared
            .state
            .lock()
            .unwrap()
            .as_ref()
            .map(|state| state.agent.provider.endpoint())
    }

    /// The context window the next turn will compact against, in tokens.
    pub fn context_window(&self) -> Option<u32> {
        self.shared
            .state
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|state| state.agent.context_window)
    }

    /// Point the next turn at another thinking level. Empty means "send no
    /// effort at all", which is how a profile that reasons on request is
    /// switched off without restarting the session.
    ///
    /// Returns false while a turn is running, for the same reason
    /// [`Self::set_model`] does: the agent belongs to the turn then.
    pub fn set_reasoning_effort(&self, effort: &str) -> bool {
        let mut guard = self.shared.state.lock().unwrap();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        // The provider keeps the configured effort, and every request reads it
        // unless a per-call override is set; replacing the provider keeps the
        // endpoint, the key and the client it was built with.
        state.agent.provider = state.agent.provider.clone().with_reasoning_effort(effort);
        true
    }

    /// Bound the next answer by `tokens`, without starting the process again.
    /// `None` removes the cap and hands the decision back to the endpoint, which
    /// is what a profile that states no `max_output_tokens` asks for.
    ///
    /// A per-call budget still wins over this — the summariser asks for one of
    /// its own — so moving the cap never resizes a summary.
    ///
    /// Returns false while a turn is running, like the setters around it.
    pub fn set_max_output_tokens(&self, tokens: Option<u32>) -> bool {
        let mut guard = self.shared.state.lock().unwrap();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        state.agent.provider.set_max_output_tokens(tokens);
        true
    }

    /// Resize the window the next turn and `/context` measure against, without
    /// starting the process again. `None` leaves the agent to size itself from
    /// what the provider reports, which is what a profile that states no
    /// `context_limit` asks for.
    ///
    /// Returns false while a turn is running, like the two setters above.
    pub fn set_context_window(&self, window: Option<u32>) -> bool {
        let mut guard = self.shared.state.lock().unwrap();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        state.agent.context_window = window;
        true
    }

    /// Replace the system prompt at the head of the stored history, so a
    /// surface turning a capability on or off takes effect on the next turn.
    ///
    /// The prompt already there is rewritten in place, never joined by a second
    /// one: the head is the only copy a request reads, and a second `system`
    /// message would arrive later in the conversation carrying instructions
    /// that half the requests would ignore.
    ///
    /// Returns false, changing nothing, in the two cases where there is no
    /// prompt to rewrite: a turn is running and the history belongs to it — the
    /// same reason the setters above refuse — or the head is not a `system`
    /// message, which is a conversation this call did not build and must not
    /// reshape by prepending one.
    pub fn set_system_prompt(&self, prompt: &str) -> bool {
        let mut guard = self.shared.state.lock().unwrap();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        let Some(head) = state.history.first_mut() else {
            return false;
        };
        if head.role != "system" {
            return false;
        }
        head.content = Some(prompt.to_string());
        true
    }

    /// Set the posture the gate decides the next tool call under, spelled the
    /// way the config file spells it: `ask`, `plan`, `accept-edits`,
    /// `full-access`, `read-only`.
    ///
    /// The word travels instead of the gate's own type on purpose. A surface
    /// already speaks in these words — the CLI flag, the config key and the
    /// label on the composer's border are all this vocabulary — and handing the
    /// type across would make every caller link the gate just to name a mode it
    /// never inspects. The one thing that does have to be a gate concept, the
    /// parse, stays here: an unknown word changes nothing and says so.
    ///
    /// The move goes through the agent, so the posture change and its
    /// `mode_changed` event are one fact told once: a label that named a posture
    /// the gate never took is the drift the event exists to prevent. Entering plan
    /// also remembers the posture it left, because that is what `plan_decision`
    /// puts back when the reader runs the plan.
    ///
    /// Returns false while a turn runs, like the setters above: the agent
    /// belongs to that turn, and its gate is deciding calls the user already
    /// saw the posture for. Returns false for a word this build does not know.
    pub fn set_permission_mode(&self, word: &str) -> bool {
        let mut guard = self.shared.state.lock().unwrap();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        let from = state.agent.gate.mode().as_str().to_string();
        if !announce_mode(&self.shared, state, word.trim()) {
            return false;
        }
        let to = state.agent.gate.mode().as_str().to_string();
        self.shared.remember_plan(&from, &to);
        true
    }

    /// Say whether a person is at the other end of this session: reading as it
    /// answers, able to type back. See `Agent::interactive` for the one rule it
    /// changes.
    ///
    /// The backend cannot know this on its own — it is a fact about the surface,
    /// not about the session — so the process that opened it says so, once, for
    /// every turn the session runs afterwards. Returns false while a turn runs,
    /// for the reason the setters above refuse: the agent belongs to that turn,
    /// and a turn already under way was started with the answer it had.
    pub fn set_interactive(&self, interactive: bool) -> bool {
        let mut guard = self.shared.state.lock().unwrap();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        state.agent.interactive = interactive;
        true
    }

    /// Hand the session what the turn that just ended cost, in the words the
    /// surface drew its line with, or `None` for nothing at all.
    ///
    /// The numbers are the surface's, not this crate's: a turn is measured where it
    /// is drawn — the usage events and the clock are both there — so this carries a
    /// sentence and adds no second arithmetic. It reaches the model as one more
    /// user message at the start of the next turn, never as part of the system
    /// prompt: that prefix is cached, and a number that changes with every turn
    /// would throw the whole of it away each time.
    ///
    /// Returns false while a turn runs, for the reason the setters around it
    /// refuse: the agent belongs to that turn, and a turn already under way is
    /// answered with the note it started with.
    pub fn set_turn_note(&self, note: Option<String>) -> bool {
        let mut guard = self.shared.state.lock().unwrap();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        state.agent.set_turn_note(note);
        true
    }

    /// Hand the session the tools that are not part of this build: an MCP
    /// server's table, which exists only once a server has answered.
    ///
    /// The backend cannot discover them — they are a fact about the process, not
    /// about the session — so the process that started them says so, once, for
    /// every turn the session runs afterwards. `None` takes them away again and
    /// leaves the built-in surface as it was. Returns false while a turn runs,
    /// for the reason the setters above refuse: the agent belongs to that turn,
    /// and a turn already under way was started advertising the tools it had.
    pub fn set_extra_tools(&self, tools: Option<Arc<dyn aivora_agent::ExtraTools>>) -> bool {
        let mut guard = self.shared.state.lock().unwrap();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        state.agent.extra_tools = tools;
        true
    }

    /// The extra tools the next turn will advertise. `None` while a turn runs, or
    /// when this session was handed none.
    pub fn has_extra_tools(&self) -> bool {
        let guard = self.shared.state.lock().unwrap();
        guard
            .as_ref()
            .is_some_and(|state| state.agent.extra_tools.is_some())
    }

    /// Whether the next turn will treat a question to the reader as the end of a
    /// turn rather than as a stall. `None` while a turn runs, like the readings
    /// around it.
    pub fn interactive(&self) -> Option<bool> {
        let guard = self.shared.state.lock().unwrap();
        let state = guard.as_ref()?;
        Some(state.agent.interactive)
    }

    /// The posture the next call will be decided under, in the same words
    /// [`Self::set_permission_mode`] takes. `None` while a turn runs, for the
    /// reason the setters refuse: the gate is out of the lock with it.
    pub fn permission_mode(&self) -> Option<String> {
        let guard = self.shared.state.lock().unwrap();
        let state = guard.as_ref()?;
        Some(state.agent.gate.mode().as_str().to_string())
    }

    /// Where the window stands right now: the four parts, the window and the
    /// reserve a turn would compact at.
    ///
    /// `None` while a turn runs, for the same reason [`Self::model`] is: the
    /// agent belongs to the turn and is out of the lock, so there is no history
    /// to count. A surface then says it could not read the window instead of
    /// showing a breakdown of a conversation it cannot see.
    pub fn window_facts(&self) -> Option<WindowFacts> {
        let guard = self.shared.state.lock().unwrap();
        let state = guard.as_ref()?;
        Some(count_window(
            state.agent.context_window,
            &state.agent.compaction,
            &state.agent.tool_definitions(),
            &state.history,
        ))
    }

    /// Compact the stored conversation now: what `/compact` asks for.
    ///
    /// The same path an automatic compaction takes, so the summary and the
    /// stored transcript agree whichever way it was triggered. Refused while
    /// a turn runs — the agent belongs to that turn, and rewriting history
    /// underneath it would lose whatever it is in the middle of.
    ///
    /// Returns the one line to show the reader; an error carries the reason
    /// as plain text, since the two expected ones ("nothing to compact",
    /// "still too large") are not failures of the session.
    pub async fn compact_now(&self) -> Result<String, String> {
        let mut state = {
            let mut guard = self.shared.state.lock().unwrap();
            guard
                .take()
                .ok_or_else(|| "a turn is running; compact when it ends".to_string())?
        };
        let result = {
            let State {
                agent,
                history,
                recorder,
            } = &mut state;
            let updates = self.shared.updates.clone();
            // The closure borrows the recorder, so the compaction runs inside
            // its own block and the borrow ends before the transcript is saved.
            let result = {
                let mut emit = |event: Event| {
                    let envelope = recorder.record(event);
                    let _ = updates.send(envelope);
                };
                agent.compact_now(history, &mut emit).await
            };
            recorder.save_history(history);
            result
        };
        *self.shared.state.lock().unwrap() = Some(state);
        match result {
            Ok(report) => Ok(report.describe()),
            Err(error) => Err(format!("{error:#}")),
        }
    }
}

/// Bridges the core's `Host::interact` to whoever answers the
/// `InteractionRequested` event published for the same id.
struct SharedHost {
    shared: Arc<Shared>,
}

impl Host for SharedHost {
    fn interact<'a>(
        &'a self,
        id: &'a str,
        _tool: &'a str,
        _arguments: &'a serde_json::Value,
    ) -> BackendFuture<'a, ApprovalOutcome> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.shared
                .pending
                .lock()
                .unwrap()
                .insert(id.to_string(), tx);
            // A dropped sender means the surface went away; refusing is
            // the only safe answer.
            rx.await.unwrap_or(ApprovalOutcome::Deny)
        })
    }
}

/// Run one turn to completion, restoring the state afterwards. The turn
/// owns the agent for its whole duration, which is why `prompt` takes it
/// out of the lock rather than holding a guard across an await.
async fn execute_turn(shared: Arc<Shared>, state: State, content: String) -> (State, TurnOutcome) {
    let State {
        mut agent,
        mut history,
        mut recorder,
    } = state;

    let token = agent.begin_turn();
    *shared.cancel.lock().unwrap() = Some(token.clone());

    let result = {
        let updates = shared.updates.clone();
        let hooks = shared.hooks.clone();
        let pending_context = shared.pending_hook_context.clone();
        let session_id = shared.session.clone();
        let cwd = shared.cwd.clone();
        let recorder_ref = &mut recorder;
        let hook_cancel = token.clone();
        let mut emit = move |event: Event| {
            if let Event::ToolResult {
                name, ok, output, ..
            } = &event
            {
                if !hooks.is_empty() {
                    let hook_event = serde_json::json!({
                        "event": "tool_result",
                        "tool": name,
                        "ok": ok,
                        "output": output,
                        "session_id": session_id,
                        "project_dir": cwd.to_string_lossy(),
                    });
                    let outcome = run_hooks_cancellable(
                        &hooks,
                        HookEventKind::ToolResult,
                        &hook_event,
                        &session_id,
                        &cwd,
                        Some(hook_cancel.as_atomic()),
                    );
                    for warning in &outcome.warnings {
                        eprintln!("warning: {warning}");
                    }
                    for context in outcome.append_context {
                        eprintln!("hook context: {context}");
                        pending_context.lock().unwrap().push(context);
                    }
                    if let Some(reason) = outcome.blocked {
                        // The tool already ran; a block here can only be
                        // reported, not enforced.
                        eprintln!("hook: tool_result for {name} flagged: {reason}");
                    }
                }
            }
            let envelope = recorder_ref.record(event);
            let _ = updates.send(envelope);
        };

        let host = SharedHost {
            shared: shared.clone(),
        };
        agent
            .run_turn_host(&mut history, &content, &mut emit, &host)
            .await
    };

    *shared.cancel.lock().unwrap() = None;

    let outcome = match &result {
        Ok(report) => report.outcome.clone(),
        Err(error) => TurnOutcome::Failed(ErrorInfo {
            code: "internal".to_string(),
            message: format!("{error:#}"),
        }),
    };

    recorder.save_history(&history);
    recorder.persist_grants(&agent);

    (
        State {
            agent,
            history,
            recorder,
        },
        outcome,
    )
}

impl InProcessBackend {
    /// Take the state a turn is about to own, or say why it cannot have it.
    ///
    /// One turn at a time is the whole of this: the agent is out of the lock for
    /// as long as a turn runs, so a second caller finds nothing to take.
    fn take_state(&self) -> Result<State, BackendError> {
        let mut guard = self.shared.state.lock().unwrap();
        match guard.take() {
            Some(state) => Ok(state),
            None => Err(BackendError::Busy(self.shared.session.clone())),
        }
    }

    /// Hand `state` to a spawned turn over `content` and return the handle the
    /// surface awaits. The state comes back into the lock when the turn ends,
    /// whether or not it reported an outcome of its own.
    fn start_turn(&self, state: State, content: String) -> TurnHandle {
        let (completion, handle) = TurnHandle::channel();
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let (state, outcome) = execute_turn(shared.clone(), state, content).await;
            *shared.state.lock().unwrap() = Some(state);
            completion.complete(outcome);
        });
        handle
    }
}

impl AgentBackend for InProcessBackend {
    fn subscribe(&self) -> broadcast::Receiver<Envelope> {
        self.shared.updates.subscribe()
    }

    fn prompt<'a>(
        &'a self,
        request: PromptRequest,
    ) -> BackendFuture<'a, Result<TurnHandle, BackendError>> {
        Box::pin(async move {
            let state = self.take_state()?;
            Ok(self.start_turn(state, request.content))
        })
    }

    /// Answer the plan the agent offered: run it, revise it, or drop it.
    ///
    /// `Run` puts the session back under the posture it held before it entered
    /// plan — the word this backend remembered when it set the mode, because it is
    /// what set it — and then starts a turn telling the model the plan is approved.
    /// `Revise` starts a planning turn with the reader's words in front of it, and
    /// remembers the posture it left so a later `Run` still has somewhere to go.
    /// `Cancel` starts nothing and writes nothing: the posture stands, the checklist
    /// stands, and the answer is `None` rather than a turn that never was.
    ///
    /// Both postures are changed through [`announce_mode`] before the turn opens,
    /// so the `mode_changed` a surface draws travels ahead of the first event of
    /// the turn that posture decides.
    fn plan_decision<'a>(
        &'a self,
        session: &'a str,
        decision: PlanDecision,
    ) -> BackendFuture<'a, Result<Option<TurnHandle>, BackendError>> {
        Box::pin(async move {
            if session != self.shared.session {
                return Err(BackendError::NoSession(session.to_string()));
            }
            // Nothing to take and nothing to write, so this answers before the
            // lock is reached at all.
            if matches!(decision, PlanDecision::Cancel) {
                return Ok(None);
            }
            let mut state = self.take_state()?;
            let (word, content) = match decision {
                PlanDecision::Run => (self.shared.take_pre_plan(), PLAN_APPROVED.to_string()),
                // A revision with no words behind it is still a planning turn:
                // the surface guards the empty case, and refusing here would drop
                // an answer the reader gave.
                PlanDecision::Revise { feedback } => (PLAN_MODE.to_string(), feedback),
                PlanDecision::Cancel => return Ok(None),
            };
            let from = state.agent.gate.mode().as_str().to_string();
            announce_mode(&self.shared, &mut state, &word);
            let to = state.agent.gate.mode().as_str().to_string();
            self.shared.remember_plan(&from, &to);
            Ok(Some(self.start_turn(state, content)))
        })
    }

    /// Fold a message into the running turn.
    ///
    /// Delivery is at the turn's next round — a request already sent cannot be
    /// changed — so this returns as soon as the message is queued. With no turn
    /// running it is refused rather than queued for later: a message that
    /// silently waited would look sent and then arrive out of nowhere.
    fn steer(&self, session: &str, content: String) -> Result<(), BackendError> {
        if session != self.shared.session {
            return Err(BackendError::NoSession(session.to_string()));
        }
        if !self.is_busy(session) {
            return Err(BackendError::Idle(self.shared.session.clone()));
        }
        self.shared.steering.push(content);
        Ok(())
    }

    /// Start a turn from `content` once the running one has ended.
    ///
    /// Refused when nothing is running: a follow-up has nothing to follow, and
    /// queueing it behind the user's back would deliver it later, out of
    /// nowhere.
    fn follow_up(&self, session: &str, content: String) -> Result<(), BackendError> {
        if session != self.shared.session {
            return Err(BackendError::NoSession(session.to_string()));
        }
        if !self.is_busy(session) {
            return Err(BackendError::Idle(self.shared.session.clone()));
        }
        self.shared.follow_up.push(content);
        Ok(())
    }

    fn cancel(&self, _session: &str) {
        if let Some(token) = self.shared.cancel.lock().unwrap().as_ref() {
            token.cancel();
        }
    }

    fn resolve_interaction(&self, id: &str, outcome: ApprovalOutcome) {
        if let Some(tx) = self.shared.pending.lock().unwrap().remove(id) {
            let _ = tx.send(outcome);
        }
    }

    fn is_busy(&self, _session: &str) -> bool {
        self.shared.state.lock().unwrap().is_none()
    }

    fn shutdown<'a>(&'a self) -> BackendFuture<'a, ()> {
        self.cancel(&self.shared.session);
        Box::pin(async {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aivora_provider::OpenAiCompatibleProvider;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A prompt of 400 bytes, a user turn of 40 and nothing else: the counts are
    /// the estimators' own, so a reader comparing the panel with a compaction
    /// sees one arithmetic rather than two guesses.
    #[test]
    fn the_system_prompt_and_the_conversation_are_counted_apart() {
        let history = vec![
            Message::system(&"s".repeat(400)),
            Message::user(&"u".repeat(40)),
        ];
        let facts = count_window(Some(131_072), &CompactionSettings::default(), &[], &history);
        assert_eq!(facts.system, 100);
        // 4 tokens of per-message overhead plus the text: the user turn only.
        assert_eq!(facts.conversation, 14);
        assert_eq!(facts.tools, 0);
        assert_eq!(
            facts.reserve,
            u64::from(aivora_agent::compaction::DEFAULT_RESERVE_TOKENS)
        );
        assert_eq!(facts.window, Some(131_072));
    }

    /// A history with no system prompt is all conversation, and a window smaller
    /// than the default reserve still reports the reserve the turn will use —
    /// a quarter of it, not the configured number.
    #[test]
    fn a_headless_history_and_a_small_window_are_read_as_the_turn_reads_them() {
        let history = vec![Message::user(&"u".repeat(40))];
        let facts = count_window(Some(8_192), &CompactionSettings::default(), &[], &history);
        assert_eq!(facts.system, 0);
        assert_eq!(facts.conversation, 14);
        assert_eq!(facts.reserve, 2_048);
        // An unresolved window keeps the configured reserve: there is no
        // fraction of nothing to cut it down to.
        let unknown = count_window(None, &CompactionSettings::default(), &[], &history);
        assert_eq!(unknown.window, None);
        assert_eq!(
            unknown.reserve,
            u64::from(aivora_agent::compaction::DEFAULT_RESERVE_TOKENS)
        );
    }

    /// A backend over a throwaway store, holding `history` with no turn in
    /// flight: the state a surface edits between turns.
    fn backend_with(history: Vec<Message>) -> InProcessBackend {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "aivora-runtime-prompt-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Arc::new(Mutex::new(
            SessionStore::open(&dir.join("sessions.db")).unwrap(),
        ));
        let provider = OpenAiCompatibleProvider::new("http://127.0.0.1:1/v1", "sk-test", "m");
        let agent = Agent::new(provider, None);
        let recorder = Recorder::new("s-prompt".to_string(), 0, store.clone(), None);
        InProcessBackend::new(
            "s-prompt".to_string(),
            dir,
            store,
            agent,
            history,
            recorder,
            Vec::new(),
            Arc::new(Mutex::new(Vec::new())),
        )
    }

    /// The history the backend is holding, read the way a surface would find it
    /// after a call: through the state, with no turn running.
    fn history_of(backend: &InProcessBackend) -> Vec<Message> {
        backend
            .shared
            .state
            .lock()
            .unwrap()
            .as_ref()
            .expect("no turn is running")
            .history
            .clone()
    }

    /// The prompt already at the head is rewritten, and nothing is added: a
    /// second `system` message would be instructions the next request carries
    /// after the conversation has already started.
    #[test]
    fn a_new_prompt_replaces_the_one_at_the_head() {
        let backend = backend_with(vec![
            Message::system("skills: none"),
            Message::user("hello"),
        ]);
        assert!(backend.set_system_prompt("skills: review"));
        let history = history_of(&backend);
        assert_eq!(history.len(), 2, "no message is added");
        assert_eq!(history[0].role, "system");
        assert_eq!(history[0].content.as_deref(), Some("skills: review"));
        // The rest of the conversation is untouched.
        assert_eq!(history[1].content.as_deref(), Some("hello"));
    }

    /// A head that is not a system message, or no history at all, is a shape
    /// this call did not build: it refuses rather than prepending a prompt that
    /// would change the conversation.
    #[test]
    fn a_history_without_a_system_head_is_left_alone() {
        let headless = backend_with(vec![Message::user("hi there")]);
        assert!(!headless.set_system_prompt("skills: review"));
        let history = history_of(&headless);
        assert_eq!(history.len(), 1, "nothing is prepended");
        assert_eq!(history[0].role, "user");
        assert_eq!(history[0].content.as_deref(), Some("hi there"));

        let empty = backend_with(Vec::new());
        assert!(!empty.set_system_prompt("skills: review"));
        assert!(history_of(&empty).is_empty(), "nothing is added");
    }

    /// Two calls in a row leave exactly one system message: the prompt is an
    /// edit of the head, not an append.
    #[test]
    fn setting_the_prompt_twice_keeps_one_system_message() {
        let backend = backend_with(vec![Message::system("one"), Message::user("hello")]);
        assert!(backend.set_system_prompt("two"));
        assert!(backend.set_system_prompt("three"));
        let history = history_of(&backend);
        assert_eq!(history.len(), 2);
        assert_eq!(
            history.iter().filter(|m| m.role == "system").count(),
            1,
            "the first prompt is replaced, not joined"
        );
        assert_eq!(history[0].content.as_deref(), Some("three"));
    }

    /// A turn owns the history, so there is no prompt under the lock to edit;
    /// the call says so instead of reaching into a turn's state.
    #[test]
    fn a_running_turn_has_no_prompt_to_edit() {
        let backend = backend_with(vec![Message::system("one")]);
        let running = backend.shared.state.lock().unwrap().take();
        assert!(running.is_some(), "the state is the turn's now");
        assert!(!backend.set_system_prompt("two"));
        *backend.shared.state.lock().unwrap() = running;
        assert_eq!(history_of(&backend)[0].content.as_deref(), Some("one"));
    }

    /// The posture is the gate's own, not a note beside it: after the word
    /// lands, the gate the next call is decided by is the one that says so. A
    /// surface that only relabelled its own title would let the call through.
    #[test]
    fn a_new_posture_reaches_the_gate_the_call_is_decided_by() {
        let backend = backend_with(vec![Message::system("one"), Message::user("hello")]);
        assert_eq!(backend.permission_mode().as_deref(), Some("ask"));
        assert!(backend.set_permission_mode("plan"));
        assert_eq!(backend.permission_mode().as_deref(), Some("plan"));
        let guard = backend.shared.state.lock().unwrap();
        let state = guard.as_ref().expect("no turn is running");
        assert_eq!(state.agent.gate.mode().as_str(), "plan");
        drop(guard);
        // And back again: the ring the reader turns runs both ways.
        assert!(backend.set_permission_mode("full-access"));
        assert_eq!(backend.permission_mode().as_deref(), Some("full-access"));
    }

    /// A word this build does not know changes nothing and says so: a typo in
    /// a flag must not quietly leave the gate where it was while the title
    /// claims otherwise.
    #[test]
    fn an_unknown_posture_is_refused_and_leaves_the_gate_alone() {
        let backend = backend_with(vec![Message::system("one")]);
        assert!(!backend.set_permission_mode("plan-ish"));
        assert!(!backend.set_permission_mode(""));
        assert_eq!(backend.permission_mode().as_deref(), Some("ask"));
    }

    /// A turn owns the gate, so there is no posture under the lock to change,
    /// and none to read either: the call refuses instead of reaching into a
    /// turn whose calls were already decided under the old one.
    #[test]
    fn a_running_turn_keeps_the_posture_it_started_with() {
        let backend = backend_with(vec![Message::system("one")]);
        let running = backend.shared.state.lock().unwrap().take();
        assert!(running.is_some(), "the state is the turn's now");
        assert!(!backend.set_permission_mode("plan"));
        assert_eq!(backend.permission_mode(), None);
        *backend.shared.state.lock().unwrap() = running;
        assert_eq!(backend.permission_mode().as_deref(), Some("ask"));
    }

    /// The tool definitions ride in every request, and they are counted: a
    /// breakdown that left them out would understate the prompt by the whole
    /// tool surface.
    #[test]
    fn the_tool_definitions_are_counted() {
        let definitions =
            vec![serde_json::json!({"type": "function", "function": {"name": "read_file"}})];
        let facts = count_window(
            Some(131_072),
            &CompactionSettings::default(),
            &definitions,
            &[],
        );
        assert_eq!(
            facts.tools,
            aivora_agent::compaction::estimate_tool_tokens(&definitions)
        );
        assert!(facts.tools > 0, "a definition costs tokens");
    }

    /// Whether a reader is present reaches the agent the next turn is run by, so
    /// the stall rule reads the surface's answer and not the default.
    #[test]
    fn the_reader_the_surface_reports_reaches_the_agent() {
        let backend = backend_with(vec![Message::system("one")]);
        assert_eq!(
            backend.interactive(),
            Some(false),
            "a new session says nothing"
        );
        assert!(backend.set_interactive(true));
        assert_eq!(backend.interactive(), Some(true));
        let guard = backend.shared.state.lock().unwrap();
        let state = guard.as_ref().expect("no turn is running");
        assert!(state.agent.interactive, "the turn is started with it");
    }

    /// And a turn that is already running keeps the answer it started with: its
    /// agent is out of the lock, and a rule that changed under it would judge the
    /// turn by a fact that arrived after it began.
    #[test]
    fn a_running_turn_keeps_the_reader_it_started_with() {
        let backend = backend_with(vec![Message::system("one")]);
        let running = backend.shared.state.lock().unwrap().take();
        assert!(running.is_some(), "the state is the turn's now");
        assert!(!backend.set_interactive(true));
        assert_eq!(backend.interactive(), None);
        *backend.shared.state.lock().unwrap() = running;
        assert_eq!(backend.interactive(), Some(false));
    }

    /// What points a session at one endpoint: the base URL of a profile that ends
    /// in a slash, the key it carries, and the two attribution headers.
    fn endpoint_of_router() -> Endpoint {
        Endpoint {
            base_url: "https://router.example/v1/".to_string(),
            api_key: "sk-router".to_string(),
            referer: Some("https://aivora.example".to_string()),
            title: Some("Aivora".to_string()),
        }
    }

    /// The endpoint is four things that move together, and the rest of the
    /// provider is not one of them: a switch that also reset the reasoning switch
    /// would send the next request to the right vendor with the wrong effort.
    #[test]
    fn another_endpoint_reaches_the_provider_and_keeps_the_rest() {
        let backend = backend_with(vec![Message::system("one")]);
        assert!(backend.set_reasoning_effort("high"));

        assert!(backend.set_endpoint(&endpoint_of_router()));

        let endpoint = backend.endpoint().expect("no turn is running");
        assert_eq!(
            endpoint.base_url, "https://router.example/v1",
            "the URL is trimmed the way a configured one is, so both spell one endpoint"
        );
        assert_eq!(endpoint.api_key, "sk-router");
        assert_eq!(endpoint.referer.as_deref(), Some("https://aivora.example"));
        assert_eq!(endpoint.title.as_deref(), Some("Aivora"));
        // Read from the agent itself, not only from the reader: the provider is
        // what a request is built from.
        let shown = {
            let guard = backend.shared.state.lock().unwrap();
            let state = guard.as_ref().expect("no turn is running");
            format!("{:?}", state.agent.provider)
        };
        assert!(
            shown.contains("reasoning_effort: Some(\"high\")"),
            "the movement reset how the session thinks: {shown}"
        );
        assert!(
            shown.contains("base_url: \"https://router.example/v1\""),
            "{shown}"
        );
    }

    /// A switch to a profile that sets no attribution header takes the previous
    /// one's away: an `X-Title` left over from the last vendor is attribution for
    /// a request that is no longer theirs.
    #[test]
    fn an_endpoint_without_headers_clears_the_ones_it_replaced() {
        let backend = backend_with(vec![Message::system("one")]);
        assert!(backend.set_endpoint(&endpoint_of_router()));
        assert!(backend.set_endpoint(&Endpoint {
            base_url: "http://localhost:1234/v1".to_string(),
            api_key: String::new(),
            referer: None,
            title: None,
        }));

        let endpoint = backend.endpoint().expect("no turn is running");
        assert_eq!(endpoint.base_url, "http://localhost:1234/v1");
        assert_eq!(endpoint.api_key, "", "an endpoint that needs no key");
        assert_eq!(endpoint.referer, None);
        assert_eq!(endpoint.title, None);
    }

    /// And a turn owns the provider, so there is no endpoint under the lock to
    /// move: the call refuses and the request that is already out stays where it
    /// was sent.
    #[test]
    fn a_running_turn_keeps_the_endpoint_it_started_with() {
        let backend = backend_with(vec![Message::system("one")]);
        let running = backend.shared.state.lock().unwrap().take();
        assert!(running.is_some(), "the state is the turn's now");
        assert!(!backend.set_endpoint(&endpoint_of_router()));
        assert_eq!(backend.endpoint(), None);
        *backend.shared.state.lock().unwrap() = running;
        let endpoint = backend.endpoint().expect("no turn is running");
        assert_eq!(
            endpoint.base_url, "http://127.0.0.1:1/v1",
            "the endpoint the session opened with"
        );
    }

    /// A tool surface that is not part of this build: one tool, and nothing that
    /// needs a server or a socket.
    struct OneExtraTool;

    impl aivora_agent::ExtraTools for OneExtraTool {
        fn definitions(&self) -> Vec<serde_json::Value> {
            vec![serde_json::json!({
                "type": "function",
                "function": {"name": "mcp__srv__do_thing", "description": "", "parameters": {}}
            })]
        }

        fn names(&self) -> Vec<String> {
            vec!["mcp__srv__do_thing".to_string()]
        }

        fn call<'a>(
            &'a self,
            _name: &'a str,
            _args: &'a serde_json::Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send + 'a>>
        {
            Box::pin(async { Ok("done".to_string()) })
        }
    }

    /// The tools the process started reach the agent the next turn is run by, and
    /// the window count is taken from the same surface the request will send.
    #[test]
    fn the_tools_the_process_started_reach_the_agent() {
        let backend = backend_with(vec![Message::system("one")]);
        assert!(!backend.has_extra_tools(), "a new session says nothing");
        assert!(backend.set_extra_tools(Some(Arc::new(OneExtraTool))));
        assert!(backend.has_extra_tools());
        let (definitions, static_definitions) = {
            let guard = backend.shared.state.lock().unwrap();
            let state = guard.as_ref().expect("no turn is running");
            (
                state.agent.tool_definitions(),
                state.agent.tool_set.definitions(),
            )
        };
        assert_eq!(
            definitions.len(),
            static_definitions.len() + 1,
            "the extra tool is advertised beside the built-in ones"
        );
        // The gauge counts what the next request carries, not the static set: a
        // footer that counted one and a request that sent the other would
        // disagree by exactly the tools this session added.
        let facts = backend.window_facts().expect("no turn is running");
        let with_extra = aivora_agent::compaction::estimate_tool_tokens(&definitions);
        assert_eq!(facts.tools, with_extra);
        assert!(facts.tools > aivora_agent::compaction::estimate_tool_tokens(&static_definitions));

        // Taking them away again leaves the surface as it was.
        assert!(backend.set_extra_tools(None));
        assert!(!backend.has_extra_tools());
    }

    /// And a turn that is already running keeps the surface it started with: its
    /// agent is out of the lock, and tools appearing under it would be tools the
    /// request it already sent never advertised.
    #[test]
    fn a_running_turn_keeps_the_tools_it_started_with() {
        let backend = backend_with(vec![Message::system("one")]);
        let running = backend.shared.state.lock().unwrap().take();
        assert!(running.is_some(), "the state is the turn's now");
        assert!(!backend.set_extra_tools(Some(Arc::new(OneExtraTool))));
        assert!(!backend.has_extra_tools());
        *backend.shared.state.lock().unwrap() = running;
        assert!(!backend.has_extra_tools());
    }

    /// The next posture the stream reports, or `None` when it reports none.
    ///
    /// Read without yielding, so a test can say what an answer said before the
    /// turn it started has run: the events are queued the moment the posture
    /// moves, and the turn only touches the provider afterwards.
    fn said_mode(updates: &mut broadcast::Receiver<Envelope>) -> Option<String> {
        loop {
            match updates.try_recv() {
                Ok(envelope) => {
                    if let Event::ModeChanged { mode } = envelope.event {
                        return Some(mode);
                    }
                }
                Err(_) => return None,
            }
        }
    }

    /// The fallback a plan with no remembered posture goes back to is the gate's
    /// own default, not a word this module invented: a fresh session reports it.
    #[test]
    fn the_fallback_posture_is_the_gates_own_default() {
        let backend = backend_with(vec![Message::system("one")]);
        assert_eq!(backend.permission_mode().as_deref(), Some(DEFAULT_MODE));
    }

    /// A posture change is said, not just made: the event a label is drawn from
    /// travels on the stream the surface reads, which is what keeps the word over
    /// the composer and the gate the next call meets one fact.
    #[test]
    fn a_new_posture_is_announced_on_the_stream() {
        let backend = backend_with(vec![Message::system("one")]);
        let mut updates = backend.subscribe();
        assert!(backend.set_permission_mode("plan"));
        assert_eq!(said_mode(&mut updates).as_deref(), Some("plan"));
        assert!(backend.set_permission_mode("read-only"));
        assert_eq!(said_mode(&mut updates).as_deref(), Some("read-only"));
    }

    /// `Run` puts the session back where it was before plan and opens a turn
    /// there, and the posture the turn opens under is said before the turn's own
    /// first event — a frame that drew `plan` while the gate was already `ask`
    /// would be the drift the event exists to stop.
    #[tokio::test]
    async fn running_the_plan_restores_the_pre_plan_posture_and_starts_a_turn() {
        let backend = backend_with(vec![Message::system("one")]);
        assert!(backend.set_permission_mode("full-access"));
        assert!(backend.set_permission_mode("plan"));
        let mut updates = backend.subscribe();

        let started = backend
            .plan_decision(backend.shared.session.as_str(), PlanDecision::Run)
            .await
            .expect("a session with no turn running takes the decision");
        assert!(started.is_some(), "running a plan is a turn");
        assert!(
            backend.is_busy(backend.shared.session.as_str()),
            "and the turn owns the agent from here"
        );
        assert_eq!(
            said_mode(&mut updates).as_deref(),
            Some("full-access"),
            "the posture the session held before plan, said out loud"
        );

        // And it is the posture the session held *before* plan that comes back,
        // not the one it moved to afterwards: the reader approved the plan under
        // the first, and a move made while it was on screen does not rewrite what
        // it was approved under.
        let moved = backend_with(vec![Message::system("one")]);
        assert!(moved.set_permission_mode("full-access"));
        assert!(moved.set_permission_mode("plan"));
        assert!(moved.set_permission_mode("read-only"));
        let mut updates = moved.subscribe();
        let started = moved
            .plan_decision(moved.shared.session.as_str(), PlanDecision::Run)
            .await
            .expect("a session with no turn running takes the decision");
        assert!(started.is_some());
        assert_eq!(said_mode(&mut updates).as_deref(), Some("full-access"));
    }

    /// `Revise` starts a planning turn carrying the reader's words: the posture it
    /// opens under is plan whatever the session had moved to, and where it moved
    /// from is remembered for the `Run` that may follow.
    #[tokio::test]
    async fn revising_the_plan_starts_a_turn_in_plan_mode() {
        let backend = backend_with(vec![Message::system("one")]);
        assert!(backend.set_permission_mode("accept-edits"));
        let mut updates = backend.subscribe();

        let started = backend
            .plan_decision(
                backend.shared.session.as_str(),
                PlanDecision::Revise {
                    feedback: "read the tests before you plan".to_string(),
                },
            )
            .await
            .expect("a session with no turn running takes the decision");
        assert!(started.is_some(), "a revision is a turn");
        assert_eq!(said_mode(&mut updates).as_deref(), Some("plan"));
    }

    /// `Cancel` runs nothing at all and writes nothing: no turn, no event, the
    /// posture stands and the checklist with it.
    #[tokio::test]
    async fn cancelling_the_plan_starts_no_turn_and_moves_nothing() {
        let backend = backend_with(vec![Message::system("one")]);
        assert!(backend.set_permission_mode("plan"));
        let mut updates = backend.subscribe();

        let started = backend
            .plan_decision(backend.shared.session.as_str(), PlanDecision::Cancel)
            .await
            .expect("a session with no turn running takes the decision");
        assert!(started.is_none(), "nothing runs");
        assert!(
            !backend.is_busy(backend.shared.session.as_str()),
            "so the agent never leaves the session"
        );
        assert_eq!(
            backend.permission_mode().as_deref(),
            Some("plan"),
            "and the posture stands as it was"
        );
        assert!(said_mode(&mut updates).is_none(), "and nothing was said");
    }
}
