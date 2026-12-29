use super::*;

use aivora_protocol::PlanDecision;

pub(crate) fn forward_ui_event(tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>, event: &Event) {
    use aivora_tui::UiEvent;
    let ev = match event {
        // Untrimmed: a delta is a fragment, so trimming each one would
        // weld the words together.
        Event::ThoughtChunk { text, .. } if !text.trim().is_empty() => {
            Some(UiEvent::Thought(text.clone()))
        }
        Event::MessageChunk { text, .. } if !text.is_empty() => {
            Some(UiEvent::Assistant(text.clone()))
        }
        Event::ToolCall {
            name, arguments, ..
        } => Some(UiEvent::Tool {
            name: name.clone(),
            detail: arguments.to_string(),
            ok: None,
        }),
        // The whole output: the TUI decides how much fits on screen.
        Event::ToolResult {
            name, ok, output, ..
        } => Some(UiEvent::Tool {
            name: name.clone(),
            detail: output.clone(),
            ok: Some(*ok),
        }),
        Event::Usage { usage } => Some(UiEvent::Usage {
            input: usage.input_tokens,
            output: usage.output_tokens,
        }),
        // Where the prompt enters the conversation, which is also where a
        // steered message lands: the surface draws one block, not two.
        Event::UserMessage { text } => Some(UiEvent::User(text.clone())),
        Event::Notice { text, .. } => Some(UiEvent::Line(text.clone())),
        // A plan the reader may answer: the panel is the surface's, so both
        // halves travel — the words the model used and the steps it recorded —
        // because the panel draws the plan whole rather than pairing an event
        // with a tool call that has already gone by.
        Event::PlanReady { plan, todos } => Some(UiEvent::Plan {
            plan: plan.clone(),
            todos: todos
                .iter()
                .map(|entry| aivora_tui::TodoItem {
                    content: entry.content.clone(),
                    status: match entry.status {
                        aivora_protocol::PlanStatus::Completed => aivora_tui::TodoStatus::Completed,
                        aivora_protocol::PlanStatus::InProgress => {
                            aivora_tui::TodoStatus::InProgress
                        }
                        // A state this build does not know claims nothing: a
                        // step guessed into `completed` would tick a box the run
                        // never closed, which is the same reading the checklist
                        // makes of a word no schema offers.
                        _ => aivora_tui::TodoStatus::Pending,
                    },
                })
                .collect(),
        }),
        // The posture the agent is running under: the label over the composer
        // draws the word it is told rather than one of its own, so a keystroke
        // that asked for a posture cannot name one the gate never took.
        Event::ModeChanged { mode } => Some(UiEvent::Mode(mode.clone())),
        // A turn that ran out of rounds stopped short of finishing: say
        // so, or the last thing it wrote reads like a complete answer.
        // Both spellings mean that one reason (see `StopReason::parse`).
        Event::TurnEnded { stop, .. } if stop == "max_rounds" || stop == "max_turn_requests" => {
            Some(UiEvent::Line(MAX_ROUNDS_NOTE.to_string()))
        }
        _ => None,
    };
    if let Some(ev) = ev {
        let _ = tx.send(ev);
    }
}

/// Hand the model the numbers a finished turn is closed with, for the turn after.
///
/// The one place a turn's spend becomes a note, and it is built from the same
/// [`aivora_tui::spend::Spend`] the page draws its line from — the two readings
/// come out of one value, so the note cannot name a figure the reader was never
/// shown. What arrives at the agent is a sentence, not a tally: the turn loop has
/// only to put it in the conversation, and it is put there as one more user
/// message that no surface is told about (see `InProcessBackend::set_turn_note`).
///
/// Nothing is handed over when the reader turned the line off, and nothing when
/// the provider reported no usage: the note is the same news as the line, so a
/// turn that draws no line has nothing to say either. A turn that reported
/// nothing also takes an older note away, so a session that went quiet is not
/// described by the numbers of the turn before the last.
fn note_turn_end(
    backend: &InProcessBackend,
    stats: &Arc<Mutex<TurnStats>>,
    session_spend: &Arc<Mutex<(u64, u64)>>,
    elapsed: std::time::Duration,
    wanted: bool,
) {
    let (reported, turn_in, turn_out, tools) = {
        let stats = stats.lock().unwrap();
        (
            stats.usage_reported,
            stats.input_tokens,
            stats.output_tokens,
            stats.tool_calls,
        )
    };
    let (session_in, session_out) = *session_spend.lock().unwrap();
    let spend = aivora_tui::spend::Spend {
        reported: wanted && reported,
        turn_in,
        turn_out,
        session_in,
        session_out,
        tools,
        elapsed,
    };
    backend.set_turn_note(spend.note());
}

pub(crate) fn git_out(cwd: &Path, args: &[&str]) -> String {
    std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Whether `cwd` is inside a git work tree at all.
///
/// Asked separately from the branch because the two answers mean different
/// things to the store: a repository with no branch checked out (a detached
/// HEAD) has nothing to show, while a directory that is no repository never had
/// a branch, so neither is allowed to clear what a session really recorded.
pub(crate) fn in_git_work_tree(cwd: &str) -> bool {
    if cwd.trim().is_empty() {
        return false;
    }
    let path = Path::new(cwd);
    if !path.is_dir() {
        return false;
    }
    git_out(path, &["rev-parse", "--is-inside-work-tree"]) == "true"
}

/// The branch `cwd` has checked out, or `None` when git names none.
///
/// `--show-current` rather than `rev-parse --abbrev-ref HEAD`, because it
/// answers an empty string for a detached HEAD instead of the word `HEAD`, which
/// is not a branch and must not be printed as one.
pub(crate) fn working_branch(cwd: &str) -> Option<String> {
    let branch = git_out(Path::new(cwd), &["branch", "--show-current"]);
    (!branch.is_empty()).then_some(branch)
}

pub(crate) fn header_info(
    agent: &Agent,
    cwd: &Path,
    mode: PermissionMode,
    profile: &str,
) -> aivora_tui::HeaderInfo {
    let branch = git_out(cwd, &["branch", "--show-current"]);
    // A linked worktree has its own git dir under the common dir;
    // the main checkout does not. Only then is it worth showing.
    let git_dir = git_out(cwd, &["rev-parse", "--absolute-git-dir"]);
    let common_dir = git_out(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let worktree = if !git_dir.is_empty() && git_dir != common_dir {
        git_out(cwd, &["rev-parse", "--show-toplevel"])
    } else {
        String::new()
    };
    let pr = std::process::Command::new("gh")
        .args([
            "pr",
            "view",
            "--json",
            "number,title",
            "-q",
            "\"PR #\\(.number) \\(.title)\"",
        ])
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    // Issue number from the branch name: fix/issue-42, feat/#42, ...
    let issue = branch
        .split(|c: char| !c.is_ascii_digit())
        .find(|part| !part.is_empty())
        .filter(|_| branch.contains("issue") || branch.contains('#'))
        .map(|n| format!("issue #{n}"));
    aivora_tui::HeaderInfo {
        version: VERSION.to_string(),
        model: agent.provider.model.clone(),
        // Which profile this run selected: the table a thinking change has to
        // reach. Empty for a run that named a model on the command line.
        profile: profile.to_string(),
        // Filled in by the caller that knows the profile's effort: the provider
        // keeps it to itself, and the header is what the title draws.
        thinking: String::new(),
        mode: mode.as_str().to_string(),
        cwd: cwd.display().to_string(),
        worktree,
        branch,
        issue_pr: pr.or(issue).unwrap_or_default(),
        // The page marks the row it is driving with this id, and an open of
        // that row is a no-op rather than a switch to where we already are.
        session: agent.session_id.clone().unwrap_or_default(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_tui(
    backend: Arc<InProcessBackend>,
    // Mutably borrowed: the model panel changes the model, the thinking level
    // and the window of the session that is running, and every one of them
    // lives in this setup — a session the page switches to afterwards is built
    // from what the panel left here.
    setup: &mut SessionSetup,
    stats: &Arc<Mutex<TurnStats>>,
    skills: &[Skill],
    // The arguments the run started with, for the system prompt the skills panel
    // rebuilds: the prompt is the same function's answer, so it is the same
    // prompt with one part of it missing.
    args: &Args,
    session: String,
    header: aivora_tui::HeaderInfo,
    options: aivora_tui::Options,
) -> Result<u8> {
    let mut backend = backend;
    let mut session = session;
    // The language this surface speaks, read once from the config the run already
    // loaded: `/lang` moves it, and every line printed below asks this variable
    // rather than the file.
    let mut lang = lang::lang_of(&setup.cfg);
    let (input_tx, input_rx) = std::sync::mpsc::channel::<String>();
    let (event_tx, event_rx) = std::sync::mpsc::channel::<aivora_tui::UiEvent>();
    let (cancel_tx, cancel_rx) = std::sync::mpsc::channel::<()>();
    // The reader's answer to a plan the agent offered. It leaves the surface the
    // way a typed line does — one channel the loop selects on — because running a
    // plan opens a turn and dropping one starts nothing.
    let (answers_tx, answers_rx) = std::sync::mpsc::channel::<aivora_tui::Decision>();
    // The release check runs beside the app, never in front of it: the frame
    // opens on the first draw either way, and the one line this may produce
    // arrives when it lands. That line is the banner's rather than the page's —
    // the surface draws it in a box beside the banner — so a start with nothing to
    // say costs the conversation no row at all, and one with something to say
    // does not push the first answer down the screen. Every failure is silence: a
    // start that printed a network error would be worse than one that said nothing.
    //
    // Which line that is, and whether the release it finds is installed or only
    // named, is the config's answer rather than this function's: an installation
    // that keeps itself current downloads and swaps the new build in the same
    // spawned task, and one that does not is told about a release once. The
    // decision is in `release`, where it can be tested without a network; the
    // spawn is here because this is where the run has an event channel to say it on.
    if let Some(current) = update::Version::parse(VERSION) {
        let note_tx = event_tx.clone();
        let cache = update_cache_path();
        let auto_update = setup.cfg.auto_update();
        tokio::spawn(async move {
            if let Some(note) = background_update(&cache, current, auto_update, lang).await {
                let _ = note_tx.send(aivora_tui::UiEvent::Notice(note));
            }
        });
    }
    // The todo list the agent last wrote, for the status row. It outlives the
    // turn that set it: a session's plan is the session's, not the turn's.
    let todos: Arc<Mutex<Option<(usize, usize)>>> = Arc::new(Mutex::new(None));
    // The tokens this session has spent in and out, summed from the same usage
    // events the page sums: the note a finished turn is handed over by names the
    // session total the line showed, and two sums of one stream are the only way
    // the two can be the same number.
    let session_spend: Arc<Mutex<(u64, u64)>> = Arc::new(Mutex::new((0, 0)));
    // The page reads no store, so its questions — the list, a preview, an open
    // — come out on their own channel and are answered here.
    let (request_tx, request_rx) = std::sync::mpsc::channel::<aivora_tui::UiRequest>();
    let commands = palette_items(skills, &setup.cwd, lang);
    let ui = std::thread::spawn(move || {
        aivora_tui::run(
            header, options, request_tx, input_tx, event_rx, cancel_tx, answers_tx, commands,
        )
    });
    // Ctrl+C in the app asks the backend to stop the running turn; the app only
    // exits on Ctrl+C when no turn is running. A switch moves the turn's session
    // and its backend, so the canceller reads where to aim instead of holding
    // where it was.
    let target = Arc::new(Mutex::new(CancelTarget {
        backend: backend.clone(),
        session: session.clone(),
    }));
    let cancel_target = target.clone();
    let canceller = tokio::task::spawn_blocking(move || {
        while cancel_rx.recv().is_ok() {
            let target = cancel_target.lock().unwrap();
            target.backend.cancel(&target.session);
        }
    });

    // An ask reaches the TUI popup and the answer comes back on the reply
    // channel. This runs on a blocking thread, so the turn keeps running
    // — and stays cancellable — while the popup is up.
    let approve_tx = event_tx.clone();
    let ask: Approver = Arc::new(move |tool: &str, arguments: &str| -> ApprovalOutcome {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let sent = approve_tx.send(aivora_tui::UiEvent::Approval {
            tool: tool.to_string(),
            arguments: arguments.to_string(),
            reply: reply_tx,
        });
        if sent.is_err() {
            return ApprovalOutcome::Deny;
        }
        match reply_rx.recv() {
            Ok(aivora_tui::ApprovalChoice::Once) => ApprovalOutcome::Once,
            Ok(aivora_tui::ApprovalChoice::Always) => ApprovalOutcome::Always,
            _ => ApprovalOutcome::Deny,
        }
    });

    // The TUI hands text over on a blocking channel; turns are async. Pump the
    // channel into the runtime so a message typed mid-turn can be steered into
    // the turn instead of waiting for it to finish.
    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let pump = tokio::task::spawn_blocking(move || {
        while let Ok(line) = input_rx.recv() {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });
    // The page's questions come over a blocking channel of their own, for the
    // same reason: answering one must not wait for a turn, and a running turn
    // must not wait for the answer.
    let (page_tx, mut page_rx) = tokio::sync::mpsc::unbounded_channel::<aivora_tui::UiRequest>();
    let page_pump = tokio::task::spawn_blocking(move || {
        while let Ok(request) = request_rx.recv() {
            if page_tx.send(request).is_err() {
                break;
            }
        }
    });
    // And the answer to a plan, on the same terms: the surface sends it from a
    // keypress, and the loop that owns the turn is waiting on the other end.
    let (answer_tx, mut answer_rx) = tokio::sync::mpsc::unbounded_channel::<aivora_tui::Decision>();
    let answer_pump = tokio::task::spawn_blocking(move || {
        while let Ok(decision) = answers_rx.recv() {
            if answer_tx.send(decision).is_err() {
                break;
            }
        }
    });
    let mut running: Option<
        tokio::task::JoinHandle<(Result<TurnOutcome, aivora_backend::BackendError>, String)>,
    > = None;
    // The posture an ask named while a turn owned the gate. `set_permission_mode`
    // refuses then — the agent is out of the lock, and its gate decides calls the
    // reader already saw the posture for — and dropping the ask would make
    // `Shift+Tab` (or a press on the label) do nothing for as long as the turn
    // runs. One word is the whole state: the last ask wins, exactly as the ring
    // and `/plan` mean it, and it is applied and answered when the turn ends.
    let mut pending_mode: Option<String> = None;
    // When the turn in flight started, for the note its end is handed over by.
    // The page keeps its own clock for the line it draws; this is the same wall
    // clock measured on the side that composes the sentence.
    let mut turn_started = std::time::Instant::now();

    loop {
        // Wait for the next line, or for the running turn to finish, whichever
        // comes first: that is what lets a message reach a turn in progress. A
        // question from the Sessions page is a third thing to wait on, and it is
        // never a reason to touch the turn.
        let mut still_running = None;
        let wake = match running.take() {
            Some(mut handle) => {
                tokio::select! {
                    line = line_rx.recv() => {
                        still_running = Some(handle);
                        Wake::Line(line)
                    }
                    request = page_rx.recv() => {
                        still_running = Some(handle);
                        Wake::Page(request)
                    }
                    answer = answer_rx.recv() => {
                        still_running = Some(handle);
                        Wake::Answer(answer)
                    }
                    finished = &mut handle => {
                        report_turn(&event_tx, stats, finished);
                        // Before the surface is told the turn is over: what the
                        // turn alone knows goes into the store first, so a list
                        // the page asks for in answer to `TurnDone` already
                        // carries this turn's tokens and branch.
                        record_turn_end(&tell_page(&event_tx), &backend.store(), &session, stats);
                        // The gate is this loop's again, so the posture a turn
                        // refused is applied now — and answered now, which is
                        // when the label over the composer may show it. Before
                        // `TurnDone`, so the new posture and the end of the turn
                        // reach the surface in the same frame.
                        if let Some(word) = pending_mode.take() {
                            answer_mode(&event_tx, setup, &backend, skills, args, &word, lang);
                        }
                        // And the prompt a skill switch could not deliver goes in
                        // now, before the queue's next line opens a turn: a turn
                        // that starts without it is a turn the reader's switch did
                        // not reach, which is the whole bug this waits out.
                        flush_pending_prompt(setup, &backend);
                        // And the same for the MCP panel: the switches a save asked
                        // for while this turn ran are written now, and the tool
                        // surface it could not take goes in with them — before the
                        // queue's next line opens a turn, so no request is sent with
                        // a surface the reader has already changed.
                        flush_pending_mcp(&event_tx, setup, &backend).await;
                        // The numbers this turn closes with, handed to the model
                        // for the next one: the same value the page draws its line
                        // from, so the two cannot name different figures. Before
                        // `TurnDone`, so a queued line that opens the next turn the
                        // moment this one ends already finds the note in place.
                        note_turn_end(
                            &backend,
                            stats,
                            &session_spend,
                            turn_started.elapsed(),
                            setup.cfg.turn_line(),
                        );
                        let _ = event_tx.send(aivora_tui::UiEvent::TurnDone);
                        continue;
                    }
                }
            }
            None => {
                tokio::select! {
                    line = line_rx.recv() => Wake::Line(line),
                    request = page_rx.recv() => Wake::Page(request),
                    answer = answer_rx.recv() => Wake::Answer(answer),
                }
            }
        };
        running = still_running;
        let line = match wake {
            Wake::Line(line) => line,
            // A closed answer channel means the surface is gone, which is the same
            // news as a closed input channel.
            Wake::Answer(None) => break,
            // What the reader decided about the plan the agent offered. `Run` and
            // `Revise` open a turn, so they are handed the same door a typed line
            // uses: one clock, one set of tallies, one route back to the surface.
            // `Cancel` starts nothing at all, which is the whole reason the three
            // cannot share a path.
            Wake::Answer(Some(decision)) => {
                if running.is_some() {
                    // A turn owns the agent, so nothing here can be answered under
                    // it: the offer belongs to a turn that has already ended, and
                    // the surface is told so rather than dropped.
                    let _ = event_tx.send(aivora_tui::UiEvent::Line(
                        lang::plan::busy(lang).to_string(),
                    ));
                    continue;
                }
                let decision = match decision {
                    aivora_tui::Decision::Run => PlanDecision::Run,
                    aivora_tui::Decision::Revise { feedback } => PlanDecision::Revise { feedback },
                    aivora_tui::Decision::Cancel => PlanDecision::Cancel,
                };
                if matches!(decision, PlanDecision::Cancel) {
                    // The answer leaves for the backend and nothing comes back: no
                    // turn, no posture moved, no checklist touched. One line says
                    // so, because a plan that stopped being on screen is the only
                    // news there is.
                    let _ = backend.plan_decision(session.as_str(), decision).await;
                    let _ = event_tx.send(aivora_tui::UiEvent::Line(
                        lang::plan::cancelled(lang).to_string(),
                    ));
                    continue;
                }
                turn_started = std::time::Instant::now();
                running = Some(start_turn(
                    backend.clone(),
                    session.clone(),
                    Start::Plan(decision),
                    setup.yes,
                    ask.clone(),
                    &event_tx,
                    stats,
                    &session_spend,
                    &todos,
                ));
                continue;
            }
            // A closed request channel means the surface is gone, which is the
            // same news as a closed input channel.
            Wake::Page(None) => break,
            Wake::Page(Some(request)) => {
                // `/context` is answered here rather than inside `serve_page`:
                // the breakdown is a reading of the backend and of the skills
                // this process discovered, and a page question is handed
                // neither. The page owns the store; this owns the window.
                if matches!(request, aivora_tui::UiRequest::Context) {
                    let disabled =
                        disabled_names(&setup.cfg, &setup.session_skills.lock().unwrap());
                    tell_context(&event_tx, &backend, skills, &disabled, stats, lang);
                    continue;
                }
                // The model panel's questions are answered here too: they edit
                // the config file and the running session's provider, and the
                // page's store owns neither.
                match request {
                    aivora_tui::UiRequest::Models
                    | aivora_tui::UiRequest::ApplyModel { .. }
                    | aivora_tui::UiRequest::SetContext { .. }
                    | aivora_tui::UiRequest::SetThinking { .. }
                    | aivora_tui::UiRequest::AddModel { .. }
                    | aivora_tui::UiRequest::UpdateModel { .. }
                    | aivora_tui::UiRequest::DeleteModel { .. }
                    | aivora_tui::UiRequest::FetchModels { .. } => {
                        answer_models(&event_tx, setup, &backend, args, request);
                        continue;
                    }
                    // The skills panel's questions are answered here for the same
                    // reason: they edit the config file and the prompt this
                    // process builds, and the page's store owns neither.
                    request @ (aivora_tui::UiRequest::Skills
                    | aivora_tui::UiRequest::SetSkill { .. }) => {
                        answer_skills(&event_tx, setup, &backend, skills, args, request);
                        continue;
                    }
                    // The MCP panel's questions are answered here for the same
                    // reason the skills panel's are: they start and stop processes,
                    // write the config file and move the tool surface this loop
                    // hands the agent. `running` is what says whether a turn is
                    // holding the agent: `Enter` is the one verb that cannot land
                    // under one, and it waits rather than being dropped.
                    request @ (aivora_tui::UiRequest::Mcp
                    | aivora_tui::UiRequest::SetMcp { .. }
                    | aivora_tui::UiRequest::SaveMcp { .. }
                    | aivora_tui::UiRequest::ReloadMcp { .. }) => {
                        let busy = running.is_some();
                        answer_mcp(&event_tx, setup, &backend, busy, request).await;
                        continue;
                    }
                    // The settings panel's questions are answered here too: they
                    // write the config file, rebuild the prompt the commit trailer
                    // rides in, and hand the gate a posture — none of which the page's
                    // store owns. A posture the gate could not take because a turn owns
                    // it is kept for the end of that turn, which is where the word
                    // `Shift+Tab` leaves behind waits as well.
                    request @ (aivora_tui::UiRequest::Settings
                    | aivora_tui::UiRequest::SetSetting { .. }) => {
                        if let Some(word) =
                            answer_settings(&event_tx, setup, &backend, skills, args, request)
                        {
                            pending_mode = Some(word);
                        }
                        continue;
                    }
                    // A posture is the agent's, not the page's: the word goes to
                    // the gate here, and the prompt that carries plan mode's
                    // instruction is rebuilt here. A turn that owns the gate
                    // refuses the word — the ask is kept and applied when that
                    // turn ends, so the reader gets the posture they asked for
                    // one turn later instead of never.
                    aivora_tui::UiRequest::SetMode { mode } => {
                        if !answer_mode(&event_tx, setup, &backend, skills, args, &mode, lang)
                            && PermissionMode::from_word(&mode).is_some()
                        {
                            pending_mode = Some(mode);
                        }
                        continue;
                    }
                    request => {
                        // The store the page reads is this process's one store,
                        // so the lease it shows is the lease a switch has to
                        // respect.
                        if let Some((next_backend, next_session)) = serve_page(
                            request,
                            setup,
                            &backend.store(),
                            &event_tx,
                            &session,
                            running.is_some(),
                            stats,
                        ) {
                            backend = next_backend;
                            session = next_session;
                            // The count on the status row belongs to the list a
                            // session wrote, and this is a different session: the
                            // surface is sent the plan that one ended on, out of
                            // its own store, and nothing from the one just left
                            // may answer for it. It reads as no count at all until
                            // the session writes a list of its own.
                            *todos.lock().unwrap() = None;
                            {
                                let mut current = target.lock().unwrap();
                                current.backend = backend.clone();
                                current.session = session.clone();
                            }
                        }
                    }
                }
                continue;
            }
        };
        let Some(input) = line else { break };
        let input = input.trim().to_string();
        if input.is_empty() {
            continue;
        }

        // A turn is running: a plain message steers into it, and a slash
        // command waits — running it now would either lie about the state or
        // take the agent out from under the turn.
        if running.is_some() {
            if let Some(command) = input.strip_prefix('/') {
                let _ = event_tx.send(aivora_tui::UiEvent::Line(slash_while_busy(command, lang)));
            } else {
                match backend.steer(&session, input.clone()) {
                    Ok(()) => {
                        let _ = event_tx.send(aivora_tui::UiEvent::Line(
                            lang::slash::steered(lang).replace("{input}", &input),
                        ));
                    }
                    Err(e) => {
                        let _ = event_tx.send(aivora_tui::UiEvent::Line(
                            lang::slash::steer_failed(lang).replace("{error}", &format!("{e}")),
                        ));
                    }
                }
            }
            continue;
        }

        let input = input.trim().to_string();
        if input.is_empty() {
            continue;
        }
        if let Some(rest) = input.strip_prefix('/') {
            let (command, arg) = match rest.split_once(char::is_whitespace) {
                Some((c, a)) => (c, a.trim()),
                None => (rest, ""),
            };
            if !TUI_COMMANDS.contains(&command) {
                let line = lang::slash::unknown_command(lang).replace("{command}", command);
                let _ = event_tx.send(aivora_tui::UiEvent::Line(line));
                let _ = event_tx.send(aivora_tui::UiEvent::TurnDone);
                continue;
            }
            let line = match command {
                // The command list comes from one place, so the banner and
                // both help pages cannot drift apart. The footer carries state
                // only, so the keys live here.
                "help" => [
                    aivora_tui::commands::help(lang),
                    aivora_tui::lang::help::KEYS
                        .iter()
                        .map(|line| line.of(lang).to_string())
                        .collect::<Vec<_>>()
                        .join("\n"),
                ]
                .join("\n"),
                // The language the interface speaks: the file is the binary's, and
                // the surface is told so that the next frame is drawn in it.
                "lang" => {
                    let answer = answer_lang(&config_path(), arg, lang);
                    lang = answer.lang;
                    // The copy of the config this loop carries moves with the file,
                    // so a dock's next note is written in the language the dock is
                    // drawn in rather than the one it opened with.
                    setup.cfg.language = Some(config_language(lang));
                    let _ = event_tx.send(aivora_tui::UiEvent::Language(lang));
                    answer.line
                }
                "model" => {
                    if arg.is_empty() {
                        match backend.model() {
                            Some(model) => format!("model: {model}"),
                            None => lang::slash::running_no_model(lang).to_string(),
                        }
                    } else {
                        backend.set_model(arg);
                        // The title over the composer reads the header, which
                        // was filled once at start-up: without this the old
                        // model's name stays on screen for the rest of the
                        // session.
                        let _ = event_tx.send(aivora_tui::UiEvent::Model(arg.to_string()));
                        // A session built later — the page switching to another
                        // one — is built from this setup, and it should run
                        // what the reader just named.
                        setup.model = arg.to_string();
                        format!("model: {arg}")
                    }
                }
                // The panel is a view over the transcript, not a line in it, so
                // it answers by sending the panel rather than printing rows.
                // The composer intercepts `/context` itself; this arm is what
                // answers the name if it ever reaches the match.
                "context" => {
                    let disabled =
                        disabled_names(&setup.cfg, &setup.session_skills.lock().unwrap());
                    tell_context(&event_tx, &backend, skills, &disabled, stats, lang);
                    String::new()
                }
                // The composer opens the panel for a bare `/skills`, so this
                // arm answers the name if it ever reaches the match: the same
                // rows, printed instead of drawn.
                "skills" => {
                    let disabled =
                        disabled_names(&setup.cfg, &setup.session_skills.lock().unwrap());
                    skills_listing(&setup.cwd, skills, &disabled)
                }
                // The composer opens the dock for a bare `/mcp`, so this arm
                // answers the name if it ever reaches the match: the same rows,
                // printed instead of drawn.
                "mcp" => mcp_listing(&setup.cfg, &setup.mcp.statuses().await),
                // And the same for `/settings`, whose four rows print as the four
                // lines the REPL prints.
                "settings" => settings_listing(&setup.cfg, setup.mode, lang),
                "sessions" => {
                    // The page lists the sessions itself now, so no line list
                    // goes into the conversation: the rows are the answer, and
                    // they land in the page when it is the one asking.
                    // The rows carry words: the list a reader is shown was
                    // built in the default language until now, whatever the run spoke.
                    send_rows_in(&event_tx, &backend.store(), lang);
                    String::new()
                }
                "compact" => match backend.compact_now().await {
                    Ok(report) => report,
                    Err(error) => format!("compaction: {error}"),
                },
                // The composer answers `/plan` itself, so this arm is what
                // answers the word if it ever reaches the match: the same
                // toggle the surface's own `/plan` asks for, said in one line
                // because the label over the composer carries only the word.
                "plan" => {
                    let word = if setup.mode == PermissionMode::Plan {
                        "ask"
                    } else {
                        "plan"
                    };
                    if !answer_mode(&event_tx, setup, &backend, skills, args, word, lang) {
                        // Nothing runs here — a command typed during a turn is
                        // answered by `slash_while_busy` — but a gate can still
                        // refuse, and then the word waits like any other ask.
                        pending_mode = Some(word.to_string());
                    }
                    mode_line(setup.mode, lang)
                }
                other => lang::slash::unknown_command(lang).replace("{command}", other),
            };
            for part in line.lines() {
                let _ = event_tx.send(aivora_tui::UiEvent::Line(part.to_string()));
            }
            let _ = event_tx.send(aivora_tui::UiEvent::TurnDone);
            continue;
        }
        // Idle: start the turn in its own task, so input keeps arriving while
        // it runs. `running` is what the top of the loop selects on.
        let queued: Vec<String> = setup
            .pending_hook_context
            .lock()
            .unwrap()
            .drain(..)
            .collect();
        let prompt = if queued.is_empty() {
            input.clone()
        } else {
            format!("[hook context]\n{}\n\n{}", queued.join("\n"), input)
        };
        // The clock starts here, on the turn's own side of the channel.
        turn_started = std::time::Instant::now();
        // The turn outlives this scope, so what it needs from the setup is
        // copied out of it first.
        running = Some(start_turn(
            backend.clone(),
            session.clone(),
            Start::Line(prompt),
            setup.yes,
            ask.clone(),
            &event_tx,
            stats,
            &session_spend,
            &todos,
        ));
    }

    drop(event_tx);
    // The pumps end when the UI drops its senders; letting them finish keeps
    // the blocking channels from outliving the thread that reads them.
    let _ = pump.await;
    let _ = page_pump.await;
    let _ = answer_pump.await;
    let joined = ui.join();
    let _ = canceller.await;
    match joined {
        Ok(Ok(())) => Ok(0),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(anyhow::anyhow!("tui thread panicked")),
    }
}

/// What the event loop woke up for: something to send as a turn, a question from
/// the page, or the reader's answer to the plan the agent offered.
enum Wake {
    Line(Option<String>),
    Page(Option<aivora_tui::UiRequest>),
    Answer(Option<aivora_tui::Decision>),
}

/// What opened the turn a task is about to drive.
///
/// Two ways in, one turn loop: a line the reader sent — typed, or taken from the
/// queue — and the answer to the plan the agent offered. The door is shared
/// because the two are the same thing to the surface: a turn that starts now,
/// with a clock, a set of tallies, and the page told about it as it happens.
enum Start {
    /// The reader's own words, hook context included.
    Line(String),
    /// `Run` or `Revise`: the two decisions that execute something.
    Plan(PlanDecision),
}

/// Start a turn in its own task and hand back the handle the loop selects on.
///
/// Everything a turn touches is cloned out of the caller's scope first, because
/// the task outlives the round it was started in. The tallies are reset here
/// rather than by whoever asked, so a turn per result object and a turn per
/// answer both begin from zero.
#[allow(clippy::too_many_arguments)]
fn start_turn(
    backend: Arc<InProcessBackend>,
    session: String,
    start: Start,
    auto_approve: bool,
    ask: Approver,
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    stats: &Arc<Mutex<TurnStats>>,
    session_spend: &Arc<Mutex<(u64, u64)>>,
    todos: &Arc<Mutex<Option<(usize, usize)>>>,
) -> tokio::task::JoinHandle<(Result<TurnOutcome, aivora_backend::BackendError>, String)> {
    *stats.lock().unwrap() = TurnStats::default();
    let text = Arc::new(Mutex::new(String::new()));
    let text_emit = text.clone();
    let text_done = text.clone();
    let stats_emit = stats.clone();
    let spend_emit = session_spend.clone();
    let todos_emit = todos.clone();
    let ui_tx = event_tx.clone();
    let ask_turn = ask.clone();
    tokio::spawn(async move {
        // What the turn is worth, gathered where the events arrive: the numbers
        // the result object and the line a finished turn closes with are both
        // read from these, so neither can name a figure the page was not shown.
        let tell = move |envelope: &Envelope| {
            match &envelope.event {
                Event::Usage { usage } => {
                    {
                        let mut s = stats_emit.lock().unwrap();
                        s.input_tokens += usage.input_tokens;
                        s.output_tokens += usage.output_tokens;
                        s.usage_reported = true;
                    }
                    let mut total = spend_emit.lock().unwrap();
                    total.0 += usage.input_tokens;
                    total.1 += usage.output_tokens;
                }
                Event::MessageChunk { text, .. } if !text.is_empty() => {
                    stats_emit.lock().unwrap().streamed_text = true;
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
                _ => {}
            }
            forward_ui_event(&ui_tx, &envelope.event);
            // The count goes to the status row, and the list itself to the bar
            // above the composer: the two are one write of the plan, so the call
            // that moves one moves the other.
            if let Some(plan) =
                forward_activity(&ui_tx, &envelope.event, &mut todos_emit.lock().unwrap())
            {
                let _ = ui_tx.send(aivora_tui::UiEvent::Todos(plan));
            }
        };
        let outcome = match start {
            Start::Line(prompt) => {
                drive_turn(backend, &session, prompt, auto_approve, ask_turn, tell).await
            }
            // An answer that runs nothing reports nothing: `Cancel` is answered
            // where it arrives and never reaches here. Cancelled is the honest
            // word for a turn nobody started, and one nothing prints for.
            Start::Plan(decision) => {
                drive_decision(backend, &session, decision, auto_approve, ask_turn, tell)
                    .await
                    .map(|ran| ran.unwrap_or(TurnOutcome::Cancelled))
            }
        };
        let final_text = text_done.lock().unwrap().clone();
        (outcome, final_text)
    })
}
