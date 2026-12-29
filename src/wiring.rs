use super::*;

/// What to say when the wizard's profile landed in a file this run does not
/// read.
///
/// The search order takes the first config that exists, whole, so a project file
/// shadows the agent dir rather than merging with it. Both files are named
/// because the fix is a decision only the reader can make: put the profile where
/// the run looks, or take the project file away.
pub(crate) fn shadowed_profile_message(written: &Path, read: Option<&Path>) -> String {
    match read {
        Some(read) => format!(
            "setup wrote a provider profile to {}, but this run reads {} instead, and that file \
             names no provider. Add [providers.<id>] to {}, or remove it so the run falls back on \
             {}",
            written.display(),
            read.display(),
            read.display(),
            written.display()
        ),
        None => format!(
            "setup wrote a provider profile to {}, but the run read no config file at all and \
             still sees no provider. Check that {} is readable",
            written.display(),
            written.display()
        ),
    }
}

pub(crate) async fn run(args: Args, trace: &mut StartupTrace, mcp: &McpRuntime) -> Result<u8> {
    if let Some(command) = &args.command {
        // `aivora setup` reads a keyboard, so it refuses `--print` itself, in
        // words that name the command to run instead — which the shared sentence
        // below cannot do, and which is the one thing a reader who typed that
        // combination can act on. Everything else keeps the shared refusal.
        let setup_carries_print = matches!(command, Command::Setup) && args.print.is_some();
        if args.resume.is_some() || args.continue_ || (args.print.is_some() && !setup_carries_print)
        {
            return Err(exit_error(
                2,
                "a subcommand cannot be combined with --print/--resume/--continue",
            ));
        }
        return run_subcommand(&args, command).await;
    }

    let cwd = resolve_cwd(&args)?;
    let mut cfg = AivoraConfig::load_from(&cwd).map_err(|e| exit_error(2, format!("{e:#}")))?;
    trace.lap("config loaded");
    // A first run has a config with nothing in it, and the next thing this
    // function would do is report the endpoint it does not have. The wizard is the
    // answer to that report, so it is asked here — before the gap becomes an error
    // — and only on the surface that can ask, which is what `should_run` decides.
    // Whatever it writes is read back into `cfg` before anything else uses it, so
    // the run carries on into the screen it was started for instead of asking the
    // reader to start over.
    let mut wrote_profile = false;
    let wizard_key = if should_run(&args, &cfg, std::io::stdin().is_terminal()) {
        let key = run_wizard(&cfg, &Endpoints).await?;
        cfg = AivoraConfig::load_from(&cwd).map_err(|e| exit_error(2, format!("{e:#}")))?;
        wrote_profile = true;
        trace.lap("first profile written (config reloaded)");
        key
    } else {
        None
    };
    // A profile written where this run does not read it is not a profile. The
    // search order takes the first config that exists, whole, so a project file
    // shadows the agent dir rather than merging with it — and the sentence below
    // would then name the file the wizard just wrote, which is the one file the
    // reader has already done what it asks. Name the file actually read instead.
    if wrote_profile && cfg.models().is_empty() {
        return Err(exit_error(
            2,
            shadowed_profile_message(&config_path(), cfg.source_path.as_deref()),
        ));
    }
    let profile = cfg
        .profile(args.provider.as_deref())
        .map_err(|e| exit_error(2, format!("{:#}", e)))?;

    let base_url = args
        .base_url
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            profile
                .map(|p| p.base_url.clone())
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| {
            exit_error(
                2,
                format!(
                    "missing provider endpoint: pass --base-url, set \
                     AIVORA_BASE_URL, or configure a provider profile in {} — \
                     `aivora setup` writes one from its questions",
                    config_path().display()
                ),
            )
        })?;
    // A key the wizard took for this run only comes first: it exists exactly when
    // `--api-key` was not given, and it is the key the reader typed a moment ago,
    // which no later tier knows about.
    let api_key = match wizard_key.or_else(|| args.api_key.clone()) {
        Some(k) => k,
        None => cfg
            .api_key_for(profile)
            .map_err(|e| exit_error(2, format!("{e:#}")))?,
    };
    trace.lap("provider endpoint and key resolved");
    // No hardcoded model for arbitrary endpoints: the model comes
    // from --model / AIVORA_MODEL, the profile, or a resumed
    // session (resolved after session selection below). The one
    // exception is a profile that is plainly DeepSeek's own
    // endpoint, where the house default model applies.
    let deepseek_profile = profile.is_some_and(|p| {
        p.id.to_lowercase().contains("deepseek") || p.base_url.to_lowercase().contains("deepseek")
    });
    let model_flag_or_profile = args
        .model
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| profile.map(|p| p.model.clone()).filter(|s| !s.is_empty()))
        .or_else(|| deepseek_profile.then(|| "deepseek-v4-1-flash".to_string()));

    // CLI flag wins, then config [permissions] mode, then --yes
    // implies full-access, else ask.
    let config_mode = match &cfg.permissions.mode {
        Some(text) => Some(PermissionMode::from_gate(
            GateMode::from_str(text)
                .map_err(|e| exit_error(2, format!("config permissions.mode: {e}")))?,
        )),
        None => None,
    };
    let mode = args.permission_mode.or(config_mode).unwrap_or(if args.yes {
        PermissionMode::FullAccess
    } else {
        PermissionMode::Ask
    });
    // Whether anyone can answer this run, which is the same question the system
    // prompt asks before it tells the model not to: a REPL driven from a pipe is as
    // deaf as `--print`, and one flag answers for the surface, the approver and the
    // agent instead of three readings of `--print`.
    let interactive = interactive_prompt(&args);
    // Which surface, which is a different question: `--print` is a one-shot run and
    // everything else drives the line editor or the full screen.
    let repl = args.print.is_none();
    if args.print.as_deref().is_some_and(|p| p.trim().is_empty()) {
        return Err(exit_error(2, "--print needs a non-empty prompt"));
    }

    // Extension points, loaded once per process.
    let hook_load = load_hooks(&cwd);
    for warning in &hook_load.warnings {
        eprintln!("warning: {warning}");
    }
    let hooks = hook_load.hooks;
    trace.lap("hooks loaded");
    let skills = discover_skills(&cwd);
    trace.lap("skills discovered");
    // The session's own switches, before the prompt is built: the panel writes
    // into this and the prompt reads it, so the two cannot disagree about which
    // packs a turn sends.
    let session_skills: SkillSwitch = Arc::new(Mutex::new(BTreeMap::new()));
    let disabled = disabled_names(&cfg, &session_skills.lock().unwrap());
    let (system_prompt, context_paths) = build_system_prompt(
        &args,
        &cwd,
        &skills,
        &disabled,
        mode,
        headless_prompt(&args),
    );
    trace.lap("system prompt built (context files read)");

    // Session selection: --continue, --resume [id-or-prefix], or a
    // fresh id, all through the runtime store.
    let store = SessionStore::open(&sessions_path())?;
    trace.lap("session store opened");
    let (session, resuming, session_info) = select_session(&args, &cwd, interactive, &store)?;
    trace.lap("session selected");
    match &session_info {
        Some(info) if resuming && info.last_turn_state == TurnState::Interrupted => {
            eprintln!(
                "warning: session {session} was interrupted mid-turn; \
                 resuming its stored history as-is"
            );
        }
        _ => {}
    }
    // No model from flag/env/profile: keep the resumed session's
    // model, else it is a usage error naming how to set one.
    let model = match model_flag_or_profile {
        Some(model) => model,
        None => session_info
            .as_ref()
            .and_then(|info| info.model.clone())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                exit_error(
                    2,
                    format!(
                        "missing model: pass --model <id>, set AIVORA_MODEL, \
                         or set model in the provider profile in {}",
                        config_path().display()
                    ),
                )
            })?,
    };
    if args.debug {
        eprintln!("debug: version {}", VERSION);
        eprintln!("debug: cwd {}", cwd.display());
        eprintln!(
            "debug: config {}",
            cfg.source_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(none, defaults)".to_string())
        );
        eprintln!(
            "debug: provider {} base_url {} model {}",
            profile.map(|p| p.id.as_str()).unwrap_or("(flags/env)"),
            base_url,
            model
        );
        eprintln!(
            "debug: permission-mode {} yes {} session {} resuming {}",
            mode.as_str(),
            args.yes,
            session,
            resuming
        );
        for path in &context_paths {
            eprintln!("debug: context file {}", path.display());
        }
        eprintln!(
            "debug: skills {} discovered, {} enabled; hooks {} loaded",
            skills.len(),
            skills.iter().filter(|s| s.enabled()).count(),
            hooks.len()
        );
    }

    // Which tools this run offers. The flag wins over the config key, and
    // neither is allowed to be a word this build does not know: a typo that
    // quietly advertised the full surface would make a comparison against the
    // reduced one meaningless. With neither set, every mode gets `core` — a
    // terminal session as much as a `--print` run — and `--toolset full` is the
    // opt-in to the whole surface.
    let tool_set = resolve_tool_set(args.toolset.as_deref(), cfg.toolset.as_deref())?;
    // The window compaction measures the conversation against, in four tiers:
    // what the user said, then what the endpoint reports for this model, then
    // what this build knows, then the documented assumption — said out loud,
    // because a number nobody chose must not look like a fact.
    let (context_window, window_source) =
        resolve_context_window(&args, &cfg, profile, &base_url, &api_key, &model).await;
    if window_source.needs_warning() {
        eprintln!(
            "{}",
            aivora_provider::assumed_window_warning(&model, context_window)
        );
    }
    if args.debug {
        eprintln!(
            "debug: context window {context_window} ({})",
            window_source.as_str()
        );
    }
    // Its own lap: this tier asks the endpoint, so it is the one step of startup
    // that waits on the network, and a table that folded it into a neighbour
    // would hide exactly the figure worth seeing.
    trace.lap("context window resolved");
    let output_format = args.output_format.unwrap_or(OutputFormat::Text);
    let stats = Arc::new(Mutex::new(TurnStats::default()));
    // Everything one session's runtime is built from, gathered once per
    // process. The Sessions page rebuilds a session from these same values when
    // it switches, which is why they live here: two builders would drift apart
    // the moment one of them learned a new knob.
    let mut setup = SessionSetup {
        // Attribution headers ride along only when the profile sets them;
        // OpenRouter uses them, every other endpoint ignores them.
        referer: profile.map(|p| p.referer.clone()).unwrap_or_default(),
        title: profile.map(|p| p.title.clone()).unwrap_or_default(),
        // The id the panel lists this profile under, so its row can be marked
        // and a thinking change knows whose effort it is changing. The legacy
        // `[provider]` table has no key of its own and answers to the id the
        // panel gives it.
        profile: match profile {
            Some(p) if !p.id.is_empty() => p.id.clone(),
            Some(_) => DEFAULT_PROFILE_ID.to_string(),
            None => String::new(),
        },
        reasoning_effort: profile
            .map(|p| p.reasoning_effort.clone())
            .unwrap_or_default(),
        // The window the tier chain settled on, which is what this run's
        // compaction measures against and what the footer's gauge shows. A
        // session the page switches to is built from the same number, because
        // the alternative is two windows in one process.
        context_window: Some(context_window),
        // Which tools every session this process drives may offer.
        tool_set,
        // `None` is a turn with no round cap, the way loop runs a turn.
        max_rounds: cfg.max_rounds,
        // Tool calls of one message may run side by side, but only when the
        // batch is read-only; the config can insist on sequential.
        tool_execution: match cfg.tool_execution.as_deref() {
            Some("sequential") => ToolExecutionMode::Sequential,
            _ => ToolExecutionMode::Parallel,
        },
        // Wall clock for the whole turn, tools and approvals included.
        run_budget: cfg.run_budget_ms.map(std::time::Duration::from_millis),
        // Live chunks where a surface renders them (REPL, stream-json); print
        // text/json keep the assembled-final-text contract. Keyed on the surface
        // rather than on `interactive`: a REPL reading a pipe still renders what it
        // receives, it simply has nobody to ask about it.
        streaming: repl || args.output_format == Some(OutputFormat::StreamJson),
        base_url,
        api_key,
        model: model.clone(),
        pending_system_prompt: None,
        pending_mcp: Vec::new(),
        pending_extra_tools: false,
        system_prompt,
        session_skills,
        mode,
        yes: args.yes,
        interactive,
        hooks,
        cwd: cwd.clone(),
        pending_hook_context: Arc::new(Mutex::new(Vec::new())),
        debug: args.debug,
        mcp: mcp.clone(),
        cfg,
    };
    let store = Arc::new(Mutex::new(store));
    // The MCP servers the config names, started here so the first turn can call
    // them. A config that names none costs nothing: no manager is built and no
    // time is spent. A server that fails is one warning line, and the run
    // carries on into whichever surface was asked for — a started server is a
    // convenience, never a precondition.
    let connected = mcp.start(&setup.cfg).await;
    if connected > 0 {
        trace.lap("mcp servers connected");
    }
    // The header is for a screen: branch, worktree and PR for the banner.
    // Asking for it spawns `git` four times and `gh` once, which a `--print`
    // run — or a REPL reading a pipe, where the transcript is the only output
    // — would pay and never draw. So the runtime is told whether a screen is
    // about to run, and it asks only when one is.
    let screen = interactive && std::io::stdout().is_terminal();
    // Everything a turn needs is handed to the backend, which owns the agent,
    // the transcript and the recorder from here on. Surfaces only see the
    // `AgentBackend` contract.
    let (backend, header) = setup.open(
        OpenSession {
            session: &session,
            model: &model,
            cwd: &cwd,
            resuming,
            screen,
        },
        store,
        Some(&mut *trace),
    )?;
    trace.lap("backend ready (startup done)");

    // Whether a turn may end on a question is decided here, by the surface that
    // is about to drive it: a REPL and the full screen have a reader who can
    // answer one, and `--print` has nobody, so its questions stay stalls the run
    // has to finish itself. The backend cannot know which it is, and the agent
    // needs the answer before its first turn.
    backend.set_interactive(interactive);

    // The tools the MCP servers advertise, handed to the session the way the
    // surface's own facts are: the backend cannot discover them, and the agent
    // needs them before its first turn. `None` for a process with no server,
    // which leaves the built-in surface exactly as it was.
    backend.set_extra_tools(mcp.extra());

    if let Some(prompt) = args.print.clone() {
        let text = Arc::new(Mutex::new(String::new()));
        let stream_json = output_format == OutputFormat::StreamJson;
        let ask: Approver = Arc::new(|_, _| ApprovalOutcome::Deny);
        // A turn that stopped short is nudged by the agent's own turn loop, which
        // every surface shares. Nothing is looped here: a surface that nudged on
        // its own would spend the same stall twice, and the cap that makes the
        // nudge a nudge rather than a loop would no longer be one number.
        let text_emit = text.clone();
        let stats_emit = stats.clone();
        let outcome = drive_turn(
            backend.clone(),
            &session,
            prompt,
            args.yes,
            ask.clone(),
            move |envelope| {
                match &envelope.event {
                    Event::Usage { usage } => {
                        let mut s = stats_emit.lock().unwrap();
                        s.input_tokens += usage.input_tokens;
                        s.output_tokens += usage.output_tokens;
                        s.usage_reported = true;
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
                if stream_json {
                    println!("{}", envelope.to_json());
                    let _ = std::io::stdout().flush();
                }
            },
        )
        .await;
        let text = text.lock().unwrap().clone();
        // A one-shot run is still a turn, and the store is what outlives it:
        // the tokens this turn reported and the branch it ran on are recorded
        // before the answer is printed and the process exits, so a session
        // driven with `--print` is not the one session with no numbers.
        record_unwatched_turn_end(&backend.store(), &session, &stats);
        return Ok(print_result(
            output_format,
            &session,
            outcome,
            text,
            &stats.lock().unwrap(),
        ));
    }

    if let Some(header) = header {
        // What the surface cannot read for itself: the pin is a config
        // preference, and the window the footer's gauge measures against is the
        // one compaction measures the conversation against — the tier chain
        // settled it once, and every session the page switches to is built
        // from the same number rather than guessing its own.
        let options = aivora_tui::Options {
            sticky_prompt: setup.cfg.sticky_prompt(),
            context_limit: setup.context_window.map(u64::from).unwrap_or(0),
            // The one place the config crate's word becomes the surface's: read
            // here, from the config the run already loaded, so nothing below has
            // to look at the file again.
            language: lang_of(&setup.cfg),
            // The line a finished turn is closed with, which `/settings` moves
            // while the run goes on: the note the model is handed hangs off the
            // same key, and `src/host.rs` reads it from the config each turn end
            // rather than from this copy.
            turn_line: setup.cfg.turn_line(),
        };
        return run_tui(
            backend, &mut setup, &stats, &skills, &args, session, header, options,
        )
        .await;
    }
    run_repl(
        backend,
        &stats,
        &skills,
        &setup.cfg,
        &setup.mcp,
        &setup.session_skills,
        &session,
        &cwd,
        mode,
        args.yes,
        &setup.pending_hook_context,
        &args,
    )
    .await
}
