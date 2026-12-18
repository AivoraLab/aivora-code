//! The turn loop. Owns context and tool dispatch; knows nothing
//! about terminals or windows. Every tool call goes through the
//! gate, and everything that happens is emitted as a protocol event.
//!
//! Tool calls in one assistant message run sequentially, in order:
//! later calls may depend on earlier writes, and gate prompts must
//! not race. Steering / follow-up message queues and parallel tool
//! execution are deliberately deferred until a surface needs them.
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

use aivora_backend::{BackendFuture, CancellationToken, Host, TurnOutcome};
use aivora_gate::{
    classify_tool, CallContext, CallRequest, Decision, Gate, GrantGroup, ToolKind as GateToolKind,
};
use aivora_protocol::{ApprovalOutcome, Event, Role, StopReason, Usage};
use aivora_provider::{ChatResponse, FinishReason, Message, OpenAiCompatibleProvider, StreamEvent};
use aivora_tools as tools;
use anyhow::Result;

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
    pub max_rounds: usize,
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
}

impl Agent {
    /// `max_rounds` is clamped to at least 1: a turn that can
    /// never call a tool is a config error, not a mode (the config
    /// loader rejects 0 outright).
    pub fn new(provider: OpenAiCompatibleProvider, max_rounds: usize) -> Self {
        Self {
            provider,
            gate: Gate::default(),
            max_rounds: max_rounds.max(1),
            session_id: None,
            pre_tool_hook: None,
            audit_log_path: None,
            streaming: true,
            last_outcome: None,
            cwd: std::env::current_dir().unwrap_or_default(),
            cancel: CancellationToken::new(),
            turn: 0,
            message_seq: 0,
        }
    }

    /// Install a fresh cancellation token for the turn about to run and
    /// hand it back, so a cancel meant for the previous turn cannot leak
    /// into this one. The caller races the returned token against Ctrl+C.
    pub fn begin_turn(&mut self) -> CancellationToken {
        self.cancel = CancellationToken::new();
        self.cancel.clone()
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

    /// Turn loop with async host interaction: approval awaits
    /// `host.interact(..)` racing the cancellation token, so no
    /// thread is held while the user decides.
    pub async fn run_turn_host(
        &mut self,
        history: &mut Vec<Message>,
        user_input: &str,
        emit: &mut (dyn FnMut(Event) + Send),
        host: &dyn Host,
    ) -> Result<TurnReport> {
        self.turn += 1;
        let turn = self.turn;
        emit(Event::TurnStarted { turn });
        emit(Event::UserMessage {
            text: user_input.to_string(),
        });
        history.push(Message::user(user_input));

        let mut tools_run = 0usize;
        let mut tools_denied = 0usize;
        let mut tool_errors = 0usize;
        let mut continuations = 0usize;

        let tool_defs = tools::definitions();
        for _ in 0..self.max_rounds {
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
            // A cancel during the request drops the connection, so this
            // returns immediately with nothing to record.
            let Some((resp, prefix, used, still_truncated)) = self
                .chat_with_continuation(history, &tool_defs, emit)
                .await?
            else {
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

            for (index, call) in resp.tool_calls.iter().enumerate() {
                // A cancel between calls: answer every call that did not
                // run, so the transcript keeps its call/result pairing and
                // the next request is valid.
                if self.cancel.is_cancelled() {
                    let result = "cancelled before this call could run".to_string();
                    for pending in &resp.tool_calls[index..] {
                        emit(Event::ToolResult {
                            id: pending.id.clone(),
                            name: pending.name.clone(),
                            ok: false,
                            output: result.clone(),
                        });
                        history.push(Message::tool_result(&pending.id, &result));
                    }
                    tool_errors += resp.tool_calls.len() - index;
                    return Ok(self.finish_cancelled(
                        emit,
                        turn,
                        tools_run,
                        tools_denied,
                        tool_errors,
                        continuations,
                    ));
                }
                emit(Event::ToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                });

                // Malformed calls bounce straight back to the model;
                // the user is never asked to approve one.
                if let Err(e) = tools::validate(&call.name, &call.arguments) {
                    tool_errors += 1;
                    emit(Event::ToolResult {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        ok: false,
                        output: e.clone(),
                    });
                    history.push(Message::tool_result(&call.id, &e));
                    continue;
                }

                // Full request, not just the tool name: pattern
                // rules, the blocklist, the read-only bash allowlist
                // and workspace checks all need the subject/args.
                let mut context = CallContext::new()
                    .with_turn(turn)
                    .with_call(call.id.clone());
                if let Some(session) = &self.session_id {
                    context = context.with_session(session.clone());
                }
                let request = CallRequest::new(call.name.clone())
                    .with_args(call.arguments.clone())
                    .with_context(context);

                // Order: blocklist + deny rules, then the pre-tool
                // hook, then grants/mode/approver. The hook fires
                // for every validated call — including ones the
                // gate would allow outright — but a hard deny
                // outranks both its allow and its block reason.
                let hard_deny = self.gate.hard_deny(&request).is_some();
                let hook_block = match &mut self.pre_tool_hook {
                    Some(hook) => match run_pre_tool_hook(
                        hook,
                        &call.name,
                        &call.arguments,
                        self.cancel.as_atomic(),
                    ) {
                        PreToolVerdict::Allow => None,
                        PreToolVerdict::Block(reason) => Some(reason),
                    },
                    None => None,
                };

                // An ask goes to the approver callback only when
                // somebody can answer; otherwise the gate denies it
                // itself, with the reason (and how to allow it) in
                // the verdict. The final decision is what gets
                // recorded (audit log included) and emitted.
                let audit_path = self.audit_log_path.as_deref();
                let mut always = false;
                let mut asked = false;
                let (mut verdict, audit_error) = if let Some(reason) =
                    hook_block.filter(|_| !hard_deny)
                {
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
                    self.gate.decide_resolved(
                        &request,
                        outcome != ApprovalOutcome::Deny,
                        audit_path,
                    )
                } else {
                    self.gate.decide_audited(&request, None, audit_path)
                };

                // Audit failure policy: an effectful call whose
                // decision could not be recorded does not run
                // (fail-closed); a purely reading call proceeds
                // with the failure surfaced as a notice.
                if let Some(error) = audit_error {
                    let effectful = matches!(
                        classify_tool(&call.name),
                        GateToolKind::Write
                            | GateToolKind::Bash
                            | GateToolKind::Web
                            | GateToolKind::Unknown
                    );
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

                let (ok, result) = if verdict.decision == Decision::Allow {
                    tools_run += 1;
                    match execute_guarded_in(&call.name, &call.arguments, &self.cwd, &self.cancel)
                        .await
                    {
                        Ok(out) => (true, out),
                        Err(e) => {
                            tool_errors += 1;
                            (false, format!("tool error: {e}"))
                        }
                    }
                } else {
                    tools_denied += 1;
                    // The gate's own reason, so the model can adapt
                    // (and the user can see what would allow it).
                    (
                        false,
                        format!("denied by permission gate: {}", verdict.reason),
                    )
                };
                emit(Event::ToolResult {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    ok,
                    output: result.clone(),
                });
                history.push(Message::tool_result(&call.id, &result));
            }
        }

        // Round cap hit: one last call without tools so the model
        // can summarize instead of being cut off mid-task.
        let Some((resp, prefix, used, _still_truncated)) =
            self.chat_with_continuation(history, &[], emit).await?
        else {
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
            if truncated && resp.tool_calls.is_empty() && used < MAX_CONTINUATIONS {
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
        emit(Event::AssistantMessage { text: text.clone() });
        if empty_final {
            emit(Event::notice(format!(
                "assistant returned an empty final message ({tools_run} tool call(s) ran)"
            )));
        }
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

/// Provider finish reason in protocol stop vocabulary. The
/// provider's `as_str` already uses these names; mapping explicitly
/// keeps the agent's contract stable if either side renames.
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
        .map_err(|e| anyhow::anyhow!("tool task failed: {e}"))?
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
