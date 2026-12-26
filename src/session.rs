use super::*;

// ---------------------------------------------------------------------
// Paths and sessions
// ---------------------------------------------------------------------

/// `--cwd` (or the process dir) as an absolute, lexically normalised
/// path. Symlinks are deliberately not resolved: the stored session
/// cwd and the `--continue` filter must agree run to run, and Windows
/// canonical paths carry a `\\?\` prefix nobody wants to read.
pub(crate) fn resolve_cwd(args: &Args) -> Result<PathBuf> {
    let base = std::env::current_dir()?;
    let joined = match &args.cwd {
        Some(dir) if dir.is_absolute() => dir.clone(),
        Some(dir) => base.join(dir),
        None => base,
    };
    let cwd = normalise(&joined);
    if !cwd.is_dir() {
        return Err(exit_error(
            2,
            format!("--cwd {} is not a directory", cwd.display()),
        ));
    }
    Ok(cwd)
}

fn normalise(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Session list through the runtime store, newest first.
pub(crate) fn list_sessions(
    store: &SessionStore,
    cwd: Option<&Path>,
    limit: u32,
) -> Result<Vec<SessionInfo>> {
    let filter = cwd.map(|dir| dir.to_string_lossy().into_owned());
    store.list_sessions(filter.as_deref(), limit)
}

pub(crate) fn new_session_id() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "s{}{:03}-{}",
        now.as_secs(),
        now.subsec_millis(),
        std::process::id()
    )
}

/// Returns (session id, resuming?, stored info when resuming).
/// `--resume <id>` accepts a unique id prefix; an unknown id starts
/// a fresh session under that id (with a warning), an ambiguous
/// prefix is a usage error naming the candidates.
pub(crate) fn select_session(
    args: &Args,
    cwd: &Path,
    interactive: bool,
    store: &SessionStore,
) -> Result<(String, bool, Option<SessionInfo>)> {
    if args.continue_ {
        return match store.latest_session_in(&cwd.to_string_lossy())? {
            Some(info) => Ok((info.id.clone(), true, Some(info))),
            None => Err(exit_error(
                2,
                format!("no previous session in {} to continue", cwd.display()),
            )),
        };
    }
    match args.resume.as_deref() {
        Some("") => {
            pick_session(cwd, interactive, store).map(|info| (info.id.clone(), true, Some(info)))
        }
        Some(id) => match store.resume_session(id) {
            Ok(resumed) => Ok((resumed.info.id.clone(), true, Some(resumed.info))),
            Err(e) => {
                if e.to_string().contains("ambiguous") {
                    Err(exit_error(2, format!("{:#}", e)))
                } else {
                    eprintln!("warning: session {id} not found; starting it as a new session");
                    Ok((id.to_string(), false, None))
                }
            }
        },
        None => Ok((new_session_id(), false, None)),
    }
}

/// Bare `--resume`: list recent sessions (this directory first, else
/// everywhere) and let the user pick by number or id/prefix. With nobody
/// to ask — print mode, or a REPL reading a pipe — the list goes to
/// stderr and we exit 2, because a question written to a pipe is a wait
/// that never ends.
fn pick_session(cwd: &Path, interactive: bool, store: &SessionStore) -> Result<SessionInfo> {
    let mut rows = list_sessions(store, Some(cwd), 20)?;
    if rows.is_empty() {
        rows = list_sessions(store, None, 20)?;
    }
    if rows.is_empty() {
        return Err(exit_error(2, "no stored sessions to resume"));
    }
    eprintln!("recent sessions:");
    for (i, row) in rows.iter().enumerate() {
        eprintln!(
            "  {:>2}. {}  {}  {}  {}",
            i + 1,
            row.id,
            row.updated_at,
            row.display_title(),
            row.cwd
        );
    }
    if !interactive {
        return Err(exit_error(
            2,
            "--resume needs a session id when nothing can answer a prompt (see list above)",
        ));
    }
    eprint!(
        "pick a session [1-{}, Enter = most recent, q = cancel]: ",
        rows.len()
    );
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        return Err(exit_error(2, "no session selected"));
    }
    let choice = line.trim();
    if choice.is_empty() {
        return Ok(rows.into_iter().next().unwrap());
    }
    if choice == "q" || choice == "quit" {
        return Err(exit_error(130, "cancelled"));
    }
    match choice.parse::<usize>() {
        Ok(n) if (1..=rows.len()).contains(&n) => {
            return Ok(rows.into_iter().nth(n - 1).unwrap());
        }
        _ => {}
    }
    store
        .resolve_prefix(choice)
        .map_err(|e| exit_error(2, format!("{:#}", e)))
}

/// Keep the session lease heartbeat fresh while this process drives
/// the session. The recorder's Drop releases the lease on exit;
/// heartbeats after that match no row (pid cleared) and the task
/// ends. A lost lease (reclaimed after a stall) also ends it.
fn spawn_lease_heartbeat(session: String) {
    let pid = std::process::id();
    tokio::spawn(async move {
        let store = match SessionStore::open(&sessions_path()) {
            Ok(store) => store,
            Err(_) => return,
        };
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            match store.heartbeat_lease(&session, pid) {
                Ok(true) => {}
                _ => break,
            }
        }
    });
}

// ---------------------------------------------------------------------
// System prompt assembly
// ---------------------------------------------------------------------

/// Whether this run gets the headless rules: `--print`, or a REPL whose stdin
/// is not a terminal (a pipe, a file, a script driving it).
///
/// A REPL driven from a pipe is not a batch mode but it is just as deaf, so it
/// gets the same rules; the interactive prompt itself is unchanged.
pub(crate) fn headless_prompt(args: &Args) -> bool {
    is_headless(args.print.as_deref(), std::io::stdin().is_terminal())
}

/// The decision behind [`headless_prompt`], with the terminal fact passed in so
/// a test can exercise both sides without a real terminal.
pub(crate) fn is_headless(print: Option<&str>, stdin_is_terminal: bool) -> bool {
    print.is_some() || !stdin_is_terminal
}

/// Whether this run has someone who can answer it, which is the one fact the
/// surface, the approver and the agent all act on.
///
/// The complement of [`is_headless`] and not a second rule beside it: before this,
/// the flag was `--print` alone, so a REPL driven from a pipe was told it was
/// interactive while the prompt handed to the model said the opposite — the model
/// was told not to ask a question the gate would then put to a reader who is not
/// there. Both answers now come from one function, so they cannot disagree.
pub(crate) fn interactive_run(print: Option<&str>, stdin_is_terminal: bool) -> bool {
    !is_headless(print, stdin_is_terminal)
}

/// [`interactive_run`] for the run this process was given.
pub(crate) fn interactive_prompt(args: &Args) -> bool {
    interactive_run(args.print.as_deref(), std::io::stdin().is_terminal())
}

/// What every session this process drives is built from, resolved once.
///
/// `run` fills this from the flags and the config for the session it starts in,
/// and the Sessions page rebuilds a session from the same values when it
/// switches: the agent, the gate, the recorder and the lease are therefore set
/// up by one piece of code, not two that could drift apart.
pub(crate) struct SessionSetup {
    /// Provider endpoint, credentials and the model to run with when the store
    /// records none for the session.
    pub(crate) base_url: String,
    pub(crate) api_key: String,
    pub(crate) model: String,
    /// The profile this session runs, by the id the panel lists it under: the
    /// row the panel marks `•`, and the one a thinking change has to reach the
    /// provider for. Empty when this run named no profile at all.
    pub(crate) profile: String,
    /// Attribution headers, which only some profiles set.
    pub(crate) referer: String,
    pub(crate) title: String,
    pub(crate) reasoning_effort: String,
    /// The window compaction measures against, settled once by the tier chain
    /// so every session this process opens is measured the same way.
    pub(crate) context_window: Option<u32>,
    /// Which tools a session offers: `core`, the default every mode gets, or the
    /// whole surface the run opted into.
    pub(crate) tool_set: aivora_tools::ToolSet,
    pub(crate) max_rounds: Option<usize>,
    pub(crate) tool_execution: ToolExecutionMode,
    pub(crate) run_budget: Option<std::time::Duration>,
    /// The prompt this process built but could not hand to the running session,
    /// because a turn owned its history when the switch moved.
    ///
    /// Kept here rather than in the loop so the answer to the panel writes it:
    /// the loop applies it the moment the turn ends, which is the first moment
    /// the runtime will take it. A prompt dropped at that point would leave the
    /// reader's switch showing in `/context` and absent from the next request.
    pub(crate) pending_system_prompt: Option<String>,
    /// The switches the `/mcp` panel asked to write while a turn held the agent, in
    /// the order they were asked for: the server's id and whether it is on.
    ///
    /// A turn that is running already sent its request with the tool surface it
    /// started with, so the file and the surface the switches describe wait here —
    /// the same wait `pending_system_prompt` is, for the same reason.
    pub(crate) pending_mcp: Vec<(String, bool)>,
    /// Whether the tool surface changed while a turn ran and the backend refused to
    /// take it. Made good when that turn ends, beside `pending_mcp`.
    pub(crate) pending_extra_tools: bool,
    /// The system prompt that replaces the stored one at the head of history.
    ///
    /// It is rebuilt whenever the skill switch moves, so the session this
    /// process opens *next* — the page switching to another one — carries the
    /// catalog the reader left on screen. The session already running keeps the
    /// head of its own history: the runtime owns that conversation, and
    /// rewriting it under a turn is not this file's to do.
    pub(crate) system_prompt: String,
    /// The skills this run switched differently from the config file, by name.
    /// The prompt is built from it, `/context` counts it and the `/skills` panel
    /// draws it, so all three say the same thing.
    pub(crate) session_skills: SkillSwitch,
    pub(crate) mode: PermissionMode,
    pub(crate) yes: bool,
    pub(crate) interactive: bool,
    /// Whether streamed chunks reach the surface as they arrive.
    pub(crate) streaming: bool,
    pub(crate) hooks: Vec<Hook>,
    pub(crate) cwd: PathBuf,
    /// Context a hook appended, drained by the turn that starts next.
    pub(crate) pending_hook_context: Arc<Mutex<Vec<String>>>,
    /// Whether a missing extra is worth a line on stderr.
    pub(crate) debug: bool,
    /// The MCP servers this process started, when it started any.
    ///
    /// Held here because a session the page switches to is built from these same
    /// values, and its tools come from the same servers: one manager per process,
    /// offered to every session it drives.
    pub(crate) mcp: McpRuntime,
    pub(crate) cfg: AivoraConfig,
}

/// Which session to build, and where: the things that differ between the
/// session this process starts in and the one the page switches to.
pub(crate) struct OpenSession<'a> {
    /// The session to drive.
    pub(crate) session: &'a str,
    /// What it runs with — the caller resolves it, because only it knows
    /// whether a flag overrode the stored one.
    pub(crate) model: &'a str,
    /// The directory *that session* belongs to: a session stored under another
    /// project must run its turns there, not in the directory this process
    /// happened to start in, or a file write would land in the wrong tree while
    /// the page's `Folder` fact says otherwise.
    pub(crate) cwd: &'a Path,
    /// Whether the store is expected to hold a conversation for it, which is
    /// what keeps a new session from being warned about, or loaded with, a
    /// history it never had.
    pub(crate) resuming: bool,
    /// Whether a full-screen surface is about to drive it: the header costs
    /// four `git` spawns and one `gh`, so it is asked for only when something is
    /// going to draw it.
    pub(crate) screen: bool,
}

/// The output cap profile `id` states, if it states one.
///
/// Read from the config where the session is built rather than carried down in
/// [`SessionSetup`], because it belongs to the profile the session *runs* and not
/// to a flag this process was started with: a value resolved once at start-up
/// would be the answer for the profile that run named, and every session the page
/// opens afterwards would inherit a cap nobody chose for it.
///
/// An id the config does not know is `None`, not an error: this is a bound with a
/// safe default — the endpoint's own — and a run must not stop over a key it can
/// do without. An empty id is the run that named no profile, which is the file's
/// default profile, the only one it could have meant.
pub(crate) fn max_output_tokens_of(cfg: &AivoraConfig, id: &str) -> Option<u32> {
    let id = id.trim();
    let selector = (!id.is_empty()).then_some(id);
    cfg.profile(selector)
        .ok()
        .flatten()
        .and_then(|profile| profile.max_output_tokens)
}

impl SessionSetup {
    /// Build one session's runtime: its stored history under a fresh system
    /// prompt, an agent and a gate of its own with the grants it remembers, the
    /// lease, the recorder, and the backend a surface drives.
    ///
    /// `store` is the one store this process opened: the lease and the recorder
    /// must come from it, or two handles could each believe they drive it.
    /// `trace` is the startup table, when a `--debug` run is timing one: the
    /// steps that moved in here keep their own laps.
    pub(crate) fn open(
        &self,
        want: OpenSession<'_>,
        store: Arc<Mutex<SessionStore>>,
        mut trace: Option<&mut StartupTrace>,
    ) -> Result<(Arc<InProcessBackend>, Option<aivora_tui::HeaderInfo>)> {
        let OpenSession {
            session,
            model,
            cwd,
            resuming,
            screen,
        } = want;
        let mut history: Vec<Message> = Vec::new();
        let grants_json;
        let seq;
        {
            let store = store.lock().unwrap();
            store.create_session_with(session, &cwd.to_string_lossy(), Some(model), None)?;
            seq = store.next_seq(session)?;
            if resuming {
                for line in store.load_messages(session)? {
                    if let Ok(message) = serde_json::from_str::<Message>(&line) {
                        history.push(message);
                    }
                }
                if history.is_empty() {
                    eprintln!("warning: session {session} has no stored history");
                }
            }
            // "always" answers live in the store only, so they have to be read
            // back before the gate judges a single call.
            grants_json = store
                .session_info(session)?
                .and_then(|info| info.permission_grants);
        }
        // Always refresh the system message so context files, skills and prompt
        // flags reflect this run, even on a resumed session.
        if history.first().map(|m| m.role.as_str()) == Some("system") {
            history[0] = Message::system(&self.system_prompt);
        } else {
            history.insert(0, Message::system(&self.system_prompt));
        }
        if let Some(trace) = trace.as_mut() {
            trace.lap("history loaded");
        }

        // The events of this workspace live with the rest of Aivora's state, one
        // folder per workspace, and never in the repository. A database an older
        // build left inside the workspace is adopted once, and the notice says
        // what moved; a copy that could not be made leaves the rows where they
        // are.
        let telemetry =
            match TelemetrySink::open_in(&workspace_state_dir(cwd), Some(&legacy_events_path(cwd)))
            {
                Ok((sink, adoption)) => {
                    if let Some(notice) = adoption.notice() {
                        eprintln!("{notice}");
                    }
                    Some(sink)
                }
                Err(error) => {
                    if self.debug {
                        eprintln!("debug: telemetry disabled: {error:#}");
                    }
                    None
                }
            };
        if let Some(trace) = trace.as_mut() {
            trace.lap("telemetry sink opened");
        }

        let provider = OpenAiCompatibleProvider::new(&self.base_url, &self.api_key, model)
            .with_app_headers(&self.referer, &self.title)
            .with_reasoning_effort(&self.reasoning_effort)
            .with_max_output_tokens(max_output_tokens_of(&self.cfg, &self.profile));
        let mut agent = Agent::new(provider, self.max_rounds);
        agent.tool_execution = self.tool_execution;
        agent.run_budget = self.run_budget;
        agent.tool_set = self.tool_set;
        agent.context_window = self.context_window;
        agent.cwd = cwd.to_path_buf();
        agent.session_id = Some(session.to_string());
        // Every gate decision is appended to the audit log; a write failure
        // refuses effectful calls fail-closed (see aivora-agent).
        agent.set_audit_log_path(Some(audit_log_path(cwd)));
        agent.streaming = self.streaming;
        agent.gate = build_gate(self.mode, self.yes, self.interactive, cwd, &self.cfg)?;
        if let Some(grants_json) = grants_json.as_deref() {
            match serde_json::from_str::<GrantSet>(grants_json) {
                Ok(grants) => agent.gate.set_grants(grants),
                Err(error) => eprintln!("warning: ignoring stored permission grants: {error}"),
            }
        }
        if let Some(trace) = trace.as_mut() {
            trace.lap("gate built");
        }

        // One driver per session: take the lease before the recorder exists (its
        // Drop releases it on every exit path) and keep the heartbeat fresh from
        // a side task while turns run.
        match store.lock().unwrap().acquire_lease_current(session)? {
            LeaseOutcome::Acquired => spawn_lease_heartbeat(session.to_string()),
            LeaseOutcome::HeldBy(holder) => {
                return Err(anyhow::anyhow!(
                    "session {} is already being driven by pid {} (heartbeat {}s ago); \
                     wait for it to finish or pick another session",
                    session,
                    holder.pid,
                    (std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0)
                        - holder.heartbeat)
                        .max(0)
                ));
            }
        }
        if let Some(trace) = trace.as_mut() {
            trace.lap("session lease acquired");
        }

        // tool_call hooks run through the agent's pre-tool hook point, so they
        // fire for every validated call — reads, granted groups, --yes and
        // full-access included — not only asks. Order (in aivora-agent):
        // blocklist + deny rules, then hooks, then grants/mode/approver.
        if !self.hooks.is_empty() {
            agent.set_pre_tool_hook(make_pre_tool_hook(
                self.hooks.clone(),
                session.to_string(),
                cwd.to_path_buf(),
                self.pending_hook_context.clone(),
            ));
        }

        // How much this profile thinks rides beside the model's name on the
        // composer's border, so the request the next turn sends and the title
        // the reader sees come from one string.
        let header = screen.then(|| {
            let mut header = header_info(&agent, cwd, self.mode, &self.profile);
            header.thinking = self.reasoning_effort.clone();
            header
        });
        let recorder = Recorder::new(session.to_string(), seq, store.clone(), telemetry);
        let backend = Arc::new(InProcessBackend::new(
            session.to_string(),
            cwd.to_path_buf(),
            store,
            agent,
            history,
            recorder,
            self.hooks.clone(),
            self.pending_hook_context.clone(),
        ));
        Ok((backend, header))
    }
}

/// The session the surface is driving right now, as the canceller sees it.
///
/// A switch moves the surface to another session, and Ctrl+C has to stop the
/// turn of whichever one that is — the one it started in is not the answer any
/// more.
pub(crate) struct CancelTarget {
    pub(crate) backend: Arc<InProcessBackend>,
    pub(crate) session: String,
}
