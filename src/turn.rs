use super::*;

/// One-word markers of a turn that left work with the user, matched against the
/// lowercased final text. A headless run has nobody to answer them, so the turn
/// is continued instead of ending.
///
/// The second half is the speech of a turn that is handing a decision back
/// rather than making it — approval, a policy the model will not set itself, a
/// question about how to proceed. In a headless run every one of those is a
/// stall, and the nudge exists to say nobody is coming.
const ASK_OR_GIVE_UP_MARKERS: [&str; 17] = [
    "would you like me to",
    "should i ",
    "shall i ",
    "let me know",
    "please confirm",
    "please clarify",
    "need more information",
    "need more detail",
    "i cannot proceed",
    "i can't proceed",
    "unable to proceed",
    "i cannot continue",
    "requires your approval",
    "needs your decision",
    "policy change",
    "up to you",
    "waiting for",
];

/// Words in a request that ask for the work to be checked afterwards. A request
/// without one is a request to change something and stop, which is exactly the
/// turn that must not be nudged: it was never asked to run anything.
///
/// The Vietnamese pair is what the same instruction looks like in the user's own
/// language, and it is matched as a whole word so `kiểm tra` cannot be found
/// inside a longer one.
const VERIFICATION_WORDS: [&str; 11] = [
    "test",
    "tests",
    "build",
    "run",
    "verify",
    "check",
    "lint",
    "chạy",
    "kiểm tra",
    "thử",
    "biên dịch",
];

/// Whether `prompt` asks for the work to be checked: a word that names running
/// something, anywhere in it.
pub(crate) fn asks_for_verification(prompt: &str) -> bool {
    let lowered = prompt.to_lowercase();
    VERIFICATION_WORDS
        .iter()
        .any(|word| contains_word(&lowered, word))
}

/// Whether `text` holds `word` as a word of its own: `run` is one in "run the
/// tests" and not one in "truncated", and `kiểm tra` is one in a Vietnamese
/// sentence because the space inside it is part of the word.
fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(index, _)| {
        let before = text[..index].chars().next_back();
        let after = text[index + word.len()..].chars().next();
        let joins = |character: char| character.is_alphanumeric() || character == '_';
        !before.is_some_and(joins) && !after.is_some_and(joins)
    })
}

// ---------------------------------------------------------------------
// Turn running, event recording, print-mode contract
// ---------------------------------------------------------------------

/// How many times one headless run is nudged on. Two: enough to pick up a turn
/// that stopped to ask and the one after it that stopped without checking, not
/// enough to keep a model in a loop it cannot leave.
pub(crate) const MAX_CONTINUE_NUDGES: usize = 2;

/// What a nudged turn is started with: one user message, in the run's own
/// language, saying what a turn that stopped short forgot.
pub(crate) const CONTINUE_NUDGE: &str =
    "Continue: this run is headless, so nothing you write will be answered. \
    Take the open decision yourself, keep going, and finish the task. If you changed files, run \
    the command that proves they work and report what it actually printed. Stop only when the \
    task is done or every reasonable approach has been tried, and say what you tried.";

/// What one turn left behind, as far as the continue nudge cares: its final
/// text, the tool calls it made in call order with what each answered, and
/// whether the request that started the run asked for a check.
#[derive(Debug, Default, Clone)]
pub(crate) struct TurnSignals {
    pub(crate) text: String,
    pub(crate) calls: Vec<CallRecord>,
    /// The request the *run* was started with, not the nudge that may have
    /// replaced it: a nudge says "run the command that proves it works", and
    /// reading that back would make every turn look like it asked for a check.
    pub(crate) asked_for_verification: bool,
}

/// One tool call of the turn, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CallRecord {
    name: String,
    /// `None` while the call is unanswered, which is how a turn that ended
    /// between a call and its result reads.
    outcome: Option<CallOutcome>,
}

/// How a call ended, as far as a nudge is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallOutcome {
    /// Answered, and nothing in the answer says it failed.
    Passed,
    /// A command whose own status was not success, or one that ran out of time.
    Failed,
}

impl TurnSignals {
    /// Note one protocol event of the turn being driven.
    pub(crate) fn observe(&mut self, event: &Event) {
        match event {
            Event::AssistantMessage { text } => self.text = text.clone(),
            Event::ToolCall { name, .. } => self.calls.push(CallRecord {
                name: name.clone(),
                outcome: None,
            }),
            Event::ToolResult {
                name, ok, output, ..
            } => {
                // Results are reported in call order, so the first call of that
                // name still waiting is the one this answers.
                let waiting = self
                    .calls
                    .iter_mut()
                    .find(|call| call.outcome.is_none() && call.name == *name);
                if let Some(call) = waiting {
                    call.outcome = Some(outcome_of_result(name, *ok, output));
                }
            }
            _ => {}
        }
    }

    /// Whether the final text leaves a decision with the user: a question, or
    /// the claim that it cannot go on. Headless, nobody answers either one.
    pub(crate) fn asks_or_gives_up(&self) -> bool {
        let text = self.text.trim();
        if text.is_empty() {
            return false;
        }
        if text.ends_with('?') {
            return true;
        }
        let lowered = text.to_lowercase();
        ASK_OR_GIVE_UP_MARKERS
            .iter()
            .any(|marker| lowered.contains(marker))
    }

    /// Whether the last command of the turn failed and nothing ran after it.
    ///
    /// A command that failed is the clearest sign of a turn that stopped on a
    /// problem rather than finishing: the failure is right there in the output
    /// the model read, and a turn that ends there has left the fix undone.
    pub(crate) fn last_command_failed(&self) -> bool {
        let Some(index) = self
            .calls
            .iter()
            .rposition(|call| is_verification_call(&call.name))
        else {
            return false;
        };
        matches!(self.calls[index].outcome, Some(CallOutcome::Failed))
    }

    /// Whether the last write of the turn failed and nothing succeeded after it.
    pub(crate) fn last_write_failed(&self) -> bool {
        let Some(index) = self
            .calls
            .iter()
            .rposition(|call| is_write_tool(&call.name))
        else {
            return false;
        };
        // Only the last write counts: a failure the turn then fixed is a turn
        // that worked, and it is not worth another model call to say so.
        matches!(self.calls[index].outcome, Some(CallOutcome::Failed))
    }

    /// Whether the turn changed something on disk and then ran nothing that
    /// could show the change works: no command after the last write.
    pub(crate) fn wrote_without_verifying(&self) -> bool {
        let Some(last_write) = self
            .calls
            .iter()
            .rposition(|call| is_write_tool(&call.name))
        else {
            return false;
        };
        match self
            .calls
            .iter()
            .rposition(|call| is_verification_call(&call.name))
        {
            Some(last_check) => last_check < last_write,
            None => true,
        }
    }

    /// Why this turn is worth one more, or `None` when it finished.
    ///
    /// Four reasons, and they are all signs of a turn that stopped with
    /// something open. A `write`/`edit` followed by "done" is not one of them:
    /// that turn did what it was asked and using a model call to re-read its own
    /// answer costs the user tokens for nothing — which is why the third
    /// condition also requires that the request asked for a check in the first
    /// place.
    pub(crate) fn needs_another_turn(&self) -> Option<&'static str> {
        if self.asks_or_gives_up() {
            return Some("the turn asked the user something, and nobody is there to answer");
        }
        if self.last_command_failed() {
            return Some("the turn's last command exited non-zero, and nothing ran after it");
        }
        if self.last_write_failed() {
            return Some("the turn's last write failed, and nothing was written after it");
        }
        if self.asked_for_verification && self.wrote_without_verifying() {
            return Some(
                "the request asked for a check, and no command has run since the last write",
            );
        }
        None
    }
}

/// How one tool result reads: a command's own status is the truth for `shell`,
/// and everything else has to be taken at its `ok`.
fn outcome_of_result(name: &str, ok: bool, output: &str) -> CallOutcome {
    if is_verification_call(name) {
        if shell_timed_out(output) {
            return CallOutcome::Failed;
        }
        if let Some(code) = shell_exit_code(output) {
            return if code == 0 {
                CallOutcome::Passed
            } else {
                CallOutcome::Failed
            };
        }
    }
    if ok {
        CallOutcome::Passed
    } else {
        CallOutcome::Failed
    }
}

/// The status a `shell` result ends with, when it carries one.
fn shell_exit_code(output: &str) -> Option<i32> {
    let tail = output.trim_end();
    let start = tail.rfind("[exit ")?;
    let rest = tail[start + "[exit ".len()..].strip_suffix(']')?;
    rest.trim().parse().ok()
}

/// Whether a `shell` result is the notice a run that outlived its timeout leaves
/// behind. Such a command is still running, which is not a check that passed.
fn shell_timed_out(output: &str) -> bool {
    output.trim_start().starts_with("[timeout after ")
}

/// Whether a call changes something on disk. The gate's classification is used
/// rather than a list here, so an alias or a tool added later is judged the
/// same way the gate judges it.
fn is_write_tool(name: &str) -> bool {
    matches!(
        classify_tool(name),
        ToolKind::Write | ToolKind::Delete | ToolKind::Move
    )
}

/// Whether a call can show that a change works. `shell` is the only tool that
/// runs a command, so it is the only verification a headless run has.
fn is_verification_call(name: &str) -> bool {
    matches!(classify_tool(name), ToolKind::Bash)
}

/// Whether a finished headless turn gets one more turn, and the cap on that.
#[derive(Debug, Default)]
pub(crate) struct ContinueNudge {
    used: usize,
    reason: Option<&'static str>,
}

impl ContinueNudge {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The message for the next turn, or `None` when this run is done.
    ///
    /// Only a completed turn is worth continuing; the caller checks that before
    /// asking, so a failure or a cancel never spends a nudge.
    pub(crate) fn next_message(&mut self, signals: &TurnSignals) -> Option<&'static str> {
        self.reason = None;
        if self.used >= MAX_CONTINUE_NUDGES {
            return None;
        }
        let reason = signals.needs_another_turn()?;
        self.used += 1;
        self.reason = Some(reason);
        Some(CONTINUE_NUDGE)
    }

    /// Why the run is continuing, for the notice on stderr.
    pub(crate) fn reason(&self) -> &'static str {
        self.reason.unwrap_or("")
    }

    /// How many nudges this run has spent.
    pub(crate) fn used(&self) -> usize {
        self.used
    }
}

/// Per-turn tallies gathered from protocol events, for the print-mode
/// result object and the empty-response rule.
#[derive(Default)]
pub(crate) struct TurnStats {
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    /// Whether the provider reported any usage this turn.
    ///
    /// The two counts above start at zero, and a turn that reported nothing
    /// leaves them at zero — which looks the same as a provider that really
    /// said zero. The store keeps `NULL` for "never told" and `0` for a real
    /// zero report, so the difference has to survive this far: only a turn with
    /// this set is added to the session's totals.
    pub(crate) usage_reported: bool,
    /// Assistant text already rendered live from message chunks, so
    /// the surface must not print the final text again.
    pub(crate) streamed_text: bool,
    /// Tool results observed this turn, for the empty-response rule.
    pub(crate) tool_results: usize,
}

/// Drive one turn for any surface.
///
/// Rendering happens on this task through `on_event`; an approval ask is
/// answered on a blocking thread so Ctrl+C still reaches the turn while
/// the prompt is on screen. Events are read from the backend's stream,
/// which is subscribed before `prompt` so nothing is missed.
pub(crate) async fn drive_turn(
    backend: Arc<InProcessBackend>,
    session: &str,
    content: String,
    auto_approve: bool,
    ask: Approver,
    mut on_event: impl FnMut(&Envelope),
) -> Result<TurnOutcome, BackendError> {
    let mut updates = backend.subscribe();
    let request = PromptRequest {
        session: session.to_string(),
        content,
    };
    let handle = backend.prompt(request).await?;
    let mut settled = Box::pin(handle.outcome());
    let mut prompts: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut ctrl_c = Box::pin(tokio::signal::ctrl_c());
    let mut cancelled = false;
    loop {
        tokio::select! {
            biased;
            _ = &mut ctrl_c, if !cancelled => {
                backend.cancel(session);
                cancelled = true;
            }
            outcome = &mut settled => {
                // Everything already queued belongs to this turn.
                while let Ok(envelope) = updates.try_recv() {
                    on_event(&envelope);
                }
                for prompt in prompts.drain(..) {
                    let _ = prompt.await;
                }
                return Ok(outcome);
            }
            received = updates.recv() => match received {
                Ok(envelope) => {
                    if let Event::InteractionRequested { id, tool, arguments, .. } = &envelope.event
                    {
                        let backend = backend.clone();
                        let ask = ask.clone();
                        let answer_id = id.clone();
                        let tool = tool.clone();
                        let detail = arguments.to_string();
                        prompts.push(tokio::spawn(async move {
                            let outcome = if auto_approve {
                                ApprovalOutcome::Once
                            } else {
                                tokio::task::spawn_blocking(move || ask(&tool, &detail))
                                    .await
                                    .unwrap_or(ApprovalOutcome::Deny)
                            };
                            backend.resolve_interaction(&answer_id, outcome);
                        }));
                    }
                    on_event(&envelope);
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    eprintln!("warning: dropped {missed} update(s) while rendering");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    return Ok(TurnOutcome::Uncertain);
                }
            },
        }
    }
}

/// Print-mode output contract:
/// - text: final assistant text only on stdout;
/// - json: one protocol result object;
/// - stream-json: one envelope line per event (already printed by
///   the recorder as they happened), result object last.
///
/// Notices and errors go to stderr. Empty final text with no tool
/// calls is a failure (exit 1); an incomplete stop (token/turn cap,
/// refusal) exits 1 via the result object's exit code; cancelled
/// exits 130.
pub(crate) fn print_result(
    format: OutputFormat,
    session: &str,
    outcome: Result<TurnOutcome, BackendError>,
    text: String,
    stats: &TurnStats,
) -> u8 {
    let (text, stop, error): (String, StopReason, Option<String>) = match outcome {
        Ok(outcome) => {
            let error = match &outcome {
                TurnOutcome::Failed(info) => Some(info.message.clone()),
                TurnOutcome::Cancelled => Some("cancelled".to_string()),
                _ if text.trim().is_empty() && stats.tool_results == 0 => {
                    Some("empty response from model".to_string())
                }
                _ => None,
            };
            match &outcome {
                TurnOutcome::Cancelled => eprintln!("cancelled"),
                TurnOutcome::Failed(info) => eprintln!("error: {}", info.message),
                _ => {}
            }
            (text, outcome.stop_reason(), error)
        }
        Err(e) => {
            let message = e.to_string();
            eprintln!("error: {message}");
            (String::new(), StopReason::Error, Some(message))
        }
    };

    let result = PrintResult::new(
        session,
        stop,
        text.clone(),
        ResultUsage::new(stats.input_tokens, stats.output_tokens),
        error.clone(),
    );
    let exit_code = result.exit_code as u8;

    match format {
        OutputFormat::Text => {
            if !text.is_empty() {
                print!("{text}");
                if !text.ends_with('\n') {
                    println!();
                }
                let _ = std::io::stdout().flush();
            }
            match &error {
                Some(message) if exit_code == 1 && stop != StopReason::Error => {
                    eprintln!("error: {message}");
                }
                _ => {}
            }
        }
        OutputFormat::Json | OutputFormat::StreamJson => {
            println!("{}", result.to_json());
        }
    }
    exit_code
}
