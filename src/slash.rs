use super::*;

/// A slash command typed while a turn runs is held, not run: the agent is
/// busy with the turn, and answering the command must not clear the TUI's busy
/// state, which belongs to that turn.
pub(crate) fn slash_while_busy(command: &str, lang: Lang) -> String {
    let name = command.split_whitespace().next().unwrap_or("");
    lang::slash::busy(lang).replace("{name}", name)
}

/// What `/lang` answered: the language now in force, and the one line both
/// surfaces print about it.
pub(crate) struct LangAnswer {
    /// The language the interface speaks from now on, which is the one asked for
    /// or the one that was already in force.
    pub(crate) lang: Lang,
    /// The line to draw or print.
    pub(crate) line: String,
}

/// Answer `/lang [en|vi]`: say what the language is, or change it and write the
/// choice down.
///
/// The file is the argument rather than a call to the config crate's own path so
/// a test can point at a temporary directory; the surfaces pass the real one.
/// A word that is not a language changes nothing and is said back in the language
/// still in force, which is the only one the reader has.
pub(crate) fn answer_lang(config: &Path, arg: &str, current: Lang) -> LangAnswer {
    let arg = arg.trim();
    if arg.is_empty() {
        return LangAnswer {
            lang: current,
            line: lang::lang_cmd::current(current),
        };
    }
    let Some(lang) = Lang::parse(arg) else {
        return LangAnswer {
            lang: current,
            line: lang::lang_cmd::unknown(arg, current),
        };
    };
    match aivora_config::set_language(config, config_language(lang)) {
        Ok(()) => LangAnswer {
            lang,
            line: lang::lang_cmd::changed(lang),
        },
        Err(error) => LangAnswer {
            lang: current,
            line: lang::lang_cmd::write_failed(current, &format!("{error:#}")),
        },
    }
}

/// The config crate's spelling of `lang`: the word that goes into the file.
pub(crate) fn config_language(lang: Lang) -> aivora_config::Language {
    match lang {
        Lang::En => aivora_config::Language::En,
        Lang::Vi => aivora_config::Language::Vi,
    }
}

/// The slash commands the REPL answers, by name.
///
/// The list a reader sees lives in `aivora_tui::commands` so the banner and
/// both help pages cannot drift apart; these constants name the match arms that
/// answer them, and `every_advertised_command_has_a_handler_in_both_surfaces`
/// keeps the two in step.
pub(crate) const REPL_COMMANDS: &[&str] = &[
    "help", "model", "lang", "sessions", "context", "skills", "mcp", "plan", "settings", "compact",
    "quit", "exit",
];

/// The same for the TUI. `quit` and `exit` are answered by the widget itself —
/// it closes the screen on them — which still counts as handled here.
/// `/plan` is answered by the composer before it ever gets here, and still has
/// an arm of its own, so the word means the same thing whichever path it takes.
pub(crate) const TUI_COMMANDS: &[&str] = &[
    "help", "model", "lang", "sessions", "context", "skills", "mcp", "plan", "settings", "compact",
    "quit", "exit",
];

/// What a surface says when the window cannot be counted.
///
/// `/context` is a reading rather than a change, so it is asked for while a turn
/// streams too — and a running turn owns the agent, so there is no history to
/// measure. Saying that is better than a panel of invented numbers.
pub(crate) fn context_busy(lang: Lang) -> &'static str {
    lang::slash::context_busy(lang)
}

/// The `/context` numbers, from the runtime's reading of the window.
///
/// The skills listing is *inside* the system prompt, so it is taken out of that
/// count rather than added beside it: one token belongs to one part, or the
/// panel would show a window more spent than the request really is. The
/// subtraction saturates because a prompt shorter than the listing is a prompt
/// that never held all of it.
///
/// `measured` is the provider's own count for the last turn it answered, and it
/// stays `None` when no provider reported one: a zero from silence is not a
/// measurement, and the panel says which number it is showing.
pub(crate) fn context_breakdown(
    facts: WindowFacts,
    skills: &[Skill],
    disabled: &[String],
    measured: Option<u64>,
) -> aivora_tui::context_panel::ContextBreakdown {
    let skills_tokens = aivora_agent::compaction::estimate_text_tokens(
        &format_skills_for_prompt_for(skills, disabled),
    );
    aivora_tui::context_panel::ContextBreakdown {
        window: facts.window.map(u64::from),
        system_prompt: facts.system.saturating_sub(skills_tokens),
        tool_definitions: facts.tools,
        skills: skills_tokens,
        conversation: facts.conversation,
        reserve: facts.reserve,
        measured,
    }
}

/// Read the window off the backend, or `None` while a turn runs.
///
/// The measured count is the turn's input tokens as the provider reported them;
/// the tallies add up across a turn's rounds, so a turn that called tools is
/// several requests deep. It is reported only when usage was really seen, which
/// is what `usage_reported` keeps apart from a provider that said nothing.
pub(crate) fn read_context(
    backend: &InProcessBackend,
    skills: &[Skill],
    disabled: &[String],
    stats: &Arc<Mutex<TurnStats>>,
) -> Option<aivora_tui::context_panel::ContextBreakdown> {
    let facts = backend.window_facts()?;
    let measured = {
        let stats = stats.lock().unwrap();
        stats.usage_reported.then_some(stats.input_tokens)
    };
    Some(context_breakdown(facts, skills, disabled, measured))
}

/// Answer `/context` on a surface with a transcript: the panel the surface draws
/// from the breakdown, or the one line saying why there is none.
pub(crate) fn tell_context(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    backend: &InProcessBackend,
    skills: &[Skill],
    disabled: &[String],
    stats: &Arc<Mutex<TurnStats>>,
    lang: Lang,
) {
    match read_context(backend, skills, disabled, stats) {
        Some(breakdown) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Context(breakdown));
        }
        None => {
            let _ = event_tx.send(aivora_tui::UiEvent::Line(context_busy(lang).to_string()));
        }
    }
}

/// Answer an ask for a posture: what `Shift+Tab`, a press on the composer's
/// label and `/plan` send.
///
/// The gate takes the word — the agent is the thing with a gate, and this is the
/// only place a posture really changes — so the prompt is rebuilt here too. The
/// plan instruction rides *in* the system prompt rather than beside it, so a
/// gate in `plan` with the prompt of `ask` would answer one mode and be told
/// nothing about planning. That is why the two move together, exactly as the
/// skills panel moves the switch and the prompt.
///
/// Returns whether the gate took it. It does not while a turn runs: the turn
/// owns the agent, and its gate decides calls the reader already saw the posture
/// for. The answer still goes out — with, not the word asked for, but the
/// posture really in force — and the caller keeps the refused word for the turn's
/// end rather than dropping an ask the reader meant.
pub(crate) fn answer_mode(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    skills: &[Skill],
    args: &Args,
    word: &str,
    lang: Lang,
) -> bool {
    let word = word.trim();
    let Some(mode) = PermissionMode::from_word(word) else {
        // A word this build does not know changes nothing, and says so: the
        // posture in force stays where it is, so no `Mode` follows to move the
        // label off it.
        let _ = event_tx.send(aivora_tui::UiEvent::Line(
            lang::slash::unknown_mode(lang).replace("{word}", word),
        ));
        return false;
    };
    let rebuilt = apply_mode(
        backend,
        &setup.cfg,
        &setup.session_skills,
        &setup.cwd,
        skills,
        args,
        mode,
    );
    let took = match rebuilt {
        Some(prompt) => {
            // The session the next turn sends, and the one a later session is
            // built from: both read this setup.
            setup.system_prompt = prompt;
            setup.mode = mode;
            true
        }
        None => false,
    };
    // What is really in force. Readable only while no turn holds the gate; while
    // one does, `setup.mode` is the posture that turn started with — never the
    // word just refused, because the label over the composer may not claim a
    // posture the next call is not decided under.
    let now = backend
        .permission_mode()
        .unwrap_or_else(|| setup.mode.as_str().to_string());
    let _ = event_tx.send(aivora_tui::UiEvent::Mode(now));
    took
}

/// Put the gate in `mode` and build the prompt that goes with it: the one step
/// both surfaces share, since the REPL has no event channel to answer on and the
/// TUI has no reader to print to.
///
/// Returns the prompt the session now carries, or `None` when the gate refused —
/// a turn owns it — in which case nothing was rebuilt: a prompt naming a posture
/// the gate never took is the same lie as a label that does.
pub(crate) fn apply_mode(
    backend: &InProcessBackend,
    cfg: &AivoraConfig,
    session_skills: &SkillSwitch,
    cwd: &Path,
    skills: &[Skill],
    args: &Args,
    mode: PermissionMode,
) -> Option<String> {
    if !backend.set_permission_mode(mode.as_str()) {
        return None;
    }
    let disabled = disabled_names(cfg, &session_skills.lock().unwrap());
    let prompt = build_system_prompt(args, cwd, skills, &disabled, mode, headless_prompt(args)).0;
    // The running session gets the same prompt at the head of its own history,
    // so the posture is one thing for the agent and for the transcript.
    backend.set_system_prompt(&prompt);
    Some(prompt)
}

/// The one line a posture change prints: which one is on, and what it means for
/// the tools. Short, because the REPL prints it between turns and the TUI gives
/// it one row in the transcript.
pub(crate) fn mode_line(mode: PermissionMode, lang: Lang) -> String {
    let what = lang::slash::mode_word(lang, mode.as_str());
    match lang {
        Lang::En => format!("mode: {} — {what}", mode.as_str()),
        Lang::Vi => format!("chế độ: {} — {what}", mode.as_str()),
    }
}
