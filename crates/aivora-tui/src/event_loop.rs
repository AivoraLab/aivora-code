use super::*;
use ratatui::crossterm::event::KeyEvent;

/// Run the TUI on the calling thread. User submissions go out on
/// `input_tx`; agent events arrive on `event_rx`, and the answer to a plan the
/// agent offered leaves on `answers_tx`. Approval requests carry their own reply
/// channel, so the gate in the agent remains the only path a tool call can take.
///
/// The plan's answer has a channel of its own because it is not a question about
/// the store the page reads: it is the answer to the turn that just ended, and the
/// loop on the other side waits for it the way it waits for a typed line.
#[allow(
    clippy::too_many_arguments,
    reason = "the surface is handed its channels once, at start-up"
)]
pub fn run(
    header: HeaderInfo,
    options: Options,
    request_tx: Sender<UiRequest>,
    input_tx: Sender<String>,
    event_rx: Receiver<UiEvent>,
    cancel_tx: Sender<()>,
    answers_tx: Sender<Decision>,
    commands: Vec<palette::Item>,
) -> io::Result<()> {
    let mut terminal = ratatui::init();
    // The app takes the mouse, so a click can open a block and the wheel can
    // scroll three lines at a time. Selecting text stays possible: terminals
    // keep Shift+drag for themselves even while an app reports the mouse.
    // Before capture, which writes the whole console input mode: a console
    // still in VT input mode decodes mouse reports itself, so a click never
    // reaches the app and nothing on screen opens.
    let vt_input = console::disable_vt_input();
    // The tab this app is in says which app it is, and says it only while it is
    // running: the title is pushed before it is set, so a terminal that keeps a
    // title stack hands the shell's own back on the way out instead of leaving
    // our name over a prompt.
    let _ = ratatui::crossterm::execute!(
        io::stdout(),
        ratatui::crossterm::style::Print("\u{1b}[22;0t"),
        ratatui::crossterm::style::Print(format!("\u{1b}]0;{WINDOW_TITLE}\u{7}")),
    );
    let _ = ratatui::crossterm::execute!(io::stdout(), EnableMouseCapture);
    // A paste reaches the app as one event instead of a burst of keypresses, so
    // a block of text lands in the composer whole: without the mode, every
    // newline in it arrives as `Enter` and sends the message before the reader
    // has read it. The mode is held by a value (see `BracketedPaste`) so it goes
    // back on the ways out that never reach the teardown below.
    let _paste = BracketedPaste::enable();
    // On Windows crossterm's capture is a console-mode call only: it writes no
    // terminal sequences at all, so Windows Terminal never hears that the app
    // wants the mouse and keeps it for text selection. Ask in VT terms too:
    // press and release, drag, and SGR coordinates.
    if cfg!(windows) {
        let _ = ratatui::crossterm::execute!(
            io::stdout(),
            ratatui::crossterm::style::Print("[?1006h")
        );
        // What the console input mode actually is, once, for the log.
        trace_mode();
    }
    let result = run_inner(
        &mut terminal,
        header,
        options,
        request_tx,
        input_tx,
        event_rx,
        cancel_tx,
        answers_tx,
        commands,
    );
    let _ = ratatui::crossterm::execute!(io::stdout(), DisableMouseCapture);
    console::restore_vt_input(vt_input);
    if cfg!(windows) {
        let _ = ratatui::crossterm::execute!(
            io::stdout(),
            ratatui::crossterm::style::Print("[?1006l")
        );
    }
    // Pop the title before the screen goes back: the sequence restores the one
    // the emulator held, and a terminal with no title stack ignores it, so the
    // worst case is the name staying rather than something being left broken.
    let _ = ratatui::crossterm::execute!(
        io::stdout(),
        ratatui::crossterm::style::Print("\u{1b}[23;0t")
    );
    ratatui::restore();
    result
}

/// Bracketed paste, held for as long as this value lives.
///
/// While the mode is on, the terminal wraps what the reader pastes between
/// `\u{1b}[200~` and `\u{1b}[201~` and crossterm hands the whole block over as
/// one [`Event::Paste`]. A terminal left in the mode keeps wrapping for the
/// shell that follows, so it has to go back on every way out — which is why it
/// is a value with a `Drop` rather than a line beside the mouse's own teardown:
/// the frame that panics and the channel that closes under the loop both leave
/// without reaching that line.
struct BracketedPaste;

impl BracketedPaste {
    /// Ask the terminal for the mode and return the value that gives it back.
    ///
    /// Nothing fails loudly here: a terminal that does not know the sequence
    /// ignores it and keeps sending a paste as keystrokes, which is what this
    /// app did before.
    fn enable() -> Self {
        let _ = ratatui::crossterm::execute!(
            io::stdout(),
            ratatui::crossterm::event::EnableBracketedPaste
        );
        Self
    }
}

impl Drop for BracketedPaste {
    fn drop(&mut self) {
        let _ = ratatui::crossterm::execute!(
            io::stdout(),
            ratatui::crossterm::event::DisableBracketedPaste
        );
    }
}

/// Record the console input mode when `AIVORA_TUI_MOUSE_LOG` names a file: the
/// mouse lives or dies on two bits (mouse input set, VT input clear).
fn trace_mode() {
    let Some(path) = std::env::var_os("AIVORA_TUI_MOUSE_LOG") else {
        return;
    };
    let mode = match console::input_mode() {
        Some(mode) => format!("0x{mode:04x}"),
        None => "unknown".to_string(),
    };
    let line = format!("capture: console input mode {mode}\n");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| io::Write::write_all(&mut file, line.as_bytes()));
}

/// Record every mouse event when `AIVORA_TUI_MOUSE_LOG` names a file, with the
/// region it landed in and the header rows of the frame it landed on. A click
/// that looks dead is either an event that never arrived or a hit that missed,
/// and this tells the two apart without guessing.
fn trace_mouse(app: &App, mouse: &ratatui::crossterm::event::MouseEvent) {
    let Some(path) = std::env::var_os("AIVORA_TUI_MOUSE_LOG") else {
        return;
    };
    let region = match app.regions.hit(mouse.column, mouse.row) {
        Some(Target::Chat) => "chat",
        Some(Target::Composer) => "composer",
        Some(Target::Approval) => "approval",
        Some(Target::Completion) => "completion",
        None => "none",
    };
    let header = app
        .headers
        .iter()
        .filter(|(first, last, _)| *first <= mouse.row && mouse.row <= *last)
        .min_by_key(|(first, last, _)| last.saturating_sub(*first))
        .map(|(_, _, header)| format!("key={} group={}", header.key, header.group))
        .unwrap_or_else(|| "-".to_string());
    let line = format!(
        "{:?} col={} row={} region={region} header={header}\n",
        mouse.kind, mouse.column, mouse.row
    );
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| io::Write::write_all(&mut file, line.as_bytes()));
}

#[allow(
    clippy::too_many_arguments,
    reason = "the surface is handed its channels once, at start-up"
)]
fn run_inner(
    terminal: &mut ratatui::DefaultTerminal,
    header: HeaderInfo,
    options: Options,
    request_tx: Sender<UiRequest>,
    input_tx: Sender<String>,
    event_rx: Receiver<UiEvent>,
    cancel_tx: Sender<()>,
    answers_tx: Sender<Decision>,
    commands: Vec<palette::Item>,
) -> io::Result<()> {
    let start = Instant::now();
    let mut intro_done = false;
    // Whether this turn already asked to be cancelled: a second Ctrl+C
    // leaves the app instead of asking again.
    let mut cancel_sent = false;
    let mut fx: EffectManager<()> = EffectManager::default();
    let mut last = Instant::now();
    let mut app = App {
        header,
        options,
        entries: Vec::new(),
        input: String::new(),
        busy: false,
        tokens_in: 0,
        tokens_out: 0,
        turn_in: 0,
        turn_out: 0,
        turn_reported: false,
        status: "ready".into(),
        approval: None,
        shark_error_until: None,
        open_block: None,
        top: 0,
        viewport: 0,
        total: 0,
        follow: true,
        folded: std::collections::BTreeSet::new(),
        folded_items: std::collections::BTreeSet::new(),
        durations: std::collections::BTreeMap::new(),
        busy_since: None,
        regions: Regions::default(),
        selection: None,
        headers: Vec::new(),
        chat_area: Rect::default(),
        chat_rows: Vec::new(),
        pressed: None,
        commands,
        palette: None,
        palette_link: None,
        last_usage: None,
        turn_opened: false,
        notice: None,
        sticky: None,
        prompt_rows: Vec::new(),
        sessions_link: None,
        ctx_link: None,
        model_link: None,
        thinking_link: None,
        mode_link: None,
        cancel_link: None,
        jump_link: None,
        queue: queue::Queue::default(),
        queue_hits: Vec::new(),
        cancel_requested: false,
        steer_queued: false,
        leave_requested: false,
        models: None,
        model_rows: Vec::new(),
        model_hits: Vec::new(),
        context_hits: Vec::new(),
        skills: None,
        skill_rows: Vec::new(),
        skills_hits: Vec::new(),
        skills_mark: None,
        skill_pending: std::collections::BTreeMap::new(),
        mcp: None,
        mcp_rows: Vec::new(),
        mcp_hits: Vec::new(),
        mcp_mark: None,
        settings: None,
        settings_rows: Vec::new(),
        settings_hits: Vec::new(),
        context: None,
        activity: Activity::default(),
        plan: todo_bar::Plan::default(),
        todo_link: None,
        plan_offer: None,
        plan_hits: Vec::new(),
        hovered: None,
        pending_line: None,
        page: None,
        page_rows: Vec::new(),
        page_folders: Vec::new(),
        page_folders_area: Rect::default(),
        page_list: Rect::default(),
        page_preview: Rect::default(),
        page_preview_text: Rect::default(),
        requests: Some(request_tx),
        answers: Some(answers_tx),
        preview_asked: None,
    };

    // Whether the next round owes the terminal a frame. A pointer moving inside
    // one region sets nothing here: the frame it would paint is the frame
    // already on screen.
    let mut skip_draw = false;
    loop {
        // A click on a link asks for a command. It leaves the surface the same
        // way a typed line does, so there is one path out.
        if let Some(line) = app.pending_line.take() {
            if input_tx.send(line).is_err() {
                return Ok(());
            }
        }
        // A press on the stop button asks for what `Ctrl+C` asks for, and a press
        // on the queue's own button does what `Enter` on an empty composer does.
        // The press itself is answered deep inside the surface, where neither
        // channel is in reach, so it leaves a flag and the request is made here.
        if app.cancel_requested {
            app.cancel_requested = false;
            if app.busy && !cancel_sent {
                cancel_sent = true;
                app.status = "cancelling…".into();
                let _ = cancel_tx.send(());
            }
        }
        // A press on the row that ends the surface — `/quit` in the `/` popup —
        // asks for the trip the key asks for: the terminal it borrowed is handed
        // back, and no frame is owed on the way out.
        if app.leave_requested {
            return Ok(());
        }
        if app.steer_queued {
            app.steer_queued = false;
            if let Some(next) = app.queue.take_first() {
                if !app.busy {
                    app.begin_turn();
                }
                if input_tx.send(next).is_err() {
                    return Ok(());
                }
            }
        }
        // The model form asks its endpoint on its own once the reader has stopped
        // typing. The deadline is the panel's and it is spent here, on the clock
        // this loop is already reading: a keypress never waits for a request, and
        // the request itself is the binary's task, not a thread of this one.
        app.models_tick(Instant::now());
        let ms = start.elapsed().as_millis();
        let t = start.elapsed().as_secs_f32();
        let delta = last.elapsed();
        last = Instant::now();
        if !intro_done && ms >= SPLASH_MS {
            intro_done = true;
            fx.add_effect(fx::coalesce(650));
        }

        while let Ok(ev) = event_rx.try_recv() {
            match ev {
                UiEvent::User(text) => {
                    // The first prompt of a turn asks the question; anything
                    // after it was steered into the turn that question opened.
                    // The agent sends both as user messages, in the order they
                    // reached the conversation.
                    let entry = if app.turn_opened {
                        Entry::steer(text)
                    } else {
                        app.turn_opened = true;
                        Entry::user(text)
                    };
                    app.push_entry(entry);
                    app.scroll_to_end();
                }
                UiEvent::Line(text) => app.push_entry(Entry::Note(text)),
                // The banner's own line, not the page's: it is drawn in a box
                // beside the banner, so nothing is scrolled or folded here — the
                // next frame reads the field, and the box scrolls off the top with
                // the banner it rides beside.
                UiEvent::Notice(text) => app.notice = Some(text),
                UiEvent::Thought(text) => app.push_streamed(OpenBlock::Thought, &text),
                UiEvent::Assistant(text) => app.push_streamed(OpenBlock::Assistant, &text),
                UiEvent::Tool { name, detail, ok } => match ok {
                    None => {
                        let summary = transcript::compact_args(&name, &detail);
                        app.push_entry(Entry::Tool {
                            name,
                            detail: summary,
                            result: None,
                        });
                    }
                    Some(ok) => {
                        if !ok {
                            app.shark_error_until = Some(Instant::now() + Duration::from_secs(2));
                        }
                        app.finish_tool(&name, detail, ok);
                    }
                },
                UiEvent::Usage { input, output } => {
                    app.tokens_in += input;
                    app.tokens_out += output;
                    // The turn's own share, and the fact that there was one: the
                    // line the turn closes with is drawn from these three, and a
                    // turn whose provider said nothing must draw nothing.
                    app.turn_in += input;
                    app.turn_out += output;
                    app.turn_reported = true;
                    // The window is filled by the last request, not by the
                    // session: summing every turn would report a context
                    // several times the size of the one being sent.
                    app.last_usage = Some((input, output));
                }
                UiEvent::Status(s) => app.status = s,
                UiEvent::Model(model) => app.header.model = model,
                // Which profile is really running, and how much it thinks: what
                // a press on the effort's bracket writes to, so the change lands
                // on the row the session is running rather than the one it left.
                UiEvent::Profile { id, thinking } => app.running_profile(&id, &thinking),
                UiEvent::Sessions(rows) => {
                    if let Some(page) = app.page.as_mut() {
                        page.set_rows(rows, &app.header.session);
                    }
                    // The list arrived: the row under the cursor still needs
                    // its conversation.
                    app.ask_preview();
                }
                UiEvent::SessionPreview(preview) => {
                    if let Some(page) = app.page.as_mut() {
                        page.set_preview(preview);
                    }
                }
                UiEvent::SessionName { id, name } => {
                    if let Some(page) = app.page.as_mut() {
                        page.rename(&id, name);
                    }
                }
                UiEvent::Context(breakdown) => app.context = Some(breakdown),
                UiEvent::Models { models, current } => app.take_models(models, &current),
                UiEvent::ModelsApplied { id, note } => {
                    // The note is the panel's own line: it belongs where the
                    // reader asked for something, not in the conversation. An
                    // answer about a profile the dock no longer shows still
                    // reaches the transcript, which is the only place left.
                    match app.models.as_mut() {
                        Some(panel) => panel.set_note(note),
                        None => {
                            if let Some(note) = note {
                                app.push_entry(Entry::Note(note));
                            } else if !id.is_empty() {
                                app.status = format!("model: {id}");
                            }
                        }
                    }
                }
                UiEvent::ContextWindow(window) => app.options.context_limit = window,
                UiEvent::ModelsFetched { ids, note } => app.take_fetched(ids, note),
                UiEvent::Skills { skills } => app.take_skills(skills),
                UiEvent::SkillsApplied { note } => app.take_skills_applied(note),
                UiEvent::Mcp { servers } => app.take_mcp(servers),
                UiEvent::McpApplied { note } => app.take_mcp_applied(note),
                UiEvent::Settings { values } => app.take_settings(values),
                UiEvent::SettingsApplied { note } => app.take_settings_applied(note),
                UiEvent::Activity(activity) => app.activity = activity,
                // The list itself, not its count: the bar above the composer
                // names the step in hand, and the checklist it opens prints
                // every one of them.
                UiEvent::Todos(items) => app.plan.set(items),
                // The plan the agent finished writing: the panel opens over the
                // composer with the words and the steps the offer arrived with.
                // It stays open when `TurnDone` follows, because the answer is
                // the reader's and a turn ending is not one.
                UiEvent::Plan { plan, todos } => app.open_plan(plan, todos),
                UiEvent::Thinking(level) => app.header.thinking = level,
                UiEvent::Mode(mode) => {
                    // The posture the agent says it is in, which is not always the
                    // one asked for: a turn that owns the gate keeps the posture it
                    // started with. The title carries the answer, so a press that
                    // changed nothing leaves the label alone instead of naming a
                    // gate the next call is not decided under.
                    app.mode_changed(&mode);
                }
                UiEvent::Language(lang) => {
                    // `/lang` answered: every frame from this one on speaks it,
                    // and the docks that are open change with the frame rather
                    // than waiting for a restart. The bubbles are drawn from the
                    // tables, so there is nothing else to rebuild but the built-in
                    // rows the palette was handed at start-up.
                    app.set_lang(lang);
                    if let Some(panel) = app.models.as_mut() {
                        panel.set_lang(lang);
                    }
                    if let Some(panel) = app.skills.as_mut() {
                        panel.set_lang(lang);
                    }
                    if let Some(panel) = app.mcp.as_mut() {
                        panel.set_lang(lang);
                    }
                    // The settings dock draws the values it was last sent, and
                    // the words it draws them with: a language changed on its own
                    // first row reads back on the next frame.
                    if let Some(panel) = app.settings.as_mut() {
                        panel.set_lang(lang);
                    }
                    // The plan panel is asking a question in the surface's words,
                    // so it moves with the frame like every other dock.
                    if let Some(panel) = app.plan_offer.as_mut() {
                        panel.set_lang(lang);
                    }
                    // The page is up or it is not; if it is, its labels were built
                    // when it opened and would otherwise keep the old language
                    // under a frame that changed around them.
                    if let Some(page) = app.page.as_mut() {
                        page.set_lang(lang);
                    }
                }
                UiEvent::PageNotice(text) => {
                    if let Some(page) = app.page.as_mut() {
                        page.set_notice(Some(text));
                    }
                    // The answer that never came was a preview as often as not:
                    // let the next frame ask again instead of leaving the right
                    // column empty for good.
                    app.preview_asked = None;
                }
                UiEvent::SessionReplay(lines) => {
                    app.replay(lines);
                }
                UiEvent::Session(header) => {
                    // A different conversation: the page closes, because the
                    // reader asked to be in that session and the point of being
                    // there is its conversation, and everything that described
                    // the old one goes with it.
                    app.page = None;
                    app.page_rows.clear();
                    app.preview_asked = None;
                    app.header = header;
                    app.entries.clear();
                    app.durations.clear();
                    app.folded.clear();
                    app.folded_items.clear();
                    app.open_block = None;
                    app.approval = None;
                    app.selection = None;
                    app.sticky = None;
                    app.prompt_rows.clear();
                    app.busy = false;
                    app.busy_since = None;
                    app.tokens_in = 0;
                    app.tokens_out = 0;
                    app.turn_in = 0;
                    app.turn_out = 0;
                    app.turn_reported = false;
                    app.last_usage = None;
                    app.turn_opened = false;
                    // The plan goes with the conversation it was written in,
                    // and so does the counts line beside it: the store's answer
                    // to this header arrives right after it, and a list left
                    // over from the session just left would be a plan nobody
                    // wrote in this one.
                    app.plan.set(Vec::new());
                    app.activity.todos = None;
                    // The offer went with the turn that wrote it, and the turn
                    // went with the conversation: a plan nobody answered in the
                    // session just left is not this session's to run.
                    app.plan_offer = None;
                    app.plan_hits.clear();
                    app.top = 0;
                    app.scroll_to_end();
                }
                UiEvent::Approval {
                    tool,
                    arguments,
                    reply,
                } => {
                    app.approval = Some((tool, arguments, reply, 0));
                }
                UiEvent::TurnDone => {
                    // The last thing a finished turn says is what it cost: one dim
                    // row under it, drawn from the numbers this surface summed as
                    // they arrived. Nothing is asked of the binary, and nothing is
                    // invented — see [`App::close_turn`].
                    app.close_turn();
                    if let (Some(since), Some(start)) = (app.busy_since, app.turn_start()) {
                        app.durations.insert(start, since.elapsed());
                    }
                    app.busy = false;
                    app.busy_since = None;
                    app.open_block = None;
                    // A turn that ended while a question was open (cancel, run
                    // budget) must not leave the box behind: nobody is waiting
                    // for its answer any more.
                    app.approval = None;
                    cancel_sent = false;
                    // The next prompt opens a turn of its own.
                    app.turn_opened = false;
                    // The turn ended while the Sessions page was up: the reader
                    // was looking somewhere else, so its session has news they
                    // have not seen. Opening it again marks it read.
                    if app.page.is_some() && !app.header.session.is_empty() {
                        app.ask(UiRequest::Read {
                            id: app.header.session.clone(),
                            read: false,
                        });
                    }
                    // Nothing folds here: what it did is already one line per
                    // item, and the reader closes it with a click if they want.
                    app.status = "ready".into();
                    // The queue has its say now that the turn it waited for is
                    // over: the next line opens a turn of its own, and the clock
                    // starts with it.
                    if let Some(next) = app.queue.take_first() {
                        app.begin_turn();
                        let _ = input_tx.send(next);
                    }
                }
            }
        }

        if !skip_draw {
            terminal.draw(|frame| {
                if !intro_done {
                    draw_splash(frame, &app.header.version, ms, t);
                } else {
                    draw_app(frame, &mut app, t);
                    let area = frame.area();
                    fx.process_effects(delta.into(), frame.buffer_mut(), area);
                }
            })?;
        }
        skip_draw = false;

        // The console mode is shared: re-assert it before every read, or a
        // child process that touched it silently kills the mouse.
        console::keep_mouse_mode();
        if event::poll(Duration::from_millis(16))? {
            let ev = event::read()?;
            if let Event::Mouse(mouse) = ev {
                // A pointer crossing the frame is news only when it arrives
                // somewhere new: inside one target, or over nothing, the frame
                // already on screen is the right one, and repainting it would
                // cost a whole page for every cell the mouse passed over.
                if mouse.kind == MouseEventKind::Moved && !app.hover(mouse.column, mouse.row) {
                    skip_draw = true;
                    continue;
                }
                if app.page.is_some() {
                    // On the page the wheel moves the list and a click picks a
                    // row; the conversation underneath takes no mouse at all.
                    match mouse.kind {
                        MouseEventKind::ScrollUp => app.page_wheel(mouse.column, mouse.row, -3),
                        MouseEventKind::ScrollDown => app.page_wheel(mouse.column, mouse.row, 3),
                        MouseEventKind::Down(MouseButton::Left) => {
                            app.press(mouse.column, mouse.row)
                        }
                        MouseEventKind::Drag(MouseButton::Left) => {
                            app.drag_to(mouse.column, mouse.row);
                        }
                        MouseEventKind::Up(MouseButton::Left) => {
                            app.release(mouse.column, mouse.row);
                        }
                        _ => {}
                    }
                    continue;
                }
                trace_mouse(&app, &mouse);
                match mouse.kind {
                    // The "Skills" dock is modal, so the wheel over it is the dock's:
                    // it walks the list rather than the conversation standing behind
                    // the frame the reader is looking at.
                    // The `/` popup takes the same bargain: it is open only
                    // while a command is being typed, and while it is open the
                    // list is what the reader is choosing between.
                    MouseEventKind::ScrollUp => {
                        if app.skills.is_some() {
                            app.skills_wheel(true);
                        } else if app.mcp.is_some() {
                            app.mcp_wheel(true);
                        } else if app.settings.is_some() {
                            app.settings_wheel(true);
                        } else if app.palette.is_some() {
                            app.palette_wheel(true);
                        } else {
                            app.scroll_by(WHEEL_STEP);
                        }
                    }
                    MouseEventKind::ScrollDown => {
                        if app.skills.is_some() {
                            app.skills_wheel(false);
                        } else if app.mcp.is_some() {
                            app.mcp_wheel(false);
                        } else if app.settings.is_some() {
                            app.settings_wheel(false);
                        } else if app.palette.is_some() {
                            app.palette_wheel(false);
                        } else {
                            app.scroll_by(-WHEEL_STEP);
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left) => app.press(mouse.column, mouse.row),
                    MouseEventKind::Drag(MouseButton::Left) => app.drag_to(mouse.column, mouse.row),
                    MouseEventKind::Up(MouseButton::Left) => app.release(mouse.column, mouse.row),
                    _ => {}
                }
                continue;
            }
            if let Event::Paste(text) = &ev {
                // A block of text is what the box is for, on the same terms a
                // typed character is: the line breaks inside it are lines of the
                // message, never the `Enter` that sends it. Nothing leaves here
                // for the input channel — the box fills up, and Enter stays the
                // reader's own keypress.
                if composer_takes(&app, intro_done) {
                    paste(&mut app, text);
                }
                continue;
            }
            if let Event::Key(key) = ev {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                    // The tail of the queue is the nearest thing to an undo: it is
                    // the last line typed and the only one that has been sent
                    // nowhere yet. Cancelling the turn is what is left once the
                    // queue is empty.
                    if app.drop_queued() {
                        continue;
                    }
                    if app.busy && !cancel_sent {
                        cancel_sent = true;
                        app.status = "cancelling…".into();
                        let _ = cancel_tx.send(());
                    } else {
                        return Ok(());
                    }
                    continue;
                }
                // The page has every key while it is open: nothing meant for
                // it may reach the composer underneath, and Esc is the way out.
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                // The surface's own keys, and a chord is spent here: the frame
                // keeps the key and none of the arms below can take it, which is
                // how a `Control+u` used to scroll the page *and* type a `u`.
                if chord(&mut app, key) {
                    continue;
                }
                if !intro_done {
                    match key.code {
                        KeyCode::Enter => {
                            intro_done = true;
                            fx.add_effect(fx::coalesce(650));
                        }
                        KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                        _ => {}
                    }
                    continue;
                }
                if app.approval.is_some() {
                    let mut done: Option<ApprovalChoice> = None;
                    if let Some((_, _, _, sel)) = &mut app.approval {
                        match key.code {
                            KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                            KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(2),
                            KeyCode::Char('1') => done = Some(ApprovalChoice::Once),
                            KeyCode::Char('2') => done = Some(ApprovalChoice::Always),
                            KeyCode::Char('3') | KeyCode::Esc => done = Some(ApprovalChoice::Deny),
                            KeyCode::Enter => {
                                done = Some(match *sel {
                                    0 => ApprovalChoice::Once,
                                    1 => ApprovalChoice::Always,
                                    _ => ApprovalChoice::Deny,
                                })
                            }
                            _ => {}
                        }
                    }
                    if let Some(choice) = done {
                        if let Some((_, _, reply, _)) = app.approval.take() {
                            let _ = reply.send(choice);
                        }
                    }
                    continue;
                }
                // The page has the keys while it is open — after the gate's
                // question, never before it: a tool waiting on an approval must
                // not be buried under a page the reader is browsing.
                if app.page.is_some() {
                    app.page_key(key);
                    continue;
                }
                // The plan panel owns the keyboard while it is up: its three
                // choices, the letters of the revision it asks for, and the way
                // out. Nothing typed there may reach the composer underneath,
                // which is not even on screen.
                if app.plan_offer.is_some() {
                    app.plan_key(key.code, ctrl);
                    continue;
                }
                // The settings dock owns the keyboard while it is up, and every
                // key it answers — Space, Enter, `left` and `right` — changes the
                // chosen row, so none of them may reach the composer underneath.
                // `Esc` is the way out.
                if app.settings.is_some() {
                    app.settings_key(key.code);
                    continue;
                }
                // The panel owns the keyboard while it is up, and the turn
                // behind it keeps streaming: it is a reading of the window, not
                // a place to type into.
                if app.panel_key(key.code, ctrl) {
                    continue;
                }
                // The palette owns the keys that steer it, before the page
                // sees them: Up/Down (and Ctrl+P/Ctrl+N) move the highlight,
                // Tab types the entry, Esc closes the popup without touching
                // the input or the running turn.
                if app.palette.is_some() {
                    let up = key.code == KeyCode::Up || (ctrl && key.code == KeyCode::Char('p'));
                    let down =
                        key.code == KeyCode::Down || (ctrl && key.code == KeyCode::Char('n'));
                    if up {
                        app.palette_step(false);
                        continue;
                    }
                    if down {
                        app.palette_step(true);
                        continue;
                    }
                    match key.code {
                        KeyCode::Tab => {
                            app.palette_complete();
                            continue;
                        }
                        KeyCode::Esc => {
                            app.palette = None;
                            continue;
                        }
                        // A command that takes no arguments runs as it
                        // stands; anything else is typed for the reader to
                        // finish, so the keypress ends here.
                        KeyCode::Enter if !app.palette_enter() => continue,
                        _ => {}
                    }
                }
                // Shift+Tab turns the gate's posture. It sits after the docks
                // and the page, because both own their keys first: the model
                // form walks its fields backwards on the same keystroke.
                if key.code == KeyCode::BackTab {
                    app.turn_mode();
                    continue;
                }
                match key.code {
                    // The footer says `← sessions`, so the key does what it
                    // says — the same page the link opens, and only while the
                    // composer is empty: with text in it, `←` belongs to the
                    // cursor.
                    KeyCode::Left if app.input.is_empty() => app.open_page(),
                    KeyCode::Enter => {
                        // Leaving is the loop's own affair: it returns, it does
                        // not send — and the flag a press on the popup's last row
                        // sets is read at the top of the next round, which is the
                        // same trip.
                        if let Submission::Line(line) = app.press_enter() {
                            if input_tx.send(line).is_err() {
                                return Ok(());
                            }
                        }
                    }
                    KeyCode::Backspace => {
                        app.input.pop();
                        app.refresh_palette();
                    }
                    KeyCode::Char(c) => typed(&mut app, c, ctrl),
                    KeyCode::Esc => return Ok(()),
                    _ => {}
                }
            }
        }
    }
}

/// Whether the composer is the thing the keyboard is reaching.
///
/// A paste is text for the box on the same terms a typed character is, and the
/// box is only on screen while nothing else owns the frame: the splash, the
/// gate's question, a dock and the Sessions page each take the keyboard, so a
/// block dropped into a box behind one of them would be text the reader never
/// saw.
pub(crate) fn composer_takes(app: &App, intro_done: bool) -> bool {
    intro_done
        && app.page.is_none()
        && app.approval.is_none()
        && app.plan_offer.is_none()
        && app.context.is_none()
        && app.models.is_none()
        && app.skills.is_none()
        && app.mcp.is_none()
        && app.settings.is_none()
}

/// Put a pasted block into the composer, as the reader's own text.
///
/// The box holds one string and its caret sits at the end of it — there is no
/// cursor to move — so a block lands where a typed character lands. What is
/// special about a paste is its length, not its place: the line breaks inside
/// it are lines of the message, and nothing here sends anything, so a block of
/// prose arrives whole instead of being mailed off at its first newline.
///
/// The terminal's own line ending is folded to `\n`, which is the break the box
/// wraps on, and every other control character is dropped — a tab included,
/// since it has no width of its own in the box's arithmetic. The frame prints
/// what the box holds, so a pasted escape sequence would be read by the
/// terminal rather than drawn on it.
pub(crate) fn paste(app: &mut App, text: &str) {
    let pasted: String = text
        .replace("\r\n", "\n")
        .chars()
        .filter(|ch| *ch == '\n' || !ch.is_control())
        .collect();
    if pasted.is_empty() {
        return;
    }
    app.input.push_str(&pasted);
    app.refresh_palette();
}

/// Take a typed character into the composer, unless the key was a chord.
///
/// `ctrl` is what the keypress arrived with. A chord that spells a letter is a
/// shortcut and not text: `Control+u` scrolls the page, and the box must not
/// also receive a `u`. A control character is refused for the reason a paste
/// drops one: the frame prints the text, and the terminal would read an escape.
pub(crate) fn typed(app: &mut App, ch: char, ctrl: bool) {
    if ctrl || ch.is_control() {
        return;
    }
    app.input.push(ch);
    app.refresh_palette();
}

/// The surface's own keys: the scrollback, the folds, the plan and the way back
/// to the tail.
///
/// Returns whether the key was spent here, and a spent key reaches nothing
/// below: `Control+u` used to scroll the page *and* type a `u` into the box,
/// because the arm that answered it fell through to the arm that takes any
/// character.
///
/// The bare keys are not spent, and that is deliberate: `Up`, `End` and the two
/// page keys keep reaching whatever stands behind the frame — a dock, the gate's
/// question, the Sessions page — because each of them answers those keys on its
/// own terms. Scrollback is positive for older lines, and `End` answers on the
/// same terms `Up` does: a line being typed belongs to the composer, not to the
/// page.
pub(crate) fn chord(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    match key.code {
        KeyCode::PageUp => app.scroll_by(10),
        KeyCode::PageDown => app.scroll_by(-10),
        KeyCode::Char('u') if ctrl => {
            app.scroll_by(10);
            return true;
        }
        KeyCode::Char('d') if ctrl => {
            app.scroll_by(-10);
            return true;
        }
        KeyCode::Up if shift || app.input.is_empty() => app.scroll_by(1),
        KeyCode::Down if shift || app.input.is_empty() => app.scroll_by(-1),
        KeyCode::Home => app.scroll_to_top(),
        KeyCode::End if shift || app.input.is_empty() => app.scroll_to_end(),
        KeyCode::Char('e') if ctrl => {
            app.toggle_all_groups();
            return true;
        }
        // The plan's checklist, on the same terms the pointer opens it: nothing
        // happens when the run holds no list.
        KeyCode::Char('t') if ctrl => {
            app.toggle_todos();
            return true;
        }
        _ => {}
    }
    false
}
