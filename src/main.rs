//! aivora binary: REPL by default, `--print` for scripts.
//! Surfaces only render protocol events; the turn engine lives in
//! aivora-agent. This file owns the CLI surface: flags, subcommands,
//! print-mode output contract, permission-mode mapping onto the gate,
//! and wiring context files / skills / hooks into a turn.

use aivora_agent::{Agent, PreToolVerdict, ToolExecutionMode};
use aivora_backend::{AgentBackend, BackendError, TurnOutcome};
use aivora_config::{
    agent_dir, config_candidates, config_path, discover_skills, format_skills_for_prompt,
    hook_dirs, legacy_events_path, load_context_files, load_hooks, load_prompt_files,
    run_hooks_cancellable, sessions_path, skill_dirs, workspace_state_dir, AivoraConfig, Hook,
    HookEventKind, Skill,
};
use aivora_gate::{classify_tool, Gate, GrantSet, Mode as GateMode, ToolKind};
use aivora_protocol::{
    ApprovalOutcome, Envelope, Event, PrintResult, PromptRequest, ResultUsage, StopReason,
};
use aivora_provider::{Message, OpenAiCompatibleProvider};
use aivora_runtime::{
    InProcessBackend, LeaseOutcome, Recorder, SessionInfo, SessionStore, TurnState,
};
use aivora_telemetry::TelemetrySink;
use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use std::str::FromStr;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const DEFAULT_SYSTEM_PROMPT: &str = "You are Aivora Code, a coding agent running in the \
    user's project directory. Use the tools to read and edit files instead of guessing. \
    Keep changes small and verify them. Answer in the user's language.";

/// Rules a run needs when nobody can answer back: `--print`, and a REPL reading
/// a pipe. Appended to the base prompt for those runs only, so the interactive
/// prompt is exactly what it was.
///
/// Every line exists because a headless run has no second chance: a question
/// typed to the user hangs until a timeout, `impossible` without the attempts
/// behind it is unverifiable, and "tests pass" without the command's own output
/// is a claim the reader cannot check.
const HEADLESS_SYSTEM_PROMPT: &str = "\
This run is headless: nobody is at the keyboard, so nothing you write is answered and \
no one is asked to choose. Work as if the answer is already decided and keep going.

- Do not ask the user anything. No questions, no offering options, no \"let me know \
which you prefer\", no waiting for confirmation: choose the reasonable reading, say in \
one line which one you took, and continue.
- Satisfy what the task states first. Constraints stated in the request — files named, \
commands named, output shape, scope — are met first; optimising or tidying comes after, \
and never at their expense.
- Report something as impossible only after every reasonable approach has been tried, \
and say what you tried and what each attempt produced. \"Cannot be done\" with no list \
of attempts is never the answer.
- Never claim a check passed unless you ran it and saw its output. Quote the command and \
the line that shows the result, or say plainly that it was not run.
- After two identical failures, change the approach instead of running the same call \
again: different arguments, a different tool, or a different plan.
- Prefer edit_file for changes to an existing file; do not write files through a shell \
heredoc.
- When the task names an output file, write a draft into it as soon as something runs, \
then improve it. Before you stop, check that every required file exists and say where \
it is; a finished answer with a missing file is a failed run.";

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
fn asks_for_verification(prompt: &str) -> bool {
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

/// Left after a turn that stopped on the round cap. The model never got to
/// finish, so the partial answer must not read like the whole one.
const MAX_ROUNDS_NOTE: &str =
    "Lượt bị dừng vì chạm trần vòng tool đã đặt (max_rounds). Gửi tiếp nếu cần làm nốt.";

// ValueEnum names default to kebab-case: text, json, stream-json.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
    StreamJson,
}

// Variants surface as read-only, ask, accept-edits, full-access, plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum PermissionMode {
    /// Reads only; every other tool call is denied. Explicit
    /// config allow rules still beat the mode (they are the
    /// user's standing instruction); the hard blocklist beats both.
    ReadOnly,
    /// Reads are free; anything else asks first (default).
    Ask,
    /// Reads and file edits are free; shell and the rest ask.
    AcceptEdits,
    /// Everything runs without asking. Throwaway dirs only.
    FullAccess,
    /// Read-only investigation; the model must present a plan.
    Plan,
}

impl PermissionMode {
    fn to_gate(self) -> GateMode {
        match self {
            PermissionMode::ReadOnly => GateMode::ReadOnly,
            PermissionMode::Ask => GateMode::Ask,
            PermissionMode::AcceptEdits => GateMode::AcceptEdits,
            PermissionMode::FullAccess => GateMode::FullAccess,
            PermissionMode::Plan => GateMode::Plan,
        }
    }

    fn from_gate(mode: GateMode) -> Self {
        match mode {
            GateMode::ReadOnly => PermissionMode::ReadOnly,
            GateMode::Ask => PermissionMode::Ask,
            GateMode::AcceptEdits => PermissionMode::AcceptEdits,
            GateMode::FullAccess => PermissionMode::FullAccess,
            GateMode::Plan => PermissionMode::Plan,
        }
    }

    fn as_str(&self) -> &'static str {
        match self {
            PermissionMode::ReadOnly => "read-only",
            PermissionMode::Ask => "ask",
            PermissionMode::AcceptEdits => "accept-edits",
            PermissionMode::FullAccess => "full-access",
            PermissionMode::Plan => "plan",
        }
    }
}

#[derive(Parser, Debug)]
#[command(name = "aivora", version, about = "Aivora Code: a small coding agent")]
struct Args {
    /// Project directory to work in (default: current directory).
    #[arg(long, value_name = "DIR")]
    cwd: Option<PathBuf>,
    /// Provider profile id from the config file ([providers.<id>]).
    #[arg(long, value_name = "ID")]
    provider: Option<String>,
    /// OpenAI-compatible base URL. Env: AIVORA_BASE_URL
    #[arg(long, env = "AIVORA_BASE_URL")]
    base_url: Option<String>,
    /// API key. Env: AIVORA_API_KEY
    #[arg(long, env = "AIVORA_API_KEY")]
    api_key: Option<String>,
    /// Model id on that provider. Env: AIVORA_MODEL
    #[arg(long, value_name = "ID", env = "AIVORA_MODEL")]
    model: Option<String>,
    /// Replace the system prompt entirely.
    #[arg(long, value_name = "TEXT")]
    system_prompt: Option<String>,
    /// Append text to the system prompt.
    #[arg(long, value_name = "TEXT")]
    append_system_prompt: Option<String>,
    /// Do not load AGENTS.md / CLAUDE.md context files.
    #[arg(short = 'c', long = "no-context-files")]
    no_context_files: bool,
    /// Resume a session by id; bare --resume lists recent sessions
    /// and prompts for a pick. (Empty string is the bare-flag
    /// sentinel from default_missing_value.)
    #[arg(long, value_name = "ID", num_args = 0..=1, default_missing_value = "")]
    resume: Option<String>,
    /// Continue the most recent session in this directory.
    #[arg(long = "continue", conflicts_with = "resume")]
    continue_: bool,
    /// Permission mode for tool calls.
    #[arg(long, value_enum, value_name = "MODE")]
    permission_mode: Option<PermissionMode>,
    /// Run one turn with this prompt and exit.
    #[arg(long, value_name = "PROMPT")]
    print: Option<String>,
    /// Print-mode output format (default: text). Requires --print.
    #[arg(long, value_enum, value_name = "FORMAT", requires = "print")]
    output_format: Option<OutputFormat>,
    /// Approve every ask-tier tool call without prompting
    /// (full-access behaviour unless --permission-mode says otherwise).
    #[arg(long)]
    yes: bool,
    /// The model's context window in tokens. Env: AIVORA_CONTEXT_WINDOW.
    /// Wins over the endpoint's /models listing, the built-in table and the
    /// assumed window; the config's `context_window` is the same value written
    /// down instead of typed.
    #[arg(long, value_name = "TOKENS", env = "AIVORA_CONTEXT_WINDOW")]
    context_window: Option<u32>,
    /// Which tools to advertise: `full` (default, every tool) or `core`
    /// (reading, editing and searching only). A tool outside the chosen set is
    /// refused as unknown.
    #[arg(long, value_name = "SET")]
    toolset: Option<String>,
    /// Print diagnostics (paths, profile, loaded files) to stderr.
    #[arg(long)]
    debug: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Print config / agent / sessions paths.
    Config,
    /// Print the bare version number.
    Version,
    /// Inspect stored sessions.
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
}

#[derive(Subcommand, Debug)]
enum SessionCommand {
    /// List sessions, most recent first (this directory unless --all).
    List {
        /// Sessions from every directory, not just this one.
        #[arg(long)]
        all: bool,
        /// Emit a JSON array instead of text lines.
        #[arg(long)]
        json: bool,
    },
}

/// Wall-clock timings of the startup path, printed under `--debug`.
///
/// A run spends its first moments on work that is not the model's: parsing
/// flags, reading the config, discovering skills, loading hooks and context
/// files, opening the session store and the telemetry sink, building the
/// provider. None of it is visible unless it is timed, and a change to it — a
/// deferral, a reuse — cannot be justified without the numbers. One lap per
/// step, printed as it happens, so a run that fails later still shows the whole
/// table up to the point it reached.
///
/// The clock starts before the flags are parsed: `--debug` is one of those
/// flags, so a trace that started later could not report its own parsing.
struct StartupTrace {
    /// The first line of `main`, before anything this process does.
    start: Instant,
    /// The lap before this one.
    at: Instant,
    /// Whether `--debug` asked for the table; until the flags are parsed,
    /// false.
    enabled: bool,
}

impl StartupTrace {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            start: now,
            at: now,
            enabled: false,
        }
    }

    /// The line one lap prints: how long the step took, and how long the
    /// process has been up.
    ///
    /// Split from [`Self::lap`] so the shape of the line can be tested without
    /// a clock, an stderr or a flag.
    fn line(&self, step: &str, now: Instant) -> String {
        format!(
            "debug: startup {:>7.2} ms (total {:>7.2} ms) {step}",
            (now - self.at).as_secs_f64() * 1_000.0,
            (now - self.start).as_secs_f64() * 1_000.0,
        )
    }

    /// Report the step that just finished, when `--debug` asked for it.
    fn lap(&mut self, step: &str) {
        let now = Instant::now();
        if self.enabled {
            eprintln!("{}", self.line(step, now));
        }
        self.at = now;
    }
}

/// An error that carries its own process exit code (2 for usage
/// problems clap cannot see, 130 for a cancelled pick, ...).
#[derive(Debug)]
struct ExitError {
    code: u8,
    message: String,
}

impl std::fmt::Display for ExitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ExitError {}

fn exit_error(code: u8, message: impl Into<String>) -> anyhow::Error {
    ExitError {
        code,
        message: message.into(),
    }
    .into()
}

#[tokio::main]
async fn main() -> ExitCode {
    // Started before the flags are parsed, because `--debug` is one of them.
    let mut trace = StartupTrace::new();
    let args = Args::parse();
    trace.enabled = args.debug;
    trace.lap("flags parsed");
    // Print-mode contract for usage-class failures (bad config,
    // missing endpoint/model/key, ...): json/stream-json still get
    // exactly one result object on stdout (stop `error`,
    // exit_code 2); text mode gets the message on stderr. Either
    // way the process exits 2.
    let print_format = if args.print.is_some() {
        Some(args.output_format.unwrap_or(OutputFormat::Text))
    } else {
        None
    };
    let outcome = run(args, &mut trace).await;
    // The run is over: nothing it started may outlive it. A command that
    // outlived its `shell` timeout is a whole process group, and the session
    // that started it is the only one who knows it is there. This runs on the
    // way out of every surface — print, repl, tui, a subcommand — and before the
    // exit code is reported, so a wedged job cannot hold the process open.
    aivora_tools::stop_all_jobs();
    match outcome {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            if let Some(x) = e.downcast_ref::<ExitError>() {
                match print_format {
                    Some(OutputFormat::Json | OutputFormat::StreamJson) if x.code == 2 => {
                        let result = PrintResult::usage_error("", x.message.clone());
                        println!("{}", result.to_json());
                    }
                    _ => {
                        if !x.message.is_empty() {
                            eprintln!("error: {}", x.message);
                        }
                    }
                }
                ExitCode::from(x.code)
            } else {
                eprintln!("error: {e:#}");
                ExitCode::from(1)
            }
        }
    }
}

async fn run(args: Args, trace: &mut StartupTrace) -> Result<u8> {
    if let Some(command) = &args.command {
        if args.print.is_some() || args.resume.is_some() || args.continue_ {
            return Err(exit_error(
                2,
                "a subcommand cannot be combined with --print/--resume/--continue",
            ));
        }
        return run_subcommand(&args, command);
    }

    let cwd = resolve_cwd(&args)?;
    let cfg = AivoraConfig::load_from(&cwd).map_err(|e| exit_error(2, format!("{e:#}")))?;
    trace.lap("config loaded");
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
                     AIVORA_BASE_URL, or configure a provider profile in {}",
                    config_path().display()
                ),
            )
        })?;
    let api_key = match &args.api_key {
        Some(k) => k.clone(),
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
    let interactive = args.print.is_none();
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
    let (system_prompt, context_paths) =
        build_system_prompt(&args, &cwd, &skills, mode, headless_prompt(&args));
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
    store.create_session_with(&session, &cwd.to_string_lossy(), Some(&model), None)?;
    let seq = store.next_seq(&session)?;
    // The events of this workspace live with the rest of Aivora's state, one
    // folder per workspace, and never in the repository. A database an older
    // build left inside the workspace is adopted once, and the notice says what
    // moved; a copy that could not be made leaves the rows where they are.
    let telemetry =
        match TelemetrySink::open_in(&workspace_state_dir(&cwd), Some(&legacy_events_path(&cwd))) {
            Ok((sink, adoption)) => {
                if let Some(notice) = adoption.notice() {
                    eprintln!("{notice}");
                }
                Some(sink)
            }
            Err(e) => {
                if args.debug {
                    eprintln!("debug: telemetry disabled: {:#}", e);
                }
                None
            }
        };
    trace.lap("telemetry sink opened");

    let mut history: Vec<Message> = Vec::new();
    if resuming {
        for line in store.load_messages(&session)? {
            if let Ok(m) = serde_json::from_str::<Message>(&line) {
                history.push(m);
            }
        }
        if history.is_empty() {
            eprintln!("warning: session {session} has no stored history");
        }
    }
    // Always refresh the system message so context files, skills and
    // prompt flags reflect this run, even on a resumed session.
    if history.first().map(|m| m.role.as_str()) == Some("system") {
        history[0] = Message::system(&system_prompt);
    } else {
        history.insert(0, Message::system(&system_prompt));
    }
    trace.lap("history loaded");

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

    // Attribution headers ride along only when the profile sets them;
    // OpenRouter uses them, every other endpoint ignores them.
    let provider = OpenAiCompatibleProvider::new(&base_url, &api_key, &model)
        .with_app_headers(
            profile.map(|p| p.referer.as_str()).unwrap_or(""),
            profile.map(|p| p.title.as_str()).unwrap_or(""),
        )
        .with_reasoning_effort(
            profile
                .map(|p| p.reasoning_effort.as_str())
                .unwrap_or_default(),
        );
    trace.lap("provider built");
    // `None` is a turn with no round cap, the way loop runs a turn.
    let mut agent = Agent::new(provider, cfg.max_rounds);
    // Tool calls of one message may run side by side, but only when the batch
    // is read-only; the config can insist on sequential for everything.
    agent.tool_execution = match cfg.tool_execution.as_deref() {
        Some("sequential") => ToolExecutionMode::Sequential,
        _ => ToolExecutionMode::Parallel,
    };
    // Wall clock for the whole turn, tools and approvals included.
    agent.run_budget = cfg.run_budget_ms.map(std::time::Duration::from_millis);
    // Which tools this run offers. The flag wins over the config key, and
    // neither is allowed to be a word this build does not know: a typo that
    // quietly advertised the full surface would make a comparison against the
    // reduced one meaningless. With neither set, `--print` gets the reduced set
    // and the terminal keeps the whole surface.
    let headless = args.print.is_some();
    let tool_set = resolve_tool_set(args.toolset.as_deref(), cfg.toolset.as_deref(), headless)?;
    agent.tool_set = tool_set;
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
    agent.context_window = Some(context_window);
    agent.cwd = cwd.clone();
    agent.session_id = Some(session.clone());
    // Every gate decision is appended to the audit log; a write
    // failure refuses effectful calls fail-closed (see aivora-agent).
    agent.set_audit_log_path(Some(audit_log_path(&cwd)));
    // Live chunks where a surface renders them (REPL, stream-json);
    // print text/json keep the assembled-final-text contract.
    agent.streaming = interactive || args.output_format == Some(OutputFormat::StreamJson);
    agent.gate = build_gate(mode, args.yes, interactive, &cwd, &cfg)?;
    // Restore session grants ("always" answers) from a resumed
    // session; they are persisted back after every turn.
    if let Some(grants_json) = session_info
        .as_ref()
        .and_then(|info| info.permission_grants.as_deref())
    {
        match serde_json::from_str::<GrantSet>(grants_json) {
            Ok(grants) => agent.gate.set_grants(grants),
            Err(e) => eprintln!("warning: ignoring stored permission grants: {e}"),
        }
    }
    trace.lap("gate built");

    // One driver per session: take the lease before the recorder
    // exists (its Drop releases it on every exit path) and keep the
    // heartbeat fresh from a side task while turns run.
    match store.acquire_lease_current(&session)? {
        LeaseOutcome::Acquired => spawn_lease_heartbeat(session.clone()),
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
    trace.lap("session lease acquired");

    let output_format = args.output_format.unwrap_or(OutputFormat::Text);
    let stats = Arc::new(Mutex::new(TurnStats::default()));
    let pending_hook_context: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    // tool_call hooks run through the agent's pre-tool hook point,
    // so they fire for every validated call — reads, granted
    // groups, --yes and full-access included — not only asks.
    // Order (in aivora-agent): blocklist + deny rules, then hooks,
    // then grants/mode/approver.
    if !hooks.is_empty() {
        agent.set_pre_tool_hook(make_pre_tool_hook(
            hooks.clone(),
            session.clone(),
            cwd.clone(),
            pending_hook_context.clone(),
        ));
    }

    // Everything a turn needs is handed to the backend, which owns the
    // agent, the transcript and the recorder from here on. Surfaces only
    // see the `AgentBackend` contract.
    // The header is for a screen: branch, worktree and PR for the banner.
    // Asking for it spawns `git` four times and `gh` once, which a `--print`
    // run — or a REPL reading a pipe, where the transcript is the only output
    // — would pay and never draw (measured at ~180-360 ms of a ~700 ms
    // startup on this machine). So it is asked for only when the full-screen
    // surface is about to run, and nothing else changes: the same condition
    // picks it and the branch that draws it.
    let screen = interactive && std::io::stdout().is_terminal();
    let header = screen.then(|| header_info(&agent, &cwd, mode, &session));
    trace.lap("header for the screen");
    let store = Arc::new(Mutex::new(store));
    let recorder = Recorder::new(session.clone(), seq, store.clone(), telemetry);
    let backend = Arc::new(InProcessBackend::new(
        session.clone(),
        cwd.clone(),
        store,
        agent,
        history,
        recorder,
        hooks.clone(),
        pending_hook_context.clone(),
    ));
    trace.lap("backend ready (startup done)");

    if let Some(prompt) = args.print.clone() {
        let text = Arc::new(Mutex::new(String::new()));
        let stats_emit = stats.clone();
        let stream_json = output_format == OutputFormat::StreamJson;
        let ask: Approver = Arc::new(|_, _| ApprovalOutcome::Deny);
        // Headless only: nobody can answer a question typed to the user, so a
        // turn that stopped short gets one more turn instead of hanging the
        // script. Capped at two per run.
        let mut nudge = ContinueNudge::new();
        let mut content = prompt;
        // The request the run was started with, kept for the whole run: a nudge
        // asks for a check in its own words, and once it has replaced the
        // request, judging the nudge would make every turn look like it was
        // asked to verify something.
        let asked_for_verification = asks_for_verification(&content);
        let outcome = loop {
            // This turn's own answer and calls; the run's tallies live on in
            // `stats`, but the nudge judges one turn at a time.
            text.lock().unwrap().clear();
            let signals = Arc::new(Mutex::new(TurnSignals {
                asked_for_verification,
                ..TurnSignals::default()
            }));
            let observe_signals = signals.clone();
            let text_emit = text.clone();
            let stats_emit = stats_emit.clone();
            let outcome = drive_turn(
                backend.clone(),
                &session,
                content,
                args.yes,
                ask.clone(),
                move |envelope| {
                    match &envelope.event {
                        Event::Usage { usage } => {
                            let mut s = stats_emit.lock().unwrap();
                            s.input_tokens += usage.input_tokens;
                            s.output_tokens += usage.output_tokens;
                        }
                        Event::MessageChunk { text, .. } if !text.is_empty() => {
                            stats_emit.lock().unwrap().streamed_text = true;
                        }
                        Event::ToolResult { .. } => {
                            stats_emit.lock().unwrap().tool_results += 1;
                        }
                        Event::AssistantMessage { text } => {
                            *text_emit.lock().unwrap() = text.clone();
                        }
                        _ => {}
                    }
                    observe_signals.lock().unwrap().observe(&envelope.event);
                    if stream_json {
                        println!("{}", envelope.to_json());
                        let _ = std::io::stdout().flush();
                    }
                },
            )
            .await;
            let turn_signals = signals.lock().unwrap().clone();
            // A turn that failed, was cancelled, or lost its outcome is not
            // continued: only a completed turn left work that can be picked up.
            let next = if matches!(outcome, Ok(TurnOutcome::Completed(_))) {
                nudge.next_message(&turn_signals)
            } else {
                None
            };
            match next {
                Some(message) => {
                    eprintln!(
                        "notice: continuing the run ({}/{}): {}",
                        nudge.used(),
                        MAX_CONTINUE_NUDGES,
                        nudge.reason()
                    );
                    content = message.to_string();
                }
                None => break outcome,
            }
        };
        let text = text.lock().unwrap().clone();
        return Ok(print_result(
            output_format,
            &session,
            outcome,
            text,
            &stats.lock().unwrap(),
        ));
    }

    if let Some(header) = header {
        return run_tui(
            backend.clone(),
            &stats,
            &skills,
            &session,
            &cwd,
            args.yes,
            &pending_hook_context,
            header,
        )
        .await;
    }
    run_repl(
        backend,
        &stats,
        &skills,
        &session,
        &cwd,
        mode,
        args.yes,
        &pending_hook_context,
    )
    .await
}

fn run_subcommand(args: &Args, command: &Command) -> Result<u8> {
    match command {
        Command::Version => {
            println!("{}", VERSION);
            Ok(0)
        }
        Command::Config => {
            let cwd = resolve_cwd(args)?;
            let existing = config_candidates(&cwd).into_iter().find(|p| p.is_file());
            println!(
                "config: {}{}",
                existing.as_ref().unwrap_or(&config_path()).display(),
                if existing.is_some() {
                    ""
                } else {
                    " (not created yet)"
                }
            );
            println!("agent dir: {}", agent_dir().display());
            println!("sessions: {}", sessions_path().display());
            println!(
                "state dir: {}",
                aivora_config::workspace_state_dir(&cwd).display()
            );
            println!("events: {}", aivora_config::events_path(&cwd).display());
            println!("audit log: {}", audit_log_path(&cwd).display());
            for dir in skill_dirs(&cwd) {
                println!("skills: {}", dir.display());
            }
            for dir in hook_dirs(&cwd) {
                println!("hooks: {}", dir.display());
            }
            Ok(0)
        }
        Command::Session {
            command: SessionCommand::List { all, json },
        } => {
            let cwd = resolve_cwd(args)?;
            // Listing must not create the database as a side effect.
            let rows = if sessions_path().is_file() {
                let store = SessionStore::open(&sessions_path())?;
                list_sessions(
                    &store,
                    if *all { None } else { Some(&cwd) },
                    if *all { 1000 } else { 100 },
                )?
            } else {
                Vec::new()
            };
            if *json {
                let array: Vec<serde_json::Value> = rows
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "id": r.id,
                            "title": r.title,
                            "cwd": r.cwd,
                            "model": r.model,
                            "created_at": r.created_at,
                            "updated_at": r.updated_at,
                            "message_count": r.message_count,
                            "last_turn_state": r.last_turn_state.as_str(),
                        })
                    })
                    .collect();
                println!("{}", serde_json::Value::Array(array));
            } else if rows.is_empty() {
                println!(
                    "no sessions{}",
                    if *all {
                        String::new()
                    } else {
                        format!(" in {} (try --all)", cwd.display())
                    }
                );
            } else {
                println!("{:<24} {:<12} {:<40} cwd", "id", "updated", "title");
                for row in &rows {
                    println!(
                        "{:<24} {:<12} {:<40} {}",
                        row.id,
                        row.updated_at,
                        row.display_title(),
                        row.cwd
                    );
                }
            }
            Ok(0)
        }
    }
}

// ---------------------------------------------------------------------
// Paths and sessions
// ---------------------------------------------------------------------

/// `--cwd` (or the process dir) as an absolute, lexically normalised
/// path. Symlinks are deliberately not resolved: the stored session
/// cwd and the `--continue` filter must agree run to run, and Windows
/// canonical paths carry a `\\?\` prefix nobody wants to read.
fn resolve_cwd(args: &Args) -> Result<PathBuf> {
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
fn list_sessions(store: &SessionStore, cwd: Option<&Path>, limit: u32) -> Result<Vec<SessionInfo>> {
    let filter = cwd.map(|dir| dir.to_string_lossy().into_owned());
    store.list_sessions(filter.as_deref(), limit)
}

fn new_session_id() -> String {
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
fn select_session(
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
/// everywhere) and let the user pick by number or id/prefix. In
/// print mode there is nobody to ask, so the list goes to stderr
/// and we exit 2.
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
            "--resume needs a session id in print mode (see list above)",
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
fn headless_prompt(args: &Args) -> bool {
    is_headless(args.print.as_deref(), std::io::stdin().is_terminal())
}

/// The decision behind [`headless_prompt`], with the terminal fact passed in so
/// a test can exercise both sides without a real terminal.
fn is_headless(print: Option<&str>, stdin_is_terminal: bool) -> bool {
    print.is_some() || !stdin_is_terminal
}

/// Replace channel first (`--system-prompt` > SYSTEM.md > built-in),
/// then the headless rules (batch and piped runs only), where the session
/// stands, context files (unless `-c`), the skill index, APPEND_SYSTEM.md
/// files, `--append-system-prompt`, and the plan-mode note last.
/// Returns the prompt plus the context paths used (for `--debug`).
fn build_system_prompt(
    args: &Args,
    cwd: &Path,
    skills: &[Skill],
    mode: PermissionMode,
    headless: bool,
) -> (String, Vec<PathBuf>) {
    let prompt_files = load_prompt_files(cwd);
    let mut parts: Vec<String> = Vec::new();

    let base = args
        .system_prompt
        .clone()
        .or_else(|| prompt_files.replace.as_ref().map(|f| f.content.clone()))
        .unwrap_or_else(|| DEFAULT_SYSTEM_PROMPT.to_string());
    parts.push(base.trim().to_string());
    // Right after the base prompt: it is part of the rules, not something
    // appended to the project's own instructions.
    if headless {
        parts.push(HEADLESS_SYSTEM_PROMPT.to_string());
    }
    parts.push(working_directory_section(cwd));

    let mut context_paths = Vec::new();
    if !args.no_context_files {
        for file in load_context_files(cwd) {
            context_paths.push(file.path.clone());
            parts.push(format!(
                "Instructions from {}:\n{}",
                file.path.display(),
                file.content.trim()
            ));
        }
    }

    let skill_index = format_skills_for_prompt(skills);
    if !skill_index.is_empty() {
        parts.push(skill_index);
    }

    for file in &prompt_files.append {
        parts.push(file.content.trim().to_string());
    }
    if let Some(extra) = args
        .append_system_prompt
        .as_deref()
        .filter(|extra| !extra.trim().is_empty())
    {
        parts.push(extra.trim().to_string());
    }
    if mode == PermissionMode::Plan {
        parts.push(
            "Plan mode is on: investigate with read-only tools only, do not modify \
             anything, and finish with a concrete step-by-step plan for the user \
             to approve."
                .to_string(),
        );
    }

    (parts.join("\n\n"), context_paths)
}

/// Where the session stands: the directory it was started in, and the
/// git root above it. Without this a model reads its own build output
/// as the project and answers "I am in target/debug" instead of
/// looking at the source tree.
fn working_directory_section(cwd: &Path) -> String {
    let mut lines = vec![format!("Current working directory: {}", cwd.display())];
    let root = git_out(cwd, &["rev-parse", "--show-toplevel"]);
    if root.is_empty() {
        return lines.join("\n");
    }
    lines.push(format!("Git root: {root}"));
    if is_build_dir(cwd) {
        lines.push(
            "This directory is build output, not the project: the project root is the git \
             root above, so list that directory instead of treating this one as the \
             source tree."
                .to_string(),
        );
    }
    lines.join("\n")
}

/// Whether `cwd` is a `target/debug` or `target/release` directory, or
/// sits below one.
fn is_build_dir(cwd: &Path) -> bool {
    let parts: Vec<String> = cwd
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .map(str::to_ascii_lowercase)
        .collect();
    parts
        .windows(2)
        .any(|pair| pair[0] == "target" && (pair[1] == "debug" || pair[1] == "release"))
}

// ---------------------------------------------------------------------
// Permission modes and the approval callback
// ---------------------------------------------------------------------

/// Workspace root for accept-edits: the git root containing `cwd`,
/// else `cwd` itself.
fn workspace_root(cwd: &Path) -> PathBuf {
    let mut dir = cwd;
    loop {
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        match dir.parent() {
            Some(parent) => dir = parent,
            None => return cwd.to_path_buf(),
        }
    }
}

/// Build the gate in its native mode API: session mode, workspace
/// root, config rules, and whether anybody can answer an ask
/// (interactive, or print mode with --yes). With no approver, an
/// ask becomes a deny whose reason names what would allow it.
///
/// `tool_call` hooks are wired separately through the agent's
/// pre-tool hook point (see `make_pre_tool_hook`), so they also
/// fire for calls the gate allows outright.
fn build_gate(
    mode: PermissionMode,
    yes: bool,
    interactive: bool,
    cwd: &Path,
    cfg: &AivoraConfig,
) -> Result<Gate> {
    let mut gate = Gate::default();
    gate.set_mode(mode.to_gate());
    // The gate resolves paths against the session cwd, never the process
    // cwd, so a resumed session in another directory is judged correctly.
    gate.set_cwd(cwd.to_path_buf());
    gate.set_workspace_root(Some(workspace_root(cwd)));
    gate.set_approver_available(interactive || yes);
    gate.add_rule_map(&cfg.permissions.rules)
        .map_err(|e| exit_error(2, format!("config permissions.rules: {e}")))?;
    Ok(gate)
}

/// Where gate decisions are appended as JSONL, one record per tool call.
///
/// It sits beside this workspace's events, in the state directory and out of the
/// repository: a decision record names the tool, its arguments and the reason, so
/// it is Aivora's own account of the session rather than the project's content.
/// `aivora_config` owns the rule; this function is only the call the binary makes.
fn audit_log_path(cwd: &Path) -> PathBuf {
    aivora_config::audit_log_path(cwd)
}

/// The tool set a run offers: the flag, else the config key, else the full
/// surface.
///
/// A word neither of them may be is a usage error rather than a fallback: a run
/// that asked for `core` and silently got `full` would produce numbers that look
/// like a comparison and are not one.
fn resolve_tool_set(
    flag: Option<&str>,
    config: Option<&str>,
    headless: bool,
) -> Result<aivora_tools::ToolSet> {
    match flag.or(config) {
        // A `--print` run is one request and no conversation, so the schema of
        // every tool is paid for in that one request: the tools a headless run
        // cannot use are pure cost there. The reduced set is the default for
        // that mode and only that mode — an interactive session keeps the whole
        // surface.
        None => Ok(if headless {
            aivora_tools::ToolSet::Core
        } else {
            aivora_tools::ToolSet::Full
        }),
        Some(word) => aivora_tools::ToolSet::parse(word).ok_or_else(|| {
            exit_error(
                2,
                format!(
                    "unknown tool set {word:?}: use \"full\" (every tool) or \"core\" \
                     (reading, editing and searching only)"
                ),
            )
        }),
    }
}

/// The context window this run is sized against, and where it came from.
///
/// The tiers, in order: `--context-window` / `AIVORA_CONTEXT_WINDOW`, then the
/// config's `context_window`, then a window the selected profile actually
/// declares, then the endpoint's `/models` listing, then the built-in table, then
/// the assumed window. The first three are the user speaking and all of them win;
/// only when none of them says anything is the endpoint asked, which costs a
/// request and a wait, so it is skipped when the answer is already known.
async fn resolve_context_window(
    args: &Args,
    cfg: &AivoraConfig,
    profile: Option<&aivora_config::ProviderProfile>,
    base_url: &str,
    api_key: &str,
    model: &str,
) -> (u32, aivora_provider::WindowSource) {
    let user = args
        .context_window
        .or(cfg.context_window)
        .or(profile.and_then(|p| p.context_limit))
        .filter(|window| *window > 0);
    let reported = match user {
        // The user's value wins over the listing, so the listing is not asked
        // for: a request nobody needs is a request that can only go wrong.
        Some(_) => None,
        None => aivora_provider::model_context_window(base_url, api_key, model).await,
    };
    aivora_provider::resolve_context_window(model, user, reported)
}

/// The `tool_call` hooks as the agent's pre-tool hook: runs for
/// every validated call, after the blocklist/deny rules and
/// before grants/mode/approver. A hook block vetoes the call; a
/// hook allow is only "no objection". appendContext is queued
/// for the next user turn.
fn make_pre_tool_hook(
    hooks: Vec<Hook>,
    session: String,
    cwd: PathBuf,
    pending_hook_context: Arc<Mutex<Vec<String>>>,
) -> impl FnMut(&str, &serde_json::Value, &std::sync::atomic::AtomicBool) -> PreToolVerdict {
    move |tool: &str,
          arguments: &serde_json::Value,
          cancel: &std::sync::atomic::AtomicBool|
          -> PreToolVerdict {
        let event = serde_json::json!({
            "event": "tool_call",
            "tool": tool,
            "arguments": arguments,
            "session_id": session,
            "project_dir": cwd.to_string_lossy(),
        });
        let outcome = run_hooks_cancellable(
            &hooks,
            HookEventKind::ToolCall,
            &event,
            &session,
            &cwd,
            Some(cancel),
        );
        for warning in &outcome.warnings {
            eprintln!("warning: {warning}");
        }
        for context in outcome.append_context {
            eprintln!("hook context: {context}");
            pending_hook_context.lock().unwrap().push(context);
        }
        match outcome.blocked {
            Some(reason) => {
                eprintln!("hook: {tool} blocked: {reason}");
                PreToolVerdict::Block(reason)
            }
            None => PreToolVerdict::Allow,
        }
    }
}

/// The approval callback handed to the agent; the gate calls it
/// only for ask verdicts. Read-only/plan modes refuse, `--yes`
/// approves, otherwise the user is prompted y/N/a. `a` becomes a
/// session grant for the tool's group in the agent. (`tool_call`
/// hooks already ran earlier, in the pre-tool hook point.)
/// The terminal approver: a gate ask is printed and answered on stdin.
/// It runs on a blocking thread, so the turn keeps running — and stays
/// cancellable — while the prompt is on screen.
fn stdin_approver() -> Approver {
    Arc::new(|tool: &str, arguments: &str| {
        eprint!("gate: allow {tool} {arguments} ? [y/N/a=always] ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return ApprovalOutcome::Deny;
        }
        match line.trim().to_lowercase().as_str() {
            "y" | "yes" => ApprovalOutcome::Once,
            "a" | "always" => ApprovalOutcome::Always,
            _ => ApprovalOutcome::Deny,
        }
    })
}

// ---------------------------------------------------------------------
// Turn running, event recording, print-mode contract
// ---------------------------------------------------------------------

/// How many times one headless run is nudged on. Two: enough to pick up a turn
/// that stopped to ask and the one after it that stopped without checking, not
/// enough to keep a model in a loop it cannot leave.
const MAX_CONTINUE_NUDGES: usize = 2;

/// What a nudged turn is started with: one user message, in the run's own
/// language, saying what a turn that stopped short forgot.
const CONTINUE_NUDGE: &str =
    "Continue: this run is headless, so nothing you write will be answered. \
    Take the open decision yourself, keep going, and finish the task. If you changed files, run \
    the command that proves they work and report what it actually printed. Stop only when the \
    task is done or every reasonable approach has been tried, and say what you tried.";

/// What one turn left behind, as far as the continue nudge cares: its final
/// text, the tool calls it made in call order with what each answered, and
/// whether the request that started the run asked for a check.
#[derive(Debug, Default, Clone)]
struct TurnSignals {
    text: String,
    calls: Vec<CallRecord>,
    /// The request the *run* was started with, not the nudge that may have
    /// replaced it: a nudge says "run the command that proves it works", and
    /// reading that back would make every turn look like it asked for a check.
    asked_for_verification: bool,
}

/// One tool call of the turn, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CallRecord {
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
    fn observe(&mut self, event: &Event) {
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
    fn asks_or_gives_up(&self) -> bool {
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
    fn last_command_failed(&self) -> bool {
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
    fn last_write_failed(&self) -> bool {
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
    fn wrote_without_verifying(&self) -> bool {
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
    fn needs_another_turn(&self) -> Option<&'static str> {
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
struct ContinueNudge {
    used: usize,
    reason: Option<&'static str>,
}

impl ContinueNudge {
    fn new() -> Self {
        Self::default()
    }

    /// The message for the next turn, or `None` when this run is done.
    ///
    /// Only a completed turn is worth continuing; the caller checks that before
    /// asking, so a failure or a cancel never spends a nudge.
    fn next_message(&mut self, signals: &TurnSignals) -> Option<&'static str> {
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
    fn reason(&self) -> &'static str {
        self.reason.unwrap_or("")
    }

    /// How many nudges this run has spent.
    fn used(&self) -> usize {
        self.used
    }
}

/// Per-turn tallies gathered from protocol events, for the print-mode
/// result object and the empty-response rule.
/// Answers one gate ask. Runs on a blocking thread, so it may read
/// stdin or wait on a UI reply without stalling the turn.
type Approver = Arc<dyn Fn(&str, &str) -> ApprovalOutcome + Send + Sync>;

#[derive(Default)]
struct TurnStats {
    input_tokens: u64,
    output_tokens: u64,
    /// Assistant text already rendered live from message chunks, so
    /// the surface must not print the final text again.
    streamed_text: bool,
    /// Tool results observed this turn, for the empty-response rule.
    tool_results: usize,
}

/// Drive one turn for any surface.
///
/// Rendering happens on this task through `on_event`; an approval ask is
/// answered on a blocking thread so Ctrl+C still reaches the turn while
/// the prompt is on screen. Events are read from the backend's stream,
/// which is subscribed before `prompt` so nothing is missed.
async fn drive_turn(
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
fn print_result(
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

// ---------------------------------------------------------------------
// REPL
// ---------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn run_repl(
    backend: Arc<InProcessBackend>,
    stats: &Arc<Mutex<TurnStats>>,
    skills: &[Skill],
    session: &str,
    cwd: &Path,
    mode: PermissionMode,
    yes: bool,
    pending_hook_context: &Arc<Mutex<Vec<String>>>,
) -> Result<u8> {
    println!(
        "aivora-code {} — model: {} — session: {} — mode: {}",
        VERSION,
        backend.model().unwrap_or_default(),
        session,
        mode.as_str()
    );
    println!("Type a task, /help for commands, /quit to exit.");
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
                println!("unknown command /{command} — try /help");
                continue;
            }
            match command {
                "help" => {
                    println!("{}", aivora_tui::commands::help());
                    println!("Type a task, or /quit to exit.");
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
                        Ok(rows) if rows.is_empty() => println!("no sessions in this directory"),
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
                "skills" => {
                    if skills.is_empty() {
                        println!("no skills discovered");
                    }
                    for skill in skills {
                        println!(
                            "- {}{}: {} ({})",
                            skill.name,
                            if skill.enabled() { "" } else { " (disabled)" },
                            skill.description,
                            skill.path.display()
                        );
                    }
                }
                "compact" => match backend.compact_now().await {
                    Ok(report) => println!("{report}"),
                    Err(error) => println!("compaction: {error}"),
                },
                other => println!("unknown command /{other} — try /help"),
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
                    }
                    Event::MessageChunk { text, .. } => {
                        if !text.is_empty() {
                            stats_emit.lock().unwrap().streamed_text = true;
                            print!("{text}");
                            let _ = std::io::stdout().flush();
                        }
                    }
                    Event::ToolResult { .. } => {
                        stats_emit.lock().unwrap().tool_results += 1;
                    }
                    Event::AssistantMessage { text } => {
                        *text_emit.lock().unwrap() = text.clone();
                    }
                    _ => {}
                },
            )
            .await;
            let final_text = text.lock().unwrap().clone();
            (outcome, final_text)
        };
        match outcome {
            (Ok(TurnOutcome::Cancelled), _) => {
                eprintln!("cancelled");
                return Ok(130);
            }
            (Ok(outcome), final_text) => {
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
            }
            (Err(e), _) => {
                if stats.lock().unwrap().streamed_text {
                    println!();
                }
                eprintln!("error: {e}");
            }
        }
    }
    Ok(0)
}

// ---------------------------------------------------------------------
// TUI surface: same agent, same gate, events over channels.
// ---------------------------------------------------------------------

fn forward_ui_event(tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>, event: &Event) {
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

fn git_out(cwd: &Path, args: &[&str]) -> String {
    std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn header_info(
    agent: &Agent,
    cwd: &Path,
    mode: PermissionMode,
    session: &str,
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
        mode: mode.as_str().to_string(),
        cwd: cwd.display().to_string(),
        worktree,
        branch,
        issue_pr: pr.or(issue).unwrap_or_default(),
        session: session.to_string(),
    }
}

/// A slash command typed while a turn runs is held, not run: the agent is
/// busy with the turn, and answering the command must not clear the TUI's busy
/// state, which belongs to that turn.
fn slash_while_busy(command: &str) -> String {
    let name = command.split_whitespace().next().unwrap_or("").to_string();
    format!(
        "/{name}: lượt đang chạy nên lệnh chưa chạy được. Gõ chữ thường để chèn vào lượt, hoặc đợi lượt xong."
    )
}

/// The slash commands the REPL answers, by name.
///
/// The list a reader sees lives in `aivora_tui::commands` so the banner and
/// both help pages cannot drift apart; these constants name the match arms that
/// answer them, and `every_advertised_command_has_a_handler_in_both_surfaces`
/// keeps the two in step.
const REPL_COMMANDS: &[&str] = &[
    "help", "model", "sessions", "skills", "compact", "quit", "exit",
];

/// The same for the TUI. `quit` and `exit` are answered by the widget itself —
/// it closes the screen on them — which still counts as handled here.
const TUI_COMMANDS: &[&str] = &[
    "help", "model", "sessions", "skills", "compact", "quit", "exit",
];

/// Report a finished turn on the surface: the cancellation, the failure, or the
/// answer when it never streamed.
fn report_turn(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    stats: &Arc<Mutex<TurnStats>>,
    finished: Result<
        (Result<TurnOutcome, aivora_backend::BackendError>, String),
        tokio::task::JoinError,
    >,
) {
    let (outcome, final_text) = match finished {
        Ok(pair) => pair,
        Err(join) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Line(format!(
                "error: turn task failed: {join}"
            )));
            return;
        }
    };
    match outcome {
        Ok(TurnOutcome::Cancelled) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Line("cancelled".into()));
        }
        Ok(TurnOutcome::Failed(info)) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Line(format!(
                "error: {}",
                info.message
            )));
        }
        Ok(_) => {
            if !stats.lock().unwrap().streamed_text && !final_text.trim().is_empty() {
                let _ = event_tx.send(aivora_tui::UiEvent::Assistant(final_text));
            }
        }
        Err(e) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Line(format!("error: {e}")));
        }
    }
}

/// The palette's entries: every command this build answers, then every skill
/// discovery found.
///
/// The commands come from `aivora_tui::commands::COMMANDS`, the same list
/// `/help` renders and both surfaces are tested against, so the popup cannot
/// advertise a command no arm answers. A skill under the working directory is
/// labelled `project`; one found elsewhere is the reader's own, `user`.
fn palette_items(skills: &[Skill], cwd: &Path) -> Vec<aivora_tui::palette::Item> {
    let mut items: Vec<aivora_tui::palette::Item> = aivora_tui::commands::COMMANDS
        .iter()
        .map(aivora_tui::palette::Item::command)
        .collect();
    for skill in skills {
        items.push(aivora_tui::palette::Item::skill(
            &skill.name,
            skill_source(&skill.path, cwd),
            &skill.description,
        ));
    }
    items
}

/// Whether a skill file belongs to the reader or to the project.
///
/// Discovery tries the two personal roots first and the two project roots
/// after, so the question is answered by the same list that found the file: a
/// project that happens to live under the home directory must not have its
/// skills relabelled as the reader's own.
fn skill_source(path: &Path, cwd: &Path) -> aivora_tui::palette::Source {
    let roots = aivora_config::skill_dirs(cwd);
    let personal = roots.len().saturating_sub(2);
    if roots
        .iter()
        .take(personal)
        .any(|root| path.starts_with(root))
    {
        aivora_tui::palette::Source::User
    } else {
        aivora_tui::palette::Source::Project
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_tui(
    backend: Arc<InProcessBackend>,
    stats: &Arc<Mutex<TurnStats>>,
    skills: &[Skill],
    session: &str,
    cwd: &Path,
    yes: bool,
    pending_hook_context: &Arc<Mutex<Vec<String>>>,
    header: aivora_tui::HeaderInfo,
) -> Result<u8> {
    let (input_tx, input_rx) = std::sync::mpsc::channel::<String>();
    let (event_tx, event_rx) = std::sync::mpsc::channel::<aivora_tui::UiEvent>();
    let (cancel_tx, cancel_rx) = std::sync::mpsc::channel::<()>();
    let commands = palette_items(skills, cwd);
    let ui = std::thread::spawn(move || {
        aivora_tui::run(header, input_tx, event_rx, cancel_tx, commands)
    });
    // Ctrl+C in the app asks the backend to stop the running turn; the
    // app only exits on Ctrl+C when no turn is running.
    let cancel_backend = backend.clone();
    let cancel_session = session.to_string();
    let canceller = tokio::task::spawn_blocking(move || {
        while cancel_rx.recv().is_ok() {
            cancel_backend.cancel(&cancel_session);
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
    let mut running: Option<
        tokio::task::JoinHandle<(Result<TurnOutcome, aivora_backend::BackendError>, String)>,
    > = None;

    loop {
        // Wait for the next line, or for the running turn to finish, whichever
        // comes first: that is what lets a message reach a turn in progress.
        let mut still_running = None;
        let line = match running.take() {
            Some(mut handle) => {
                tokio::select! {
                    line = line_rx.recv() => {
                        still_running = Some(handle);
                        line
                    }
                    finished = &mut handle => {
                        report_turn(&event_tx, stats, finished);
                        let _ = event_tx.send(aivora_tui::UiEvent::TurnDone);
                        continue;
                    }
                }
            }
            None => line_rx.recv().await,
        };
        running = still_running;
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
                let _ = event_tx.send(aivora_tui::UiEvent::Line(slash_while_busy(command)));
            } else {
                match backend.steer(session, input.clone()) {
                    Ok(()) => {
                        let _ = event_tx.send(aivora_tui::UiEvent::Line(format!(
                            "↳ đã chèn vào lượt đang chạy: {input}"
                        )));
                    }
                    Err(e) => {
                        let _ = event_tx
                            .send(aivora_tui::UiEvent::Line(format!("không chèn được: {e}")));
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
                let line = format!("unknown command /{command} — try /help");
                let _ = event_tx.send(aivora_tui::UiEvent::Line(line));
                let _ = event_tx.send(aivora_tui::UiEvent::TurnDone);
                continue;
            }
            let line = match command {
                // The command list comes from one place, so the banner and
                // both help pages cannot drift apart. The footer carries state
                // only, so the keys live here.
                "help" => [
                    aivora_tui::commands::help(),
                    "phím: Enter gửi · Ctrl+C dừng lượt (lần nữa để thoát) · Esc thoát".to_string(),
                    "cuộn: PgUp/PgDn · Ctrl+U/Ctrl+D · Shift+↑/↓ · Home đầu · End cuối".to_string(),
                    "nhóm / từng mục: bấm dòng ▸/▾ để mở/gập · Ctrl+E mở/gập tất cả".to_string(),
                    "chuột: con lăn 3 dòng · kéo để bôi đen rồi copy tự động · Shift+kéo: chọn của terminal".to_string(),
                ]
                .join(&'\n'.to_string()),
                "model" => {
                    if arg.is_empty() {
                        match backend.model() {
                            Some(model) => format!("model: {model}"),
                            None => "model: (a turn is running)".to_string(),
                        }
                    } else {
                        backend.set_model(arg);
                        format!("model: {arg}")
                    }
                }
                "skills" => skills
                    .iter()
                    .map(|s| format!("- {}: {}", s.name, s.description))
                    .collect::<Vec<_>>()
                    .join("\n"),
                "sessions" => {
                    let store = backend.store();
                    let store = store.lock().unwrap();
                    match list_sessions(&store, Some(cwd), 20) {
                        Ok(rows) => rows
                            .iter()
                            .map(|r| format!("{} {}", r.id, r.display_title()))
                            .collect::<Vec<_>>()
                            .join("\n"),
                        Err(e) => format!("error: {e:#}"),
                    }
                }
                "compact" => match backend.compact_now().await {
                    Ok(report) => report,
                    Err(error) => format!("compaction: {error}"),
                },
                other => format!("unknown command /{other} — try /help"),
            };
            for part in line.lines() {
                let _ = event_tx.send(aivora_tui::UiEvent::Line(part.to_string()));
            }
            let _ = event_tx.send(aivora_tui::UiEvent::TurnDone);
            continue;
        }
        // Idle: start the turn in its own task, so input keeps arriving while
        // it runs. `running` is what the top of the loop selects on.
        let queued: Vec<String> = pending_hook_context.lock().unwrap().drain(..).collect();
        let prompt = if queued.is_empty() {
            input.clone()
        } else {
            format!("[hook context]\n{}\n\n{}", queued.join("\n"), input)
        };
        *stats.lock().unwrap() = TurnStats::default();
        let text = Arc::new(Mutex::new(String::new()));
        let text_emit = text.clone();
        let text_done = text.clone();
        let stats_emit = stats.clone();
        let ui_tx = event_tx.clone();
        let backend_turn = backend.clone();
        let ask_turn = ask.clone();
        let session_turn = session.to_string();
        running = Some(tokio::spawn(async move {
            let outcome = drive_turn(
                backend_turn,
                &session_turn,
                prompt,
                yes,
                ask_turn,
                move |envelope| {
                    match &envelope.event {
                        Event::Usage { usage } => {
                            let mut s = stats_emit.lock().unwrap();
                            s.input_tokens += usage.input_tokens;
                            s.output_tokens += usage.output_tokens;
                        }
                        Event::MessageChunk { text, .. } if !text.is_empty() => {
                            stats_emit.lock().unwrap().streamed_text = true;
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
                },
            )
            .await;
            let final_text = text_done.lock().unwrap().clone();
            (outcome, final_text)
        }));
    }

    drop(event_tx);
    // The pump ends when the UI drops its sender; letting it finish keeps the
    // blocking channel from outliving the thread that reads it.
    let _ = pump.await;
    let joined = ui.join();
    let _ = canceller.await;
    match joined {
        Ok(Ok(())) => Ok(0),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(anyhow::anyhow!("tui thread panicked")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

    /// A lap names its step and both numbers, so two runs of the same command
    /// can be compared line by line.
    #[test]
    fn a_startup_lap_names_its_step_and_both_numbers() {
        // Given a trace that started a moment ago and a step that took 2 ms.
        let mut trace = StartupTrace::new();
        let started = trace.start;
        let now = started + std::time::Duration::from_millis(2);

        // When the lap is rendered.
        let line = trace.line("skills discovered", now);

        // Then it carries the step, the step's own time and the running total,
        // in the same shape for every lap.
        assert!(line.starts_with("debug: startup "), "{line}");
        assert!(line.contains("2.00 ms"), "{line}");
        assert!(line.contains("(total "), "{line}");
        assert!(line.ends_with(" skills discovered"), "{line}");

        // And a lap that is taken resets the step clock, so the next line
        // measures only what came after this one.
        trace.enabled = false;
        trace.lap("quiet");
        assert!(trace.at >= started);
    }

    /// Every advertised command reaches the popup, and a skill carries the
    /// label of the directory it was found under.
    #[test]
    fn the_palette_lists_every_command_and_labels_each_skill() {
        let cwd = std::path::Path::new("/tmp/aivora-project");
        // The paths come from the same roots discovery walks, so the test
        // exercises the label the real run would give them.
        let roots = aivora_config::skill_dirs(cwd);
        let personal = roots.len().saturating_sub(2);
        let skills = vec![
            Skill {
                name: "rust-review".into(),
                description: "review a diff".into(),
                path: roots[personal].join("rust-review/SKILL.md"),
                disable_model_invocation: false,
            },
            Skill {
                name: "commit".into(),
                description: "write a commit".into(),
                path: roots[0].join("commit/SKILL.md"),
                disable_model_invocation: false,
            },
        ];

        let items = palette_items(&skills, cwd);

        for command in aivora_tui::commands::COMMANDS {
            assert!(
                items.iter().any(|item| item.name == command.name
                    && item.source == aivora_tui::palette::Source::Builtin),
                "{} is advertised but not listed",
                command.name
            );
        }
        let project = items
            .iter()
            .find(|item| item.name == "rust-review")
            .expect("the project skill is listed");
        assert_eq!(project.source, aivora_tui::palette::Source::Project);
        assert_eq!(project.summary, "review a diff");
        let user = items
            .iter()
            .find(|item| item.name == "commit")
            .expect("the user skill is listed");
        assert_eq!(user.source, aivora_tui::palette::Source::User);
    }

    /// A slash command typed during a turn is held with a reason, not run: the
    /// agent is busy, and the TUI's busy state belongs to the running turn.
    #[test]
    fn a_slash_command_waits_while_a_turn_runs() {
        let line = slash_while_busy("model agnes-3.0-flash");
        assert!(line.starts_with("/model:"), "{line}");
        assert!(line.contains("lượt đang chạy"), "{line}");
        assert!(
            line.contains("chèn vào lượt"),
            "it says how to reach the turn instead: {line}"
        );
    }

    /// Both surfaces answer every command the shared list advertises. The list
    /// is one source (`aivora_tui::commands`), so this is what keeps the two
    /// matches — and the banner — in step with it.
    #[test]
    fn every_advertised_command_has_a_handler_in_both_surfaces() {
        for command in aivora_tui::commands::COMMANDS {
            assert!(
                REPL_COMMANDS.contains(&command.name),
                "the REPL has no arm for /{}",
                command.name
            );
            assert!(
                TUI_COMMANDS.contains(&command.name),
                "the TUI has no arm for /{}",
                command.name
            );
        }
        // And nothing is handled that the list does not advertise, so a command
        // cannot exist while the banner hides it.
        for name in REPL_COMMANDS.iter().chain(TUI_COMMANDS.iter()) {
            assert!(
                aivora_tui::commands::is_known(name),
                "/{name} is handled but never advertised"
            );
        }
    }

    /// A throwaway directory under the system temp dir, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("aivora-prompt-{tag}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        /// Make this directory a repo root. `false` when git is not
        /// installed, so the caller can skip what needs one.
        fn git_init(&self) -> bool {
            std::process::Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&self.0)
                .output()
                .map(|out| out.status.success())
                .unwrap_or(false)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn prompt_at(cwd: &Path) -> String {
        let args = Args::parse_from(["aivora", "--no-context-files"]);
        build_system_prompt(&args, cwd, &[], PermissionMode::Ask, false).0
    }

    /// The same prompt for a run nobody can answer, and for a batch run's own
    /// arguments: the rules only appear when the caller asks for them.
    fn headless_prompt_at(cwd: &Path, args: &Args) -> String {
        build_system_prompt(args, cwd, &[], PermissionMode::Ask, true).0
    }

    /// The model is told the directory it stands in, and the git root
    /// `git` itself reports above it.
    #[test]
    fn the_prompt_names_the_directory_it_stands_in() {
        let dir = TempDir::new("cwd");
        let in_git = dir.git_init();

        let prompt = prompt_at(&dir.0);
        assert!(
            prompt.contains(&format!("Current working directory: {}", dir.0.display())),
            "the prompt must name the cwd: {prompt}"
        );
        if in_git {
            let root = git_out(&dir.0, &["rev-parse", "--show-toplevel"]);
            assert!(!root.is_empty(), "git init but no root reported");
            assert!(
                prompt.contains(&format!("Git root: {root}")),
                "the prompt must name the root git reports: {prompt}"
            );
            // A source checkout is not build output: no nudge to look elsewhere.
            assert!(!prompt.contains("build output"), "{prompt}");
        }
    }

    /// Started from `target/debug`, the model is told that is build output
    /// and that the project root is up at the git root.
    #[test]
    fn a_build_directory_is_pointed_at_the_git_root() {
        let dir = TempDir::new("build");
        let build = dir.0.join("target").join("debug");
        std::fs::create_dir_all(&build).expect("build dir");
        let in_git = dir.git_init();

        let prompt = prompt_at(&build);
        assert!(prompt.contains("Current working directory:"), "{prompt}");
        if in_git {
            let root = git_out(&build, &["rev-parse", "--show-toplevel"]);
            assert!(!root.is_empty());
            assert!(
                prompt.contains(&format!("Git root: {root}")),
                "the build dir still reports the project root: {prompt}"
            );
            assert!(
                prompt.contains("build output"),
                "a build dir must say so: {prompt}"
            );
        }
    }

    /// Outside a repository there is no root to name, so none is invented.
    #[test]
    fn a_directory_outside_git_gets_no_invented_root() {
        let dir = TempDir::new("nogit");
        if !git_out(&dir.0, &["rev-parse", "--show-toplevel"]).is_empty() {
            // The system temp dir sits inside a repo here; nothing to assert.
            return;
        }

        let prompt = prompt_at(&dir.0);
        assert!(prompt.contains("Current working directory:"), "{prompt}");
        assert!(
            !prompt.contains("Git root:"),
            "no git root may be made up: {prompt}"
        );
        assert!(!prompt.contains("build output"), "{prompt}");
    }

    /// A turn that ran out of rounds leaves a note, so its last words do not
    /// pass for a finished answer.
    #[test]
    fn a_round_capped_turn_says_so() {
        // The agent says `max_rounds`; the canonical spelling of the same
        // reason must not slip through as a normal finish.
        for stop in ["max_rounds", "max_turn_requests"] {
            let (tx, rx) = mpsc::channel();
            forward_ui_event(
                &tx,
                &Event::TurnEnded {
                    turn: 1,
                    stop: stop.into(),
                },
            );
            match rx.try_recv() {
                Ok(aivora_tui::UiEvent::Line(text)) => assert_eq!(text, MAX_ROUNDS_NOTE),
                Ok(_) => panic!("a capped turn must leave a line, not another event"),
                Err(e) => panic!("a capped turn must leave a note: {e}"),
            }
        }
    }

    /// Every other stop is a normal finish: no note, nothing said.
    #[test]
    fn a_finished_turn_leaves_no_note() {
        let (tx, rx) = mpsc::channel();
        for stop in ["end_turn", "cancelled", "max_tokens", "refusal"] {
            forward_ui_event(
                &tx,
                &Event::TurnEnded {
                    turn: 1,
                    stop: stop.into(),
                },
            );
        }
        assert!(
            rx.try_recv().is_err(),
            "only max_rounds earns a note, and {rx:?} says otherwise"
        );
    }

    // -----------------------------------------------------------------
    // Headless prompt (issue #15, item 1)
    // -----------------------------------------------------------------

    /// `--print` gets the headless rules, whatever the terminal says; a REPL on
    /// a terminal does not; a REPL reading a pipe does.
    #[test]
    fn only_a_deaf_run_is_headless() {
        let print = Args::parse_from(["aivora", "--print", "go"]);
        assert!(
            is_headless(print.print.as_deref(), true),
            "--print has nobody to answer it, terminal or not"
        );
        let repl = Args::parse_from(["aivora"]);
        assert!(
            !is_headless(repl.print.as_deref(), true),
            "a REPL on a terminal is interactive"
        );
        assert!(
            is_headless(repl.print.as_deref(), false),
            "a REPL reading a pipe is as deaf as --print"
        );
    }

    /// The rules reach a `--print` run's system prompt and leave the interactive
    /// prompt exactly as it was — byte for byte, not just in spirit.
    #[test]
    fn a_print_run_gets_the_headless_rules_and_the_repl_does_not() {
        // The tag must not spell the marker: the prompt names its directory.
        let dir = TempDir::new("batch");
        let print = Args::parse_from(["aivora", "--no-context-files", "--print", "go"]);
        let repl = Args::parse_from(["aivora", "--no-context-files"]);

        let interactive = prompt_at(&dir.0);
        let headless = headless_prompt_at(&dir.0, &print);

        assert!(
            !interactive.contains("Do not ask the user"),
            "the interactive prompt says nothing it did not before: {interactive}"
        );
        assert!(
            !interactive.contains(HEADLESS_SYSTEM_PROMPT),
            "not one line of the rules reaches a REPL: {interactive}"
        );
        assert!(
            headless.contains(HEADLESS_SYSTEM_PROMPT),
            "the rules are in the prompt: {headless}"
        );
        // The rules are the only difference: drop them and the two prompts are
        // the same string, so nothing else shifted around them.
        let stripped = headless.replace(&format!("\n\n{HEADLESS_SYSTEM_PROMPT}"), "");
        assert_eq!(
            stripped, interactive,
            "the headless prompt is the interactive one plus the rules"
        );
        // The REPL's own arguments get no rules even when the helper is told
        // this is a headless run: the decision is the caller's, and the REPL
        // asks for `false`.
        assert!(
            !build_system_prompt(&repl, &dir.0, &[], PermissionMode::Ask, false)
                .0
                .contains(HEADLESS_SYSTEM_PROMPT)
        );
    }

    /// Every rule a headless run needs is in there, including the early draft
    /// and the final file check (issue #15, item 3).
    #[test]
    fn the_headless_rules_say_what_a_deaf_run_needs() {
        let required = [
            // Nobody answers.
            "Do not ask the user anything",
            // Constraints before polish.
            "Satisfy what the task states first",
            // Impossible is a last resort, with the attempts named.
            "Report something as impossible only after",
            // A check is only a check when it ran.
            "Never claim a check passed unless you ran it",
            // Two identical failures means change approach.
            "After two identical failures",
            // No heredocs.
            "Prefer edit_file",
            // A draft as soon as something runs.
            "write a draft into it as soon as something runs",
            // Every required file exists before stopping.
            "check that every required file exists",
        ];
        for phrase in required {
            assert!(
                HEADLESS_SYSTEM_PROMPT.contains(phrase),
                "the headless rules must say {phrase:?}"
            );
        }
    }

    /// The wording is only useful if the prompt it lands in keeps the model from
    /// stopping to ask, so the block says how a finished run reports a check it
    /// did not run.
    #[test]
    fn the_headless_rules_say_how_to_report_a_skipped_check() {
        assert!(HEADLESS_SYSTEM_PROMPT.contains("not run"));
        assert!(HEADLESS_SYSTEM_PROMPT.contains("heredoc"));
    }

    // -----------------------------------------------------------------
    // Continue nudge (issue #15, item 2)
    // -----------------------------------------------------------------

    /// The event one tool call produces.
    fn called(name: &str) -> Event {
        Event::ToolCall {
            id: format!("{name}-call"),
            name: name.to_string(),
            arguments: serde_json::json!({}),
        }
    }

    /// The answer to [`called`]: whether the tool reported success, and the text
    /// the model reads.
    fn answered(name: &str, ok: bool, output: &str) -> Event {
        Event::ToolResult {
            id: format!("{name}-call"),
            name: name.to_string(),
            ok,
            output: output.to_string(),
        }
    }

    /// A command's result, in the shape the `shell` tool writes it.
    fn ran(code: i32) -> Event {
        answered("shell", code == 0, &format!("output\n[exit {code}]"))
    }

    /// A final answer, as the last event of a turn.
    fn said(text: &str) -> Event {
        Event::AssistantMessage {
            text: text.to_string(),
        }
    }

    /// What one turn left behind: its events in order, and whether the request
    /// the run started with asked for a check.
    fn signals(prompt: &str, events: &[Event]) -> TurnSignals {
        let mut signals = TurnSignals {
            asked_for_verification: asks_for_verification(prompt),
            ..TurnSignals::default()
        };
        for event in events {
            signals.observe(event);
        }
        signals
    }

    /// Reason one: the turn asked the user something, or said it cannot go on,
    /// or handed the decision back in the words of a policy it will not set.
    #[test]
    fn a_turn_that_asks_or_gives_up_is_nudged_on() {
        let mut nudge = ContinueNudge::new();
        let asked = signals(
            "go",
            &[said(
                "Which crate should I change, and shall I update the docs?",
            )],
        );
        assert_eq!(nudge.next_message(&asked), Some(CONTINUE_NUDGE));
        assert!(
            nudge.reason().contains("asked the user"),
            "{}",
            nudge.reason()
        );

        for text in [
            "I cannot proceed without the schema dump.",
            "Applying that rule requires your approval.",
            "This needs your decision before I go on.",
            "Rewriting the module is a policy change.",
            "The next step is up to you.",
            "Waiting for your answer on the layout.",
        ] {
            let mut nudge = ContinueNudge::new();
            let turn = signals("go", &[said(text)]);
            assert_eq!(nudge.next_message(&turn), Some(CONTINUE_NUDGE), "{text}");
        }
    }

    /// A question mark inside a fence is prose, not a question to the user: only
    /// the end of the answer counts, plus the plain give-up phrasings.
    #[test]
    fn a_question_mark_mid_answer_is_not_a_question_to_the_user() {
        let finished = signals(
            "rename it",
            &[
                called("shell"),
                ran(0),
                said("Renamed `is_ok?` to `is_ok` and the tests pass."),
            ],
        );
        assert!(
            ContinueNudge::new().next_message(&finished).is_none(),
            "nothing was asked and nothing failed"
        );
    }

    /// The turn this package is about: a `write`/`edit` that worked, then a plain
    /// "done". Nothing is open, so the run ends here and the turn costs the two
    /// requests it already spent. The old rule spent a third on every one of these.
    #[test]
    fn a_plain_write_and_a_done_answer_is_not_nudged_on() {
        let turn = signals(
            "add a section to README.md",
            &[
                called("read_file"),
                answered("read_file", true, "the file"),
                called("edit_file"),
                answered("edit_file", true, "edited README.md"),
                said("DONE: the section is there."),
            ],
        );
        assert!(
            ContinueNudge::new().next_message(&turn).is_none(),
            "a finished turn is not a stalled one"
        );
    }

    /// Reason two: the last command of the turn exited non-zero, or ran out of
    /// time and is still running, and nothing ran after it.
    #[test]
    fn a_last_command_that_failed_is_nudged_on() {
        let mut nudge = ContinueNudge::new();
        let failed = signals("go", &[called("shell"), ran(1), said("DONE")]);
        assert_eq!(nudge.next_message(&failed), Some(CONTINUE_NUDGE));
        assert!(
            nudge.reason().contains("exited non-zero"),
            "{}",
            nudge.reason()
        );

        // A command that passed is a check that passed.
        let passed = signals("go", &[called("shell"), ran(0), said("DONE")]);
        assert!(ContinueNudge::new().next_message(&passed).is_none());

        // A failure the turn then fixed leaves nothing open.
        let fixed = signals(
            "go",
            &[
                called("shell"),
                ran(1),
                called("shell"),
                ran(0),
                said("DONE"),
            ],
        );
        assert!(ContinueNudge::new().next_message(&fixed).is_none());

        // A command that outlived its timeout is still running, which is not a
        // check that passed.
        let timed_out = signals(
            "go",
            &[
                called("shell"),
                answered(
                    "shell",
                    true,
                    "[timeout after 120000 ms: the command is still running as job 1; it was \
                     not killed]\npartial output",
                ),
                said("DONE"),
            ],
        );
        assert!(ContinueNudge::new().next_message(&timed_out).is_some());
    }

    /// Reason three: the turn's last write failed and nothing was written after
    /// it, so the change the user asked for never landed.
    #[test]
    fn a_last_write_that_failed_is_nudged_on() {
        let mut nudge = ContinueNudge::new();
        let failed = signals(
            "edit it",
            &[
                called("edit_file"),
                answered("edit_file", false, "oldText was not found in the file"),
                said("DONE"),
            ],
        );
        assert_eq!(nudge.next_message(&failed), Some(CONTINUE_NUDGE));
        assert!(
            nudge.reason().contains("last write failed"),
            "{}",
            nudge.reason()
        );

        // A failed write the turn then made work is a change that landed.
        let fixed = signals(
            "edit it",
            &[
                called("edit_file"),
                answered("edit_file", false, "oldText was not found"),
                called("edit_file"),
                answered("edit_file", true, "edited"),
                said("DONE"),
            ],
        );
        assert!(ContinueNudge::new().next_message(&fixed).is_none());
    }

    /// Reason four: the request asked for a check, the turn wrote, and no command
    /// ran afterwards. The request is what makes this a stall rather than a
    /// finished turn.
    #[test]
    fn a_request_that_asked_for_a_check_is_nudged_when_none_ran() {
        let mut nudge = ContinueNudge::new();
        let unchecked = signals(
            "add the flag and run the tests",
            &[
                called("edit_file"),
                answered("edit_file", true, "edited"),
                said("Wrote the flag."),
            ],
        );
        assert_eq!(nudge.next_message(&unchecked), Some(CONTINUE_NUDGE));
        assert!(
            nudge.reason().contains("asked for a check"),
            "{}",
            nudge.reason()
        );

        // The same turn with the check it was asked for.
        let checked = signals(
            "add the flag and run the tests",
            &[
                called("edit_file"),
                answered("edit_file", true, "edited"),
                called("shell"),
                ran(0),
                said("The tests pass."),
            ],
        );
        assert!(ContinueNudge::new().next_message(&checked).is_none());

        // The same events, from a request that asked for no check: the write is
        // the whole task, and the turn finished it.
        let quiet = signals(
            "rename the function",
            &[
                called("edit_file"),
                answered("edit_file", true, "edited"),
                said("Renamed."),
            ],
        );
        assert!(ContinueNudge::new().next_message(&quiet).is_none());
    }

    /// The words that turn a turn into a stall are whole words: `run` is one in
    /// "run the tests" and not one in "truncate".
    #[test]
    fn the_words_that_ask_for_a_check_are_whole_words() {
        for prompt in [
            "run the tests",
            "Build it and verify",
            "please check the output",
            "lint the crate",
            "chạy cargo test giúp anh",
            "kiểm tra lại giúp anh",
        ] {
            assert!(asks_for_verification(prompt), "{prompt}");
        }
        for prompt in [
            "rename the function",
            "truncate the log file",
            "review the diff",
            "update the README",
        ] {
            assert!(!asks_for_verification(prompt), "{prompt}");
        }
    }

    /// The cap: two nudges per run, and the third turn is left alone however it
    /// ends.
    #[test]
    fn the_continue_nudge_is_capped_at_two_per_run() {
        let mut nudge = ContinueNudge::new();
        let asking = signals("go", &[said("Should I run the full suite?")]);
        assert!(nudge.next_message(&asking).is_some(), "1st");
        assert_eq!(nudge.used(), 1);
        assert!(nudge.next_message(&asking).is_some(), "2nd");
        assert_eq!(nudge.used(), 2);
        assert!(
            nudge.next_message(&asking).is_none(),
            "a third nudge is one too many"
        );
        assert_eq!(nudge.used(), MAX_CONTINUE_NUDGES);
        // The cap holds for the other reasons too: one counter, one run.
        let failed = signals("go", &[called("shell"), ran(1), said("DONE")]);
        assert!(nudge.next_message(&failed).is_none());
    }

    /// A turn that needs nothing is never nudged, and a run that was never nudged
    /// leaves no stale reason behind.
    #[test]
    fn a_nudge_is_never_spent_on_a_plain_finish() {
        let mut nudge = ContinueNudge::new();
        let quiet = signals(
            "go",
            &[
                called("shell"),
                ran(0),
                said("All done: `cargo fmt --check` prints nothing."),
            ],
        );
        assert!(nudge.next_message(&quiet).is_none());
        assert_eq!(nudge.used(), 0);
        assert_eq!(nudge.reason(), "", "no stale reason survives a None");
    }
}

/// The two options added for the harness comparison: the context window's tiers
/// and the tool set. Both are decided here, once, from the flag and the config —
/// so both are tested here, without a provider, a session or a turn.
#[cfg(test)]
mod window_and_tool_set {
    use super::*;
    use std::net::TcpListener;

    fn args_with(window: Option<u32>, toolset: Option<&str>) -> Args {
        let mut args = Args::parse_from(["aivora"]);
        args.context_window = window;
        args.toolset = toolset.map(str::to_string);
        args
    }

    fn profile_with(window: Option<u32>) -> aivora_config::ProviderProfile {
        aivora_config::ProviderProfile {
            id: "local".to_string(),
            base_url: "http://127.0.0.1:1/v1".to_string(),
            api_key_env: String::new(),
            api_key: String::new(),
            model: "m".to_string(),
            context_limit: window,
            referer: String::new(),
            title: String::new(),
            reasoning_effort: String::new(),
        }
    }

    /// Resolve the window against `base_url`, on a runtime of this test's own.
    fn window_for(
        args: &Args,
        cfg: &AivoraConfig,
        profile: Option<&aivora_config::ProviderProfile>,
        base_url: &str,
        model: &str,
    ) -> (u32, aivora_provider::WindowSource) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(resolve_context_window(
                args, cfg, profile, base_url, "sk-test", model,
            ))
    }

    /// A base URL nothing listens on: the `/models` probe answers "unknown"
    /// immediately, which is what "the endpoint says nothing" looks like.
    fn dead_end() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        format!("http://127.0.0.1:{port}/v1")
    }

    /// A value the user set wins, and the listing is not even asked for: a
    /// request nobody needs is a request that can only go wrong or cost time.
    #[test]
    fn a_user_value_wins_and_the_listing_is_not_asked() {
        // A listener that is never accepted from: if a request were made, it
        // would be connected here.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base_url = format!(
            "http://127.0.0.1:{}/v1",
            listener.local_addr().unwrap().port()
        );
        let args = args_with(Some(48_000), None);
        let cfg = AivoraConfig::default();

        let (window, source) = window_for(&args, &cfg, None, &base_url, "acme-1");

        assert_eq!(window, 48_000);
        assert_eq!(source, aivora_provider::WindowSource::User);
        assert!(
            listener.accept().is_err(),
            "the probe must not run when the user already answered"
        );
    }

    /// The config key and a window the profile declares are the same value
    /// written down, so both beat the endpoint's own listing.
    #[test]
    fn the_config_key_and_a_declared_profile_window_are_the_users_value() {
        let args = args_with(None, None);
        let cfg = AivoraConfig {
            context_window: Some(64_000),
            ..AivoraConfig::default()
        };
        let (window, source) = window_for(&args, &cfg, None, &dead_end(), "gpt-4o");
        assert_eq!(
            (window, source),
            (64_000, aivora_provider::WindowSource::User)
        );

        // The flag outranks the config key.
        let args = args_with(Some(32_000), None);
        let (window, source) = window_for(&args, &cfg, None, &dead_end(), "gpt-4o");
        assert_eq!(
            (window, source),
            (32_000, aivora_provider::WindowSource::User)
        );

        // A profile that declares one is the user speaking too; the config key
        // still outranks it.
        let args = args_with(None, None);
        let empty = AivoraConfig::default();
        let profile = profile_with(Some(16_384));
        let (window, source) = window_for(&args, &empty, Some(&profile), &dead_end(), "acme-1");
        assert_eq!(
            (window, source),
            (16_384, aivora_provider::WindowSource::User)
        );
        let (window, _) = window_for(&args, &cfg, Some(&profile), &dead_end(), "acme-1");
        assert_eq!(window, 64_000);
    }

    /// With nobody saying anything, a model this build knows is sized from the
    /// table — and that is a different tier from an assumption, so the run says
    /// nothing about it.
    #[test]
    fn a_known_model_is_sized_from_the_table() {
        let args = args_with(None, None);
        let cfg = AivoraConfig::default();
        let (window, source) = window_for(&args, &cfg, None, &dead_end(), "claude-sonnet-4-5");
        assert_eq!(window, 200_000);
        assert_eq!(source, aivora_provider::WindowSource::Table);
        assert!(!source.needs_warning(), "a known model is not a guess");
    }

    /// A model nobody knows, on an endpoint that reports no window, ends in the
    /// documented assumption — the one case the run warns about.
    #[test]
    fn an_unknown_model_ends_in_the_assumed_window() {
        let args = args_with(None, None);
        let cfg = AivoraConfig::default();
        let (window, source) = window_for(&args, &cfg, None, &dead_end(), "acme-1");
        assert_eq!(window, aivora_provider::ASSUMED_CONTEXT_WINDOW);
        assert_eq!(window, 128_000);
        assert_eq!(source, aivora_provider::WindowSource::Assumed);
        assert!(source.needs_warning());
    }

    /// The tool set comes from the flag, else the config, else today's full
    /// surface, and a word neither of them may be is a usage error rather than a
    /// silent fallback.
    #[test]
    fn the_tool_set_is_the_flag_then_the_config_then_the_mode() {
        assert_eq!(
            resolve_tool_set(None, None, false).unwrap(),
            aivora_tools::ToolSet::Full,
            "a terminal session offers every tool"
        );
        assert_eq!(
            resolve_tool_set(None, None, true).unwrap(),
            aivora_tools::ToolSet::Core,
            "a headless run offers the reduced set"
        );
        assert_eq!(
            resolve_tool_set(None, Some("core"), false).unwrap(),
            aivora_tools::ToolSet::Core
        );
        assert_eq!(
            resolve_tool_set(None, Some("full"), true).unwrap(),
            aivora_tools::ToolSet::Full,
            "the config wins over the headless default"
        );
        assert_eq!(
            resolve_tool_set(Some("core"), Some("full"), false).unwrap(),
            aivora_tools::ToolSet::Core,
            "the flag wins"
        );
        assert_eq!(
            resolve_tool_set(Some("full"), Some("core"), true).unwrap(),
            aivora_tools::ToolSet::Full,
            "and the flag wins in a headless run too"
        );

        let error = resolve_tool_set(Some("minimal"), None, true).expect_err("not a set");
        let text = format!("{error:#}");
        assert!(text.contains("minimal"), "{text}");
        assert!(text.contains("full") && text.contains("core"), "{text}");
    }
}
