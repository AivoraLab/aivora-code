use super::*;

// ---------------------------------------------------------------------
// REPL
// ---------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_repl(
    backend: Arc<InProcessBackend>,
    stats: &Arc<Mutex<TurnStats>>,
    skills: &[Skill],
    // The config's own switches and this session's, joined: the REPL prints the
    // same rows the panel draws, so it reads the same list.
    cfg: &AivoraConfig,
    // The servers this process started: the listing prints the state each one is
    // really in, which only the runtime knows.
    mcp: &McpRuntime,
    session_skills: &SkillSwitch,
    session: &str,
    cwd: &Path,
    mode: PermissionMode,
    yes: bool,
    pending_hook_context: &Arc<Mutex<Vec<String>>>,
    // The arguments the run started with, for the prompt `/plan` rebuilds: the
    // plan instruction rides in the system prompt, so leaving that posture takes
    // the same function that put it there.
    args: &Args,
) -> Result<u8> {
    // The posture this session is in, which `/plan` moves: the gate is the
    // agent's, but the prompt is rebuilt from here and the banner above named it.
    let mut mode = mode;
    // And the language it speaks, which `/lang` moves: read once from the config
    // this run already loaded, never from the file again.
    let mut lang = lang::lang_of(cfg);
    println!(
        "aivora-code {} — model: {} — session: {} — mode: {}",
        VERSION,
        backend.model().unwrap_or_default(),
        session,
        mode.as_str()
    );
    println!("{}", lang::slash::repl_greeting(lang));
    let stdin = std::io::stdin();
    loop {
        print!("> ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if stdin.lock().read_line(&mut line)? == 0 {
            break;
        }
        let input = line.trim();
        if input.is_empty() {
            continue;
        }
        if input == "exit" || input == "quit" {
            break;
        }
        if let Some(rest) = input.strip_prefix('/') {
            let (command, arg) = match rest.split_once(char::is_whitespace) {
                Some((c, a)) => (c, a.trim()),
                None => (rest, ""),
            };
            // What exists is one list (`aivora_tui::commands`), shared with the
            // TUI and its banner; this constant is what the match below
            // answers, and a test keeps the two in step.
            if !REPL_COMMANDS.contains(&command) {
                println!(
                    "{}",
                    lang::slash::unknown_command(lang).replace("{command}", command)
                );
                continue;
            }
            match command {
                "help" => {
                    println!("{}", aivora_tui::commands::help(lang));
                    println!("{}", lang::slash::repl_after_help(lang));
                }
                // The language, in the surface that has no screen to redraw: the
                // next line printed is the one the choice is about.
                "lang" => {
                    let answer = answer_lang(&config_path(), arg, lang);
                    lang = answer.lang;
                    println!("{}", answer.line);
                }
                "quit" | "exit" => break,
                "model" => {
                    if arg.is_empty() {
                        match backend.model() {
                            Some(model) => println!("model: {model}"),
                            None => println!("model: (a turn is running)"),
                        }
                    } else {
                        backend.set_model(arg);
                        println!("model: {arg}");
                    }
                }
                "sessions" => {
                    let store = backend.store();
                    let store = store.lock().unwrap();
                    match list_sessions(&store, Some(cwd), 20) {
                        Ok(rows) if rows.is_empty() => {
                            println!("{}", lang::slash::repl_no_sessions(lang))
                        }
                        Ok(rows) => {
                            for row in rows {
                                let marker = if row.id == session { "*" } else { " " };
                                println!(
                                    "{} {}  {}  {}",
                                    marker,
                                    row.id,
                                    row.updated_at,
                                    row.display_title()
                                );
                            }
                        }
                        Err(e) => eprintln!("error: {:#}", e),
                    }
                }
                "context" => match read_context(
                    &backend,
                    skills,
                    &disabled_names(cfg, &session_skills.lock().unwrap()),
                    stats,
                ) {
                    // The plain table is the REPL's version of the panel: same
                    // rows, no borders, so a terminal without the TUI still
                    // reads the same numbers.
                    Some(breakdown) => {
                        for row in aivora_tui::context_panel::plain(&breakdown, 40, lang) {
                            println!("{row}");
                        }
                    }
                    None => println!("{}", context_busy(lang)),
                },
                // The plain listing is the REPL's version of the panel: the same
                // row per skill and the same mark, without the frame.
                "skills" => println!(
                    "{}",
                    skills_listing(
                        cwd,
                        skills,
                        &disabled_names(cfg, &session_skills.lock().unwrap())
                    )
                ),
                // The plain listing is the REPL's version of the dock: one row per
                // server, the same mark and the same three columns, without the frame.
                "mcp" => println!("{}", mcp_listing(cfg, &mcp.statuses().await)),
                // The plain listing is the REPL's version of the dock: the four
                // settings, the name each row is called by and the value it holds.
                "settings" => println!("{}", settings_listing(cfg, mode, lang)),
                // `/plan` toggles: into the posture that investigates read-only
                // and proposes, and the same word brings back the default one. A
                // toggle rather than a step round the ring because it is typed
                // with a purpose: a reader who types it twice meant to leave.
                "plan" => {
                    let next = if mode == PermissionMode::Plan {
                        PermissionMode::Ask
                    } else {
                        PermissionMode::Plan
                    };
                    // The prompt is rebuilt inside this call, which is what makes
                    // the next turn hear about the posture at all.
                    if apply_mode(&backend, cfg, session_skills, cwd, skills, args, next).is_some()
                    {
                        mode = next;
                    }
                    // One line, always: which posture is on now and what it
                    // means, so a refused ask does not read as a silent one.
                    println!("{}", mode_line(mode, lang));
                }
                other => println!(
                    "{}",
                    lang::slash::unknown_command(lang).replace("{command}", other)
                ),
            }
            continue;
        }

        // Hook appendContext queued during earlier turns rides along
        // with the next user message.
        let queued: Vec<String> = pending_hook_context.lock().unwrap().drain(..).collect();
        let prompt = if queued.is_empty() {
            input.to_string()
        } else {
            format!("[hook context]\n{}\n\n{}", queued.join("\n"), input)
        };

        let outcome = {
            *stats.lock().unwrap() = TurnStats::default();
            let text = Arc::new(Mutex::new(String::new()));
            let text_emit = text.clone();
            // A plan the turn offered is held rather than printed here: it belongs
            // under the words it was written with, and those are still streaming.
            let plan = Arc::new(Mutex::new(None));
            let plan_emit = plan.clone();
            let stats_emit = stats.clone();
            let outcome = drive_turn(
                backend.clone(),
                session,
                prompt,
                yes,
                stdin_approver(),
                move |envelope| match &envelope.event {
                    Event::Usage { usage } => {
                        let mut s = stats_emit.lock().unwrap();
                        s.input_tokens += usage.input_tokens;
                        s.output_tokens += usage.output_tokens;
                        s.usage_reported = true;
                    }
                    Event::MessageChunk { text, .. } => {
                        if !text.is_empty() {
                            stats_emit.lock().unwrap().streamed_text = true;
                            print!("{text}");
                            let _ = std::io::stdout().flush();
                        }
                    }
                    Event::ToolCall { .. } => {
                        stats_emit.lock().unwrap().tool_calls += 1;
                    }
                    Event::ToolResult { .. } => {
                        stats_emit.lock().unwrap().tool_results += 1;
                    }
                    Event::AssistantMessage { text } => {
                        *text_emit.lock().unwrap() = text.clone();
                    }
                    Event::PlanReady { plan, todos } => {
                        *plan_emit.lock().unwrap() = Some((plan.clone(), todos.clone()));
                    }
                    _ => {}
                },
            )
            .await;
            let final_text = text.lock().unwrap().clone();
            let plan = plan.lock().unwrap().clone();
            (outcome, final_text, plan)
        };
        // The turn is over, so what only it knows goes into the store now: the
        // REPL is a surface like the TUI, only without a page, and a session
        // driven here must record the same real numbers a TUI turn does.
        record_unwatched_turn_end(&backend.store(), session, stats);
        match outcome {
            (Ok(TurnOutcome::Cancelled), _, _) => {
                eprintln!("cancelled");
                return Ok(130);
            }
            (Ok(outcome), final_text, plan) => {
                if let TurnOutcome::Failed(info) = &outcome {
                    eprintln!("error: {}", info.message);
                }
                if stats.lock().unwrap().streamed_text {
                    // Final text already rendered chunk by chunk.
                    println!("\n");
                } else if final_text.trim().is_empty() {
                    eprintln!("(empty response)");
                } else {
                    println!("\n{final_text}\n");
                }
                // A plan is an offer, not work: it is printed and then left as one.
                // There is no key to press in a surface that reads a line at a time,
                // so the offer is `cancel` in the protocol's words — the posture
                // stays `plan` and nothing it proposed runs until the reader asks
                // for it again.
                if let Some((plan, todos)) = plan {
                    print_plan(&plan, &todos);
                }
            }
            (Err(e), _, _) => {
                if stats.lock().unwrap().streamed_text {
                    println!();
                }
                eprintln!("error: {e}");
            }
        }
    }
    Ok(0)
}

/// A plan the turn offered, under the words it offered it with: the steps as the
/// model recorded them, and then the one line saying nothing of it has run.
///
/// The marks are the ones the tool's own output uses (`[x]`, `[~]`, `[ ]`), so the
/// reader reads the list the model read. The last line exists because a terminal
/// has no approve button: the plan is the turn's whole output here, and a reader
/// who did not know the posture stayed `plan` would wait for work that was never
/// started.
fn print_plan(plan: &str, todos: &[aivora_protocol::PlanEntry]) {
    if !plan.trim().is_empty() {
        println!("\n{plan}");
    }
    for todo in todos {
        let mark = match &todo.status {
            aivora_protocol::PlanStatus::Completed => "[x]",
            aivora_protocol::PlanStatus::InProgress => "[~]",
            _ => "[ ]",
        };
        println!("{mark} {}", todo.content);
    }
    println!("\nnothing was run: the mode is still plan (/plan leaves it)\n");
}

// ---------------------------------------------------------------------
// TUI surface: same agent, same gate, events over channels.
// ---------------------------------------------------------------------

/// What the run is holding, after this event: the todo list the agent last
/// wrote, and the commands still running in the background.
///
/// `update_todos` replaces the whole list, so the last call to it *is* the list
/// — there is nothing to merge, and a count read from anything else would be an
/// invention. Jobs are process-wide, so the number is taken at the moment the
/// row would draw it: a command that has finished stops counting without
/// anybody having to report it.
///
/// The list itself comes back to the caller when this event rewrote it, because
/// the status row is not the only reader: the surface draws the steps, and a
/// count cannot say which one is in hand. Sending it from here keeps one parse of
/// the arguments — the call that moves the count is the call that moves the plan.
pub(crate) fn forward_activity(
    tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    event: &Event,
    todos: &mut Option<(usize, usize)>,
) -> Option<Vec<aivora_tui::TodoItem>> {
    let mut written = None;
    if let Event::ToolCall {
        name, arguments, ..
    } = event
    {
        if let Some(plan) = todo_plan(name, arguments) {
            *todos = Some(counted(&plan));
            written = Some(plan);
        }
    }
    // Only an event that can move a count says anything: a stream of deltas is
    // a hundred messages a second and the row does not change under them.
    if !matches!(
        event,
        Event::ToolCall { .. } | Event::ToolResult { .. } | Event::TurnEnded { .. }
    ) {
        return written;
    }
    let _ = tx.send(aivora_tui::UiEvent::Activity(aivora_tui::Activity {
        todos: *todos,
        jobs: aivora_tools::running_jobs(),
    }));
    written
}

/// `(finished, total)` when this call writes the todo list, `None` for every
/// other call — including a `update_todos` whose arguments never arrived whole.
///
/// Compiled for the tests only: a turn counts the plan it has just parsed, so a
/// second read of the same arguments would be a second chance to disagree with
/// the list beside it.
#[cfg(test)]
pub(crate) fn todo_progress(name: &str, arguments: &serde_json::Value) -> Option<(usize, usize)> {
    todo_plan(name, arguments).map(|plan| counted(&plan))
}

/// The plan this call wrote, step by step, or `None` when it wrote none.
///
/// The count and the steps are read from one parse for the reason the tool's own
/// contract gives: the list is replaced whole, so the parts of it cannot disagree
/// with each other. A step whose status is a word no schema offers reads as
/// `pending` — the arguments reach a surface before the gate has validated them,
/// and a step guessed into `completed` would tick a box the run never closed.
pub(crate) fn todo_plan(
    name: &str,
    arguments: &serde_json::Value,
) -> Option<Vec<aivora_tui::TodoItem>> {
    if name != "update_todos" {
        return None;
    }
    let todos = arguments.get("todos")?.as_array()?;
    Some(
        todos
            .iter()
            .map(|todo| aivora_tui::TodoItem {
                content: todo
                    .get("content")
                    .and_then(|content| content.as_str())
                    .unwrap_or_default()
                    .to_string(),
                status: aivora_tui::TodoStatus::parse(
                    todo.get("status")
                        .and_then(|status| status.as_str())
                        .unwrap_or_default(),
                ),
            })
            .collect(),
    )
}

/// How far a plan has got: the steps marked done, out of all of them.
fn counted(plan: &[aivora_tui::TodoItem]) -> (usize, usize) {
    let done = plan
        .iter()
        .filter(|item| item.status == aivora_tui::TodoStatus::Completed)
        .count();
    (done, plan.len())
}
