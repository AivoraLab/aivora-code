use super::*;

use aivora_backend::TurnHandle;
use aivora_protocol::PlanDecision;

// ---------------------------------------------------------------------
// Turn running and the print-mode contract
// ---------------------------------------------------------------------
//
// Driving a turn is all that is left here: what the turn loop does about a turn
// that stopped short, and what it does with a file read twice, lives in
// `aivora_agent` so that every surface gets the same answer (see
// `aivora_agent::stall` and `aivora_agent::read_cache`). A surface that kept a
// second copy — and a second cap — would spend the same stall twice.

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
    /// Tool calls the turn made, counted from the calls themselves rather than
    /// from their results: a call the gate refused is a call the page drew, and
    /// the line a turn closes with counts exactly what the page counts.
    pub(crate) tool_calls: usize,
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
    on_event: impl FnMut(&Envelope),
) -> Result<TurnOutcome, BackendError> {
    let updates = backend.subscribe();
    let request = PromptRequest {
        session: session.to_string(),
        content,
    };
    let handle = backend.prompt(request).await?;
    Ok(attend(
        backend,
        session,
        updates,
        handle,
        auto_approve,
        ask,
        on_event,
    )
    .await)
}

/// Answer the plan the agent offered, and watch the turn the answer starts.
///
/// `None` is the answer to a decision that runs nothing — `Cancel` leaves the
/// posture and the checklist as they are — so the caller has no turn to await.
/// The opposite case is the one that matters for a plan nobody answers: a surface
/// with no way to ask never calls this at all, so an offer that arrives in print
/// mode or in the line REPL ends the turn where it arrived. Nothing here waits
/// for an answer there is no door to give, which is why a headless run cannot hang
/// on a plan.
pub(crate) async fn drive_decision(
    backend: Arc<InProcessBackend>,
    session: &str,
    decision: PlanDecision,
    auto_approve: bool,
    ask: Approver,
    on_event: impl FnMut(&Envelope),
) -> Result<Option<TurnOutcome>, BackendError> {
    let updates = backend.subscribe();
    let Some(handle) = backend.plan_decision(session, decision).await? else {
        return Ok(None);
    };
    Ok(Some(
        attend(
            backend,
            session,
            updates,
            handle,
            auto_approve,
            ask,
            on_event,
        )
        .await,
    ))
}

/// Watch a turn that has already started: render its events, answer the gate's
/// questions, and wait for the outcome.
///
/// The stream is handed in rather than subscribed here, because it must be
/// subscribed before the turn is asked for: an event that landed in the gap would
/// be an answer on screen the surface never saw.
async fn attend(
    backend: Arc<InProcessBackend>,
    session: &str,
    mut updates: tokio::sync::broadcast::Receiver<Envelope>,
    handle: TurnHandle,
    auto_approve: bool,
    ask: Approver,
    mut on_event: impl FnMut(&Envelope),
) -> TurnOutcome {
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
                return outcome;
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
                    return TurnOutcome::Uncertain;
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
