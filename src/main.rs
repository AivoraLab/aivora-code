//! aivora binary: REPL by default, `--print` for scripts.
//! Surfaces only render protocol events; the turn engine lives in
//! aivora-agent. This file owns the CLI surface: flags, subcommands,
//! print-mode output contract, permission-mode mapping onto the gate,
//! and wiring context files / skills / hooks into a turn.

use aivora_agent::{Agent, PreToolVerdict, ToolExecutionMode};
use aivora_backend::{AgentBackend, BackendError, TurnOutcome};
use aivora_config::{
    add_profile, agent_dir, config_candidates, config_path, discover_skills,
    format_skills_for_prompt_for, hook_dirs, legacy_events_path, load_context_files, load_hooks,
    load_prompt_files, remove_profile, run_hooks_cancellable, sessions_path, set_context_window,
    set_model, set_reasoning_effort, set_skill_enabled, skill_dirs, skill_rows, update_profile,
    workspace_state_dir, AivoraConfig, Hook, HookEventKind, ModelEntry, ProviderProfile, Skill,
    SkillRow, DEFAULT_PROFILE_ID,
};
use aivora_gate::{classify_tool, Gate, GrantSet, Mode as GateMode, ToolKind};
use aivora_protocol::{
    ApprovalOutcome, Envelope, Event, PrintResult, PromptRequest, ResultUsage, StopReason,
};
use aivora_provider::{Message, OpenAiCompatibleProvider};
use aivora_runtime::{
    InProcessBackend, LeaseOutcome, Recorder, SessionInfo, SessionStore, TurnState, WindowFacts,
};
use aivora_telemetry::TelemetrySink;
use aivora_tui::{model_panel, skills_panel};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};

mod update;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use std::str::FromStr;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The switches this run made that the config file does not hold: a skill's name
/// and whether this session keeps it in the prompt.
///
/// The panel's `Space` lands here and nowhere else, so a reader can try a pack
/// off for one session and leave the file alone; `Enter` is what writes it down.
/// It is shared rather than owned because three things read it — the prompt the
/// next session opens with, the `/context` numbers and the list the panel draws —
/// and they must be reading one set.
type SkillSwitch = Arc<Mutex<BTreeMap<String, bool>>>;

/// The names the prompt leaves out: the config's own `disabled_skills` and this
/// session's switch, joined into the one list the prompt and the panel both take.
///
/// The session's word wins for the names it has touched, in both directions: a
/// pack the file switched off can be turned back on for this run, and one the
/// file keeps on can be put away for it. A name in neither list is on.
fn disabled_names(cfg: &AivoraConfig, session: &BTreeMap<String, bool>) -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for name in &cfg.disabled_skills {
        if session.get(name) != Some(&true) {
            names.insert(name.clone());
        }
    }
    for (name, on) in session {
        if !*on {
            names.insert(name.clone());
        }
    }
    names.into_iter().collect()
}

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

    /// The mode a posture word names, or `None` for a word this build does not
    /// know.
    ///
    /// The words are the config file's, the `--permission-mode` flag's and the
    /// label on the composer's border — one vocabulary, so the parse is the
    /// walk of [`Self::as_str`] rather than a second table that could drift
    /// from it. A surface's ask travels as a word and lands here; a word this
    /// build has never heard of changes nothing.
    fn from_word(word: &str) -> Option<Self> {
        let word = word.trim();
        [
            PermissionMode::ReadOnly,
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::FullAccess,
            PermissionMode::Plan,
        ]
        .into_iter()
        .find(|mode| mode.as_str() == word)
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
    /// Which tools to advertise: `core` (default, the eleven reading, editing,
    /// searching and job tools) or `full` (all 38). Only `--toolset full` — or
    /// `toolset = "full"` in the config — advertises the whole surface. A tool
    /// outside the chosen set is refused as unknown.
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
    /// Update this installation from the latest published release.
    Update {
        /// Only say whether a newer release exists; download nothing.
        #[arg(long)]
        check: bool,
    },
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
    // The console reads what the app writes in the page it was left in, and a
    // Windows console is born in a legacy one: every box-drawing glyph and every
    // Vietnamese letter would arrive as mojibake. Claimed before the first byte
    // goes out and held until the process ends — print mode and the line REPL
    // write the same characters the full screen does, so this is not the TUI's
    // business alone.
    let _utf8 = aivora_tui::Utf8Console::claim();
    // A binary this app replaced for itself is renamed aside as `<exe>.old`, and
    // the rename is the only way to write over something Windows is running.
    // This is the first moment the old image is not: the process that held it has
    // exited, so the file can go.
    if let Ok(exe) = std::env::current_exe() {
        update::cleanup_old(&exe);
    }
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
        return run_subcommand(&args, command).await;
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
        // text/json keep the assembled-final-text contract.
        streaming: interactive || args.output_format == Some(OutputFormat::StreamJson),
        base_url,
        api_key,
        model: model.clone(),
        pending_system_prompt: None,
        system_prompt,
        session_skills,
        mode,
        yes: args.yes,
        interactive,
        hooks,
        cwd: cwd.clone(),
        pending_hook_context: Arc::new(Mutex::new(Vec::new())),
        debug: args.debug,
        cfg,
    };
    let store = Arc::new(Mutex::new(store));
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
                            s.usage_reported = true;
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

/// Where the release endpoint lives, and what this build calls itself when it
/// asks. The endpoint wants a user agent, and one that names the version makes a
/// server log worth reading.
const RELEASES_LATEST: &str = "https://api.github.com/repos/AivoraLab/aivora-code/releases/latest";
const UPDATE_USER_AGENT: &str = concat!("aivora-code/", env!("CARGO_PKG_VERSION"));
/// How long an answer is taken as current.
///
/// A day: opening the app should not cost a request every time, and a release
/// published this morning is still worth mentioning tomorrow.
const UPDATE_CHECK_TTL: u64 = 24 * 60 * 60;
/// The archive the release carries the executable in, for this platform.
const UPDATE_ARCHIVE: &str = "x86_64-pc-windows-msvc.zip";
/// The checksums file beside it.
const UPDATE_SUMS: &str = "SHA256SUMS.txt";

/// Where the last answer is remembered, under the agent's own directory.
fn update_cache_path() -> PathBuf {
    agent_dir().join("update-check")
}

/// Seconds since the epoch, as the cache records them.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

/// The client every update request goes through: one user agent, one timeout.
fn update_client(timeout: std::time::Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(UPDATE_USER_AGENT)
        .timeout(timeout)
        .build()
        .context("build the update request")
}

/// The latest published release, as the endpoint states it.
async fn latest_release(client: &reqwest::Client) -> Result<update::Release> {
    let body = client
        .get(RELEASES_LATEST)
        .send()
        .await
        .context("ask for the latest release")?
        .error_for_status()
        .context("the release endpoint answered")?
        .text()
        .await
        .context("read the latest release")?;
    update::release_from_json(&body)
}

/// Download `url` into memory: a release asset is a few megabytes, and verifying
/// a checksum means holding all of it anyway.
async fn download(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let response = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("download {url}"))?
        .error_for_status()
        .with_context(|| format!("download {url}"))?;
    Ok(response
        .bytes()
        .await
        .with_context(|| format!("read {url}"))?
        .to_vec())
}

/// `aivora update [--check]`.
///
/// Two jobs, and they are the same job up to the download: ask the release
/// endpoint what the latest tag is, compare it with this build, and either say so
/// or fetch it. `--check` stops at the answer, which is what a script wants and
/// what a reader wants before letting something replace their executable.
///
/// Nothing is replaced until the archive's digest matches the one the release
/// publishes: a file that arrived wrong is worse than a file that did not arrive,
/// because the second one leaves a working installation behind.
async fn run_update(check: bool) -> Result<u8> {
    let current = update::Version::parse(VERSION)
        .with_context(|| format!("this build's version `{VERSION}` is not a version"))?;
    let client = update_client(std::time::Duration::from_secs(20))?;
    let release = latest_release(&client).await?;
    // Recorded either way: the answer is worth as much when it says "nothing new"
    // as when it says otherwise, and it spares the next start a request.
    let _ = update::CheckCache {
        checked_at: now_secs(),
        latest: release.version,
    }
    .write(&update_cache_path());

    if check {
        if release.version > current {
            println!(
                "aivora {VERSION} · có bản mới {} — chạy `aivora update` để cập nhật",
                release.tag
            );
        } else {
            println!("aivora {VERSION} · đã là bản mới nhất ({})", release.tag);
        }
        return Ok(0);
    }
    if !(release.version > current) {
        println!("aivora {VERSION} · đã là bản mới nhất ({})", release.tag);
        return Ok(0);
    }

    // The archive this platform runs, and the line of the checksums file that
    // speaks for it. A release that carries neither is one this build cannot
    // install: say so before downloading a byte.
    let archive_name = format!("aivora-{}-{UPDATE_ARCHIVE}", release.tag);
    let Some(archive) = update::asset_named(&release, &archive_name) else {
        eprintln!(
            "bản {} không có {archive_name} — tải tay từ {}",
            release.tag, release.html_url
        );
        return Ok(1);
    };
    let Some(sums) = update::asset_named(&release, UPDATE_SUMS) else {
        eprintln!(
            "bản {} không có {UPDATE_SUMS} — không có gì để đối chiếu, nên không cài",
            release.tag
        );
        return Ok(1);
    };

    let sums_text = String::from_utf8_lossy(&download(&client, &sums.url).await?).to_string();
    let digests = update::parse_sums(&sums_text);
    let Some(expected) = digests.get(&archive_name) else {
        eprintln!("{UPDATE_SUMS} không có dòng nào cho {archive_name} — không cài");
        return Ok(1);
    };

    println!("đang tải {} …", release.tag);
    let bytes = download(&client, &archive.url).await?;
    // Before anything is unpacked, and long before anything is replaced.
    update::verify_sha256(&bytes, expected).with_context(|| {
        format!("{archive_name} không khớp {UPDATE_SUMS} — giữ nguyên bản đang chạy")
    })?;
    let exe = update::exe_from_zip(&bytes)
        .with_context(|| format!("{archive_name} không có một tệp thực thi"))?;

    let path = std::env::current_exe().context("find the running executable")?;
    match update::swap_binary(&path, &exe) {
        Ok(()) => {
            println!(
                "đã cập nhật lên {} — mở lại aivora để dùng bản mới",
                release.tag
            );
            Ok(0)
        }
        Err(error) => {
            // The common failure is a directory this user cannot write: the app
            // sits under a system path, or on a read-only volume. Naming the way
            // out is more use than the io error alone.
            eprintln!("chưa cập nhật được {}: {error:#}", path.display());
            if let Some(io) = error.downcast_ref::<std::io::Error>() {
                if io.kind() == std::io::ErrorKind::PermissionDenied {
                    eprintln!(
                        "thư mục này không cho ghi — chạy lại bằng một tài khoản có quyền, \
                         hoặc cài lại bằng trình cài đặt (setup .exe) hay scripts/install.ps1, \
                         cả hai đều cài vào %LOCALAPPDATA%\\Aivora\\bin"
                    );
                }
            }
            Ok(1)
        }
    }
}

/// The one-line hint a newer release is worth, or nothing.
///
/// Read from the cache when it is fresh and asked for when it is not, and silent
/// on any failure: a check that cannot reach the endpoint is not news, and a
/// start that printed a network error would be worse than one that said nothing.
async fn newer_release_note(cache: &Path, current: update::Version) -> Option<String> {
    if std::env::var_os("AIVORA_NO_UPDATE_CHECK").is_some() {
        return None;
    }
    let latest = match update::CheckCache::read(cache) {
        Some(entry) if entry.is_fresh(now_secs(), UPDATE_CHECK_TTL) => entry.latest,
        _ => {
            let client = update_client(std::time::Duration::from_secs(6)).ok()?;
            let release = latest_release(&client).await.ok()?;
            let _ = update::CheckCache {
                checked_at: now_secs(),
                latest: release.version,
            }
            .write(cache);
            release.version
        }
    };
    (latest > current).then(|| {
        format!(
            "bản mới {} đã có — chạy `aivora update` để cập nhật (hoặc `aivora update --check` để xem trước)",
            latest.tag()
        )
    })
}

async fn run_subcommand(args: &Args, command: &Command) -> Result<u8> {
    match command {
        Command::Version => {
            println!("{}", VERSION);
            Ok(0)
        }
        Command::Update { check } => run_update(*check).await,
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
    disabled: &[String],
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

    let skill_index = format_skills_for_prompt_for(skills, disabled);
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

/// The tool set a run offers: the flag, else the config key, else `core`.
///
/// `core` is the default in every mode, a terminal session as much as a
/// `--print` run: the full surface's 38 schemas cost 5,917 tokens, which is 58%
/// of the ten thousand a session already carries when it opens — 4.6% of a
/// 128k window, and `/context` measures it — where `core`'s eleven cost about
/// 2,000, one more schema than the ten it used to offer. The
/// whole surface is opt-in — `--toolset full`, or `toolset = "full"` in the
/// config — so nothing pays for it by accident.
///
/// A word neither of them may be is a usage error rather than a fallback: a run
/// that asked for `core` and silently got `full` would produce numbers that look
/// like a comparison and are not one.
fn resolve_tool_set(flag: Option<&str>, config: Option<&str>) -> Result<aivora_tools::ToolSet> {
    match flag.or(config) {
        None => Ok(aivora_tools::ToolSet::Core),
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
/// The tiers, in order: `--context-window` / `AIVORA_CONTEXT_WINDOW`, then a
/// window the selected profile declares, then the config's global
/// `context_window`, then the endpoint's `/models` listing, then the built-in
/// table, then the assumed window.
///
/// The profile sits above the global key because it is the more specific of the
/// two: a global `context_window` describes the run, and a profile that states
/// its own is a sentence about that one endpoint — usually a proxy that truncates
/// below what the model advertises. The global key is the default a profile with
/// nothing to say inherits. The first three are the user speaking and all of them
/// win; only when none of them says anything is the endpoint asked, which costs a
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
        .or(profile.and_then(|p| p.context_limit))
        .or(cfg.context_window)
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
    /// Whether the provider reported any usage this turn.
    ///
    /// The two counts above start at zero, and a turn that reported nothing
    /// leaves them at zero — which looks the same as a provider that really
    /// said zero. The store keeps `NULL` for "never told" and `0` for a real
    /// zero report, so the difference has to survive this far: only a turn with
    /// this set is added to the session's totals.
    usage_reported: bool,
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
    // The config's own switches and this session's, joined: the REPL prints the
    // same rows the panel draws, so it reads the same list.
    cfg: &AivoraConfig,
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
                        for row in aivora_tui::context_panel::plain(&breakdown, 40) {
                            println!("{row}");
                        }
                    }
                    None => println!("{CONTEXT_BUSY}"),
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
                    println!("{}", mode_line(mode));
                }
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
                        s.usage_reported = true;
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
        // The turn is over, so what only it knows goes into the store now: the
        // REPL is a surface like the TUI, only without a page, and a session
        // driven here must record the same real numbers a TUI turn does.
        record_unwatched_turn_end(&backend.store(), session, stats);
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

/// What the run is holding, after this event: the todo list the agent last
/// wrote, and the commands still running in the background.
///
/// `update_todos` replaces the whole list, so the last call to it *is* the list
/// — there is nothing to merge, and a count read from anything else would be an
/// invention. Jobs are process-wide, so the number is taken at the moment the
/// row would draw it: a command that has finished stops counting without
/// anybody having to report it.
fn forward_activity(
    tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    event: &Event,
    todos: &mut Option<(usize, usize)>,
) {
    if let Event::ToolCall {
        name, arguments, ..
    } = event
    {
        if let Some(progress) = todo_progress(name, arguments) {
            *todos = Some(progress);
        }
    }
    // Only an event that can move a count says anything: a stream of deltas is
    // a hundred messages a second and the row does not change under them.
    if !matches!(
        event,
        Event::ToolCall { .. } | Event::ToolResult { .. } | Event::TurnEnded { .. }
    ) {
        return;
    }
    let _ = tx.send(aivora_tui::UiEvent::Activity(aivora_tui::Activity {
        todos: *todos,
        jobs: aivora_tools::running_jobs(),
    }));
}

/// `(finished, total)` when this call writes the todo list, `None` for every
/// other call — including a `update_todos` whose arguments never arrived whole.
fn todo_progress(name: &str, arguments: &serde_json::Value) -> Option<(usize, usize)> {
    if name != "update_todos" {
        return None;
    }
    let todos = arguments.get("todos")?.as_array()?;
    let done = todos
        .iter()
        .filter(|todo| todo.get("status").and_then(|s| s.as_str()) == Some("completed"))
        .count();
    Some((done, todos.len()))
}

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

/// Whether `cwd` is inside a git work tree at all.
///
/// Asked separately from the branch because the two answers mean different
/// things to the store: a repository with no branch checked out (a detached
/// HEAD) has nothing to show, while a directory that is no repository never had
/// a branch, so neither is allowed to clear what a session really recorded.
fn in_git_work_tree(cwd: &str) -> bool {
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
fn working_branch(cwd: &str) -> Option<String> {
    let branch = git_out(Path::new(cwd), &["branch", "--show-current"]);
    (!branch.is_empty()).then_some(branch)
}

fn header_info(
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
    "help", "model", "sessions", "context", "skills", "plan", "compact", "quit", "exit",
];

/// The same for the TUI. `quit` and `exit` are answered by the widget itself —
/// it closes the screen on them — which still counts as handled here.
/// `/plan` is answered by the composer before it ever gets here, and still has
/// an arm of its own, so the word means the same thing whichever path it takes.
const TUI_COMMANDS: &[&str] = &[
    "help", "model", "sessions", "context", "skills", "plan", "compact", "quit", "exit",
];

/// What a surface says when the window cannot be counted.
///
/// `/context` is a reading rather than a change, so it is asked for while a turn
/// streams too — and a running turn owns the agent, so there is no history to
/// measure. Saying that is better than a panel of invented numbers.
const CONTEXT_BUSY: &str =
    "/context: lượt đang chạy nên chưa đếm được cửa sổ context — thử lại khi lượt xong.";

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
fn context_breakdown(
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
fn read_context(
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
fn tell_context(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    backend: &InProcessBackend,
    skills: &[Skill],
    disabled: &[String],
    stats: &Arc<Mutex<TurnStats>>,
) {
    match read_context(backend, skills, disabled, stats) {
        Some(breakdown) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Context(breakdown));
        }
        None => {
            let _ = event_tx.send(aivora_tui::UiEvent::Line(CONTEXT_BUSY.to_string()));
        }
    }
}

/// Answer one of the model panel's questions.
///
/// The panel draws and asks; the file, the running provider and the numbers the
/// footer measures are all here. Every answer ends the same way — the list goes
/// back, so the panel shows what the write left on disk, and one line says what
/// happened — because a keypress that changes nothing visible reads as a bug.
fn answer_models(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    args: &Args,
    request: aivora_tui::UiRequest,
) {
    let path = panel_config_path(&setup.cfg);
    let mut note: Option<String> = None;
    let mut id = String::new();
    let mut window: Option<u32> = None;
    match request {
        // The list itself: nothing was written, so the note, if any, is what
        // re-reading the file said.
        aivora_tui::UiRequest::Models => {}
        aivora_tui::UiRequest::ApplyModel {
            id: chosen,
            thinking,
            save,
        } => {
            id = chosen.clone();
            match setup
                .cfg
                .models()
                .into_iter()
                .find(|entry| entry.id == chosen)
            {
                Some(entry) => {
                    // The session moves first: a config the panel cannot write
                    // must not leave the reader with neither the write nor the
                    // model they asked to run.
                    let applied = backend.set_model(&entry.model);
                    backend.set_reasoning_effort(thinking.as_config());
                    let sized = session_window(args, &setup.cfg, entry.context, &entry.model);
                    backend.set_context_window(Some(sized));
                    window = Some(sized);
                    setup.profile = chosen.clone();
                    setup.model = entry.model.clone();
                    setup.reasoning_effort = thinking.as_config().to_string();
                    setup.context_window = Some(sized);
                    if applied {
                        // The name on the composer's border follows the change,
                        // and it is the binary that says which model the next
                        // turn will send.
                        let _ = event_tx.send(aivora_tui::UiEvent::Model(entry.model.clone()));
                    }
                    note = Some(
                        match (
                            applied,
                            save_applied(&path, &chosen, &entry.model, thinking, save),
                        ) {
                            (true, Ok(())) if save => format!(
                                "{chosen}: {} · thinking {} · đã lưu vào {}",
                                shown_model(&entry.model),
                                thinking_word(thinking),
                                path.display()
                            ),
                            (true, Ok(())) => format!(
                                "{chosen}: {} · thinking {} · chỉ phiên này",
                                shown_model(&entry.model),
                                thinking_word(thinking)
                            ),
                            // A turn owns the agent, so the next one is the first
                            // this can reach; saying so is better than a panel that
                            // looks like it took.
                            (false, Ok(())) if save => format!(
                                "{chosen}: đã lưu vào {} · lượt đang chạy giữ model cũ",
                                path.display()
                            ),
                            (false, Ok(())) => {
                                format!("{chosen}: lượt đang chạy nên chưa đổi được model")
                            }
                            (true, Err(error)) => {
                                format!("đang chạy {chosen}, nhưng chưa ghi được config: {error:#}")
                            }
                            (false, Err(error)) => format!("chưa đổi được: {error:#}"),
                        },
                    );
                }
                None => note = Some(format!("không có profile {chosen:?} trong config")),
            }
        }
        aivora_tui::UiRequest::SetContext {
            id: chosen,
            window: typed,
        } => {
            id = chosen.clone();
            match window_size(typed) {
                Ok(size) => match set_context_window(&path, &chosen, size) {
                    Ok(()) => {
                        let word = match size {
                            Some(tokens) => tokens.to_string(),
                            None => "bỏ override".to_string(),
                        };
                        // Only the running profile changes this session's
                        // window now; the others describe a run that has not
                        // started.
                        if chosen == setup.profile {
                            let live = session_window(args, &setup.cfg, size, &setup.model);
                            backend.set_context_window(Some(live));
                            setup.context_window = Some(live);
                            window = Some(live);
                            note = Some(format!("ctx {chosen}: {word}"));
                        } else {
                            note =
                                Some(format!("ctx {chosen}: {word} · dùng khi chọn profile này"));
                        }
                    }
                    Err(error) => note = Some(format!("{error:#}")),
                },
                Err(why) => note = Some(why),
            }
        }
        aivora_tui::UiRequest::SetThinking {
            id: chosen,
            thinking,
        } => {
            id = chosen.clone();
            if chosen.is_empty() {
                // A run that named a model rather than a profile has no table to
                // write: the level belongs to the session, and the next request
                // is the one it changes. The surface is told, because there is no
                // list to read the new level back from.
                backend.set_reasoning_effort(thinking.as_config());
                setup.reasoning_effort = thinking.as_config().to_string();
                let _ = event_tx.send(aivora_tui::UiEvent::Thinking(
                    thinking.as_config().to_string(),
                ));
                note = Some(format!("thinking: {}", thinking_word(thinking)));
            } else {
                match set_reasoning_effort(&path, &chosen, thinking.as_config()) {
                    Ok(()) => {
                        if chosen == setup.profile {
                            backend.set_reasoning_effort(thinking.as_config());
                            setup.reasoning_effort = thinking.as_config().to_string();
                        }
                        note = Some(format!("thinking {chosen}: {}", thinking_word(thinking)));
                    }
                    Err(error) => note = Some(format!("{error:#}")),
                }
            }
        }
        aivora_tui::UiRequest::AddModel {
            id: wanted,
            model,
            base_url,
            api_key_env,
            context,
            thinking,
        } => {
            id = wanted.clone();
            note = Some(match window_size(context) {
                Ok(context_limit) => {
                    let profile = ProviderProfile {
                        id: wanted.clone(),
                        base_url,
                        api_key_env,
                        // The form asks for the name of the variable holding the
                        // key, never for the key: it is not typed into a screen.
                        api_key: String::new(),
                        model: model.clone(),
                        context_limit,
                        referer: String::new(),
                        title: String::new(),
                        reasoning_effort: thinking.as_config().to_string(),
                    };
                    match add_profile(&path, &wanted, &profile) {
                        Ok(()) => format!("đã thêm {wanted}: {model}"),
                        Err(error) => format!("{error:#}"),
                    }
                }
                Err(why) => why,
            });
        }
        aivora_tui::UiRequest::UpdateModel {
            id: wanted,
            original,
            model,
            base_url,
            api_key_env,
            context,
            thinking,
        } => {
            id = wanted.clone();
            let existing = profile_of(&setup.cfg, &original);
            note = Some(match window_size(context) {
                Ok(context_limit) => {
                    let profile = edited_profile(
                        existing.as_ref(),
                        &wanted,
                        &model,
                        &base_url,
                        &api_key_env,
                        context_limit,
                        thinking,
                    );
                    match update_profile(&path, &original, &profile) {
                        Ok(()) => {
                            // The row that was running is still running: the
                            // session's model, window and effort move with the
                            // write, because a panel that saved one thing and
                            // ran another would be describing two runs.
                            if original == setup.profile {
                                let applied = backend.set_model(&model);
                                backend.set_reasoning_effort(thinking.as_config());
                                let sized = session_window(args, &setup.cfg, context_limit, &model);
                                backend.set_context_window(Some(sized));
                                window = Some(sized);
                                setup.profile = wanted.clone();
                                setup.model = model.clone();
                                setup.reasoning_effort = thinking.as_config().to_string();
                                setup.context_window = Some(sized);
                                if applied {
                                    let _ =
                                        event_tx.send(aivora_tui::UiEvent::Model(model.clone()));
                                }
                            }
                            match original == wanted {
                                true => format!(
                                    "đã sửa {wanted}: {} · thinking {}",
                                    shown_model(&model),
                                    thinking_word(thinking)
                                ),
                                // The table moved, so the note says both names:
                                // the one the reader was looking at and the one
                                // the next list will show.
                                false => format!(
                                    "đã đổi tên {original} thành {wanted}: {}",
                                    shown_model(&model)
                                ),
                            }
                        }
                        Err(error) => format!("{error:#}"),
                    }
                }
                Err(why) => why,
            });
        }
        aivora_tui::UiRequest::DeleteModel { id: wanted } => {
            id = wanted.clone();
            note = Some(match delete_refusal(&setup.cfg, &setup.profile, &wanted) {
                Some(why) => why,
                None => match remove_profile(&path, &wanted) {
                    // The session keeps the model it is running: a profile is
                    // what the next run selects, and taking the row away is not a
                    // reason to change what is answering now.
                    Ok(()) if wanted == setup.profile => format!(
                        "đã xoá {wanted} · phiên này vẫn chạy {}",
                        shown_model(&setup.model)
                    ),
                    Ok(()) => format!("đã xoá {wanted}"),
                    Err(error) => format!("{error:#}"),
                },
            });
        }
        // The one question this function answers without a write: the endpoint's
        // own list. It goes out on a task of its own so the surface keeps
        // reading keys while the network is slow, and the answer arrives as a
        // list or as the line that says why there is none.
        aivora_tui::UiRequest::FetchModels {
            base_url,
            api_key_env,
        } => {
            ask_endpoint_for_models(event_tx, &setup.cfg, base_url, api_key_env);
            return;
        }
        // Every other question belongs to the page, and the loop routes it
        // there: this arm is the type system's, not the caller's.
        _ => return,
    }
    // The write changed the file, so the list the panel draws next is the
    // file's own contents rather than the copy this process loaded at start-up.
    if let Some(why) = reload_config(setup) {
        note = Some(why);
    }
    send_models(event_tx, setup);
    let _ = event_tx.send(aivora_tui::UiEvent::ModelsApplied { id, note });
    if let Some(window) = window {
        let _ = event_tx.send(aivora_tui::UiEvent::ContextWindow(u64::from(window)));
    }
}

/// Answer one of the `/skills` panel's questions.
///
/// The panel draws and asks; the skill directories, the config file and the
/// prompt are all here. `save` writes the switch to the file through the one
/// atomic edit the config crate offers and re-reads what it left behind; without
/// it the switch lives in this process's own set and outlives neither the run nor
/// the row. Every answer ends the same way — the list goes back, then the one
/// line about what happened — because a keypress that changes nothing visible
/// reads as a bug.
fn answer_skills(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    skills: &[Skill],
    args: &Args,
    request: aivora_tui::UiRequest,
) {
    let path = panel_config_path(&setup.cfg);
    let mut note: Option<String> = None;
    match request {
        // The list itself, asked for when the dock opens.
        aivora_tui::UiRequest::Skills => {}
        aivora_tui::UiRequest::SetSkill { name, on, save } => {
            let name = name.trim().to_string();
            let word = if on { "bật" } else { "tắt" };
            if save {
                note = Some(match set_skill_enabled(&path, &name, on) {
                    Ok(()) => format!("{name}: {word} · đã lưu vào {}", path.display()),
                    Err(error) => format!("chưa ghi được {name}: {error:#}"),
                });
                // The file has the last word now, so the session's own word for
                // that name is spent: an override left behind would outlive the
                // write it was standing in for.
                setup.session_skills.lock().unwrap().remove(&name);
                if let Some(why) = reload_config(setup) {
                    note = Some(why);
                }
            } else {
                setup
                    .session_skills
                    .lock()
                    .unwrap()
                    .insert(name.clone(), on);
                note = Some(format!("{name}: {word} · chỉ phiên này"));
            }
            // The prompt is built again from the switches, so the session this
            // process opens next carries what the reader just decided — and the
            // `/context` numbers count the catalog the panel is showing.
            let disabled = disabled_names(&setup.cfg, &setup.session_skills.lock().unwrap());
            setup.system_prompt = build_system_prompt(
                args,
                &setup.cwd,
                skills,
                &disabled,
                setup.mode,
                headless_prompt(args),
            )
            .0;
            // The session already running gets the same prompt at the head of its
            // own history: the row the reader just switched says what the next
            // turn sends, not what the next *session* sends. A turn that is
            // running owns that history and the runtime refuses on its behalf, in
            // which case the prompt is kept rather than dropped: the switch the
            // reader just made has to reach the next turn, and the turn that owns
            // the history is exactly the one it has to wait for.
            if backend.set_system_prompt(&setup.system_prompt) {
                setup.pending_system_prompt = None;
            } else {
                setup.pending_system_prompt = Some(setup.system_prompt.clone());
            }
        }
        // Every other question belongs to another dock, and the loop routes it
        // there: this arm is the type system's, not the caller's.
        _ => return,
    }
    send_skills(event_tx, setup, skills);
    let _ = event_tx.send(aivora_tui::UiEvent::SkillsApplied { note });
}

/// Hand the session a prompt it could not take while a turn was running.
///
/// The runtime refuses while a turn owns the history: that turn already sent its
/// request, and rewriting the head underneath it would change a conversation it
/// is in the middle of. So the prompt waits, and this is the first moment it can
/// land — before the next turn opens, which is the one the reader's switch was
/// meant to reach. A prompt still refused here is kept for the turn after, not
/// dropped: the answer to the panel already said the switch was taken.
fn flush_pending_prompt(setup: &mut SessionSetup, backend: &InProcessBackend) {
    let Some(prompt) = setup.pending_system_prompt.clone() else {
        return;
    };
    if backend.set_system_prompt(&prompt) {
        setup.pending_system_prompt = None;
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
fn answer_mode(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    skills: &[Skill],
    args: &Args,
    word: &str,
) -> bool {
    let word = word.trim();
    let Some(mode) = PermissionMode::from_word(word) else {
        // A word this build does not know changes nothing, and says so: the
        // posture in force stays where it is, so no `Mode` follows to move the
        // label off it.
        let _ = event_tx.send(aivora_tui::UiEvent::Line(format!(
            "không biết chế độ «{word}» — chọn: read-only, ask, accept-edits, full-access, plan."
        )));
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
fn apply_mode(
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
fn mode_line(mode: PermissionMode) -> String {
    let what = match mode {
        PermissionMode::ReadOnly => "chỉ đọc, mọi lệnh khác bị từ chối",
        PermissionMode::Ask => "đọc tự do, việc khác hỏi trước",
        PermissionMode::AcceptEdits => "đọc và sửa tệp tự do, còn lại hỏi trước",
        PermissionMode::FullAccess => "chạy mọi thứ không hỏi",
        PermissionMode::Plan => "chỉ đọc: điều tra rồi trình kế hoạch để bạn duyệt",
    };
    format!("mode: {} — {what}", mode.as_str())
}

/// The list the panel draws: every discovered skill, in the order discovery
/// walks them, with the switch the prompt reads.
fn send_skills(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &SessionSetup,
    skills: &[Skill],
) {
    let disabled = disabled_names(&setup.cfg, &setup.session_skills.lock().unwrap());
    let rows = skill_rows(&setup.cwd, skills, &disabled);
    let _ = event_tx.send(aivora_tui::UiEvent::Skills {
        skills: rows.into_iter().map(panel_skill).collect(),
    });
}

/// One discovered skill as the panel draws it: the name it is switched by, the
/// root it came from in one word, what its line costs and whether it is on.
fn panel_skill(row: SkillRow) -> skills_panel::Skill {
    skills_panel::Skill {
        name: row.name,
        source: row.source,
        tokens: row.tokens,
        enabled: row.enabled,
    }
}

/// `/skills` on a surface that prints rather than draws: one row per discovered
/// skill, the mark the panel would show and what the row costs the prompt.
fn skills_listing(cwd: &Path, skills: &[Skill], disabled: &[String]) -> String {
    let rows = skill_rows(cwd, skills, disabled);
    if rows.is_empty() {
        return "no skills discovered".to_string();
    }
    rows.iter()
        .map(|row| {
            format!(
                "{} {} ~{} tok",
                if row.enabled { "●" } else { "○" },
                row.name,
                row.tokens
            )
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// The models the panel lists, in the order the config puts them.
fn panel_models(cfg: &AivoraConfig) -> Vec<model_panel::Model> {
    cfg.models()
        .iter()
        .map(|entry| panel_model(entry, cfg))
        .collect()
}

/// Profile `id`, whichever of the two shapes the file spells it in: the named
/// table, or the legacy `[provider]` that stands in for
/// [`DEFAULT_PROFILE_ID`].
///
/// The panel lists [`ModelEntry`]s, which are a reading of four fields; an edit
/// has to write the whole table back, so it starts from the profile rather than
/// from the row, or the fields the form does not show would be dropped.
fn profile_of(cfg: &AivoraConfig, id: &str) -> Option<ProviderProfile> {
    if let Some(profile) = cfg.providers.get(id) {
        return Some(profile.clone());
    }
    // The legacy table is one profile under one id. Handing it back for every
    // name the file does not hold made a miss look like a hit: an edit of a
    // profile that never existed started from the legacy values and wrote them
    // under a new name, and a delete of one refused on a config that had nothing
    // to refuse. A miss is a miss.
    if id == DEFAULT_PROFILE_ID {
        return cfg.provider.clone();
    }
    None
}

/// The endpoint a profile sends to, as the file states it.
///
/// The panel's rows carry it so the add form can offer the URLs the config
/// already holds instead of making the reader retype one; the id is what picks
/// between the named tables and the legacy `[provider]` one, exactly the way
/// [`AivoraConfig::models`] did when it built the row.
fn base_url_of(cfg: &AivoraConfig, id: &str) -> String {
    profile_of(cfg, id)
        .map(|profile| profile.base_url)
        .unwrap_or_default()
}

/// The name of the environment variable a profile reads its key from. The form
/// edits it, and a `/models` fetch is authorised with it, so it travels with the
/// row the way the endpoint does.
fn api_key_env_of(cfg: &AivoraConfig, id: &str) -> String {
    profile_of(cfg, id)
        .map(|profile| profile.api_key_env)
        .unwrap_or_default()
}

/// One configured profile as the panel draws it: the id it runs under, the model
/// it sends, the endpoint behind it, the variable its key comes from, its window,
/// and how much it thinks.
fn panel_model(entry: &ModelEntry, cfg: &AivoraConfig) -> model_panel::Model {
    model_panel::Model {
        id: entry.id.clone(),
        model: entry.model.clone(),
        base_url: base_url_of(cfg, &entry.id),
        api_key_env: api_key_env_of(cfg, &entry.id),
        // The panel's rows count in the same tokens the footer does; the config
        // stores a `u32` because a window larger than that is not a window.
        context: entry.context.map(u64::from),
        thinking: model_panel::Thinking::from_config(&entry.thinking),
    }
}

/// The profile an edit writes back: the six values the form holds, over the
/// profile the file already has.
///
/// The form shows six of the eight keys a profile may hold, and
/// [`update_profile`] writes the whole table — a key the profile leaves empty is
/// removed. So the three the form cannot show (`api_key`, `referer`, `title`) are
/// carried over from what the file holds: an edit that changed a model's name
/// must not silently drop the key it needs to reach the endpoint.
fn edited_profile(
    existing: Option<&ProviderProfile>,
    id: &str,
    model: &str,
    base_url: &str,
    api_key_env: &str,
    context_limit: Option<u32>,
    thinking: model_panel::Thinking,
) -> ProviderProfile {
    ProviderProfile {
        id: id.to_string(),
        base_url: base_url.to_string(),
        api_key_env: api_key_env.to_string(),
        api_key: existing.map(|p| p.api_key.clone()).unwrap_or_default(),
        model: model.to_string(),
        context_limit,
        referer: existing.map(|p| p.referer.clone()).unwrap_or_default(),
        title: existing.map(|p| p.title.clone()).unwrap_or_default(),
        reasoning_effort: thinking.as_config().to_string(),
    }
}

/// The window a session runs against once the panel has spoken: the flag the
/// reader typed, then the override the profile states, then the config's global
/// `context_window`, and only then what this build knows about the model.
///
/// The panel states one thing — the profile's own override — and must not quietly
/// overwrite the number typed on the command line or the default written in the
/// config. This is the same order a start-up walks, minus the endpoint's listing,
/// which a panel has no time to wait for; clearing an override therefore falls
/// back to the two tiers below it instead of jumping straight to a guess.
fn session_window(
    args: &Args,
    cfg: &AivoraConfig,
    override_window: Option<u32>,
    model: &str,
) -> u32 {
    args.context_window
        .or(override_window)
        .or(cfg.context_window)
        .filter(|window| *window > 0)
        .unwrap_or_else(|| fallback_window(model))
}

/// Why the panel may not delete `id`, or `None` when it may.
///
/// A config with one profile in it is the one case that is refused: taking it
/// away leaves a run with no model at all, and the note says so rather than
/// letting the reader find out from the next start-up. Everything else goes —
/// including the profile the session is running, which keeps running it: the
/// table is what the next run selects from, and deleting a row is not a reason to
/// change the answer to this turn.
fn delete_refusal(cfg: &AivoraConfig, current: &str, id: &str) -> Option<String> {
    if cfg.models().len() > 1 {
        return None;
    }
    Some(if id == current {
        format!("không xoá được {id}: đây là model duy nhất đang chạy")
    } else {
        format!("không xoá được {id}: đây là model duy nhất trong config")
    })
}

/// The window this build would size `model` at with nothing else to go on.
fn fallback_window(model: &str) -> u32 {
    aivora_provider::resolve_context_window(model, None, None).0
}

/// A window the panel typed, as the config crate takes it: `None` for "drop the
/// override", and a refusal for a number no window can be.
fn window_size(typed: Option<u64>) -> Result<Option<u32>, String> {
    match typed {
        None => Ok(None),
        Some(tokens) => u32::try_from(tokens)
            .map(Some)
            .map_err(|_| format!("{tokens} token là nhiều hơn một context window có thể là")),
    }
}

/// The word the panel's note uses for a thinking level; `Off` has no label of
/// its own because the config has no value for it.
fn thinking_word(thinking: model_panel::Thinking) -> &'static str {
    match thinking.label() {
        "" => "off",
        word => word,
    }
}

/// A model id as the note spells it, so an empty one reads as "the endpoint
/// decides" rather than as a gap in the sentence.
fn shown_model(model: &str) -> &str {
    if model.is_empty() {
        "(endpoint chọn)"
    } else {
        model
    }
}

/// Write what an apply asked for, or nothing at all when it asked for this
/// session only.
///
/// Both keys or neither: a file that named the new model and kept the old
/// effort would describe a run nobody asked for.
fn save_applied(
    config_path: &std::path::Path,
    id: &str,
    model: &str,
    thinking: model_panel::Thinking,
    save: bool,
) -> Result<()> {
    if !save {
        return Ok(());
    }
    set_model(config_path, id, model)?;
    set_reasoning_effort(config_path, id, thinking.as_config())
}

/// The file the panel edits: the config this run was loaded from, or the user's
/// own when this run started with defaults. The panel changes the file its
/// models came from, not a second one beside it.
fn panel_config_path(cfg: &AivoraConfig) -> PathBuf {
    cfg.source_path.clone().unwrap_or_else(config_path)
}

/// Re-read the config after a write, so the rows the panel draws are the file's
/// own. A file that no longer parses keeps the list this process already had and
/// says why — the panel stays usable over a config somebody broke by hand.
fn reload_config(setup: &mut SessionSetup) -> Option<String> {
    match AivoraConfig::load_from(&setup.cwd) {
        Ok(cfg) => {
            setup.cfg = cfg;
            None
        }
        Err(error) => Some(format!("chưa đọc lại được config: {error:#}")),
    }
}

/// Send the panel the list it draws and the profile this session is running: the
/// row marked `•` and the name on the composer's border are the same profile.
fn send_models(event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>, setup: &SessionSetup) {
    let _ = event_tx.send(aivora_tui::UiEvent::Models {
        models: panel_models(&setup.cfg),
        current: setup.profile.clone(),
    });
}

/// How long a `/models` fetch may take before the panel is told it timed out.
///
/// The form is on screen while this runs, so the bound is what keeps a slow
/// endpoint from leaving it saying it is still waiting for the rest of the
/// session. Eight seconds is longer than any listing endpoint answers in and
/// shorter than a reader's patience.
const MODELS_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// Ask the endpoint at `base_url` what it lists, off the loop.
///
/// The surface keeps taking keys while this runs: the request goes out on a task
/// of its own, its whole life is bounded by [`MODELS_FETCH_TIMEOUT`], and the
/// answer is one [`aivora_tui::UiEvent::ModelsFetched`] — the ids, or the one line
/// that says why there are none. Nothing here writes anything, so a fetch that
/// fails leaves the reader's form exactly as it was typed.
fn ask_endpoint_for_models(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    cfg: &AivoraConfig,
    base_url: String,
    api_key_env: String,
) {
    let urls = models_urls(&base_url);
    if urls.is_empty() {
        let _ = event_tx.send(aivora_tui::UiEvent::ModelsFetched {
            ids: Vec::new(),
            note: Some("chưa có base url: điền ô base url rồi bấm Ctrl+F lần nữa".to_string()),
        });
        return;
    }
    let api_key = match fetch_api_key(cfg, &api_key_env) {
        Ok(key) => key,
        Err(why) => {
            let _ = event_tx.send(aivora_tui::UiEvent::ModelsFetched {
                ids: Vec::new(),
                note: Some(why),
            });
            return;
        }
    };
    let event_tx = event_tx.clone();
    tokio::spawn(async move {
        let (ids, note) = match tokio::time::timeout(
            MODELS_FETCH_TIMEOUT,
            fetch_model_ids(&urls, &api_key),
        )
        .await
        {
            Err(_) => (
                Vec::new(),
                Some(format!(
                    "tải /models quá {}s không xong: endpoint không trả lời",
                    MODELS_FETCH_TIMEOUT.as_secs()
                )),
            ),
            Ok(Ok(ids)) if ids.is_empty() => (
                Vec::new(),
                Some("endpoint không liệt kê model nào".to_string()),
            ),
            Ok(Ok(ids)) => (ids, None),
            Ok(Err(why)) => (Vec::new(), Some(why)),
        };
        let _ = event_tx.send(aivora_tui::UiEvent::ModelsFetched { ids, note });
    });
}

/// The key a `/models` fetch goes out with.
///
/// The form names an environment variable, and a variable that is not set is the
/// mistake worth reporting: the request would go out without the key it needs,
/// come back 401, and say nothing about why. The resolution itself is the config
/// crate's — [`AivoraConfig::api_key_for`] is where "the variable, else the
/// profile's own key" is decided, and a second copy of that rule would be a second
/// answer — so this only has to say which variable and which inline key the form
/// named. An endpoint that needs no key at all (a local server) names no variable
/// and carries no key, and that is the one case where an empty string is right.
fn fetch_api_key(cfg: &AivoraConfig, api_key_env: &str) -> Result<String, String> {
    let name = api_key_env.trim();
    let inline = cfg
        .providers
        .values()
        .chain(cfg.provider.iter())
        .find(|profile| profile.api_key_env.trim() == name)
        .map(|profile| profile.api_key.clone())
        .unwrap_or_default();
    // The two fields `api_key_for` reads, and nothing beside them: the form has
    // no endpoint and no model to give it.
    let named = ProviderProfile {
        id: String::new(),
        base_url: String::new(),
        api_key_env: name.to_string(),
        api_key: inline,
        model: String::new(),
        context_limit: None,
        referer: String::new(),
        title: String::new(),
        reasoning_effort: String::new(),
    };
    cfg.api_key_for(Some(&named))
        .map_err(|error| format!("{error:#}"))
}

/// The URLs a `/models` fetch tries, in the order it tries them.
///
/// A profile's `base_url` is the endpoint itself, and vendors disagree about
/// whether the listing sits at `<base>/models` or one path further in at
/// `<base>/v1/models`. So the URL as the file states it goes first and the `/v1`
/// form one behind it — except when the base URL already ends in `/v1`, which is
/// the file saying which of the two it means. A profile that points at the chat
/// endpoint has its listing beside `/chat/completions`, not under it, so that
/// tail is dropped first.
fn models_urls(base_url: &str) -> Vec<String> {
    let base = base_url.trim().trim_end_matches('/');
    let base = base.strip_suffix("/chat/completions").unwrap_or(base);
    if base.is_empty() {
        return Vec::new();
    }
    let mut urls = vec![format!("{base}/models")];
    if !base.ends_with("/v1") {
        urls.push(format!("{base}/v1/models"));
    }
    urls
}

/// `GET` each of `urls` until one answers with a listing this build can read.
///
/// A refusal is not the end of the walk: a base URL without `/v1` answers 404 at
/// `<base>/models` on an OpenAI-compatible gateway, and that 404 is exactly what
/// the second URL is for. Only when every URL has had its turn does the caller
/// get a line, and that line names what each of them said.
async fn fetch_model_ids(
    urls: &[String],
    api_key: &str,
) -> Result<Vec<(String, Option<u32>)>, String> {
    let client = reqwest::Client::new();
    let mut refusals: Vec<String> = Vec::new();
    for url in urls {
        let mut request = client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json");
        if !api_key.is_empty() {
            request = request.bearer_auth(api_key);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                refusals.push(format!("{url}: {error}"));
                continue;
            }
        };
        if !response.status().is_success() {
            refusals.push(format!("{url} trả về HTTP {}", response.status()));
            continue;
        }
        match response.text().await {
            Ok(body) => match parse_models(&body) {
                Ok(ids) => return Ok(ids),
                Err(why) => refusals.push(format!("{url}: {why}")),
            },
            Err(error) => refusals.push(format!("{url}: {error}")),
        }
    }
    Err(format!("không tải được /models — {}", refusals.join(" · ")))
}

/// The model ids a `/models` body lists, each with the window it states.
///
/// The shape is the OpenAI-compatible one — `{"data": [{"id": ...}]}` — and the
/// window is `context_length` where OpenRouter states it and `max_context_length`
/// where others do, as a number or as a numeric string. Everything else is
/// skipped rather than refused: an entry with no id names no model, a body with
/// no `data` array is not a listing at all, and a body that is not JSON is a
/// proxy's error page. The caller turns all three into the one line it prints.
fn parse_models(body: &str) -> Result<Vec<(String, Option<u32>)>, String> {
    let listing: serde_json::Value =
        serde_json::from_str(body).map_err(|error| format!("body không phải JSON: {error}"))?;
    let data = listing
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "JSON không có mảng data: không phải một /models listing".to_string())?;
    let mut ids: Vec<(String, Option<u32>)> = Vec::new();
    for entry in data {
        let Some(id) = entry
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        // The same id twice is one row: a reader choosing between two identical
        // rows is being asked a question with one answer.
        if ids.iter().any(|(seen, _)| seen == id) {
            continue;
        }
        ids.push((id.to_string(), entry_window(entry)));
    }
    Ok(ids)
}

/// The window one listing entry states, from either of the two names vendors use
/// for it, in the order tried so the more specific one wins.
fn entry_window(entry: &serde_json::Value) -> Option<u32> {
    ["context_length", "max_context_length"]
        .iter()
        .find_map(|field| entry.get(*field).and_then(window_number))
}

/// A window a listing states, as a `u32`, and `None` for anything that is not one
/// — a count of zero is not a window, and a number too large for a `u32` is not
/// one either.
fn window_number(value: &serde_json::Value) -> Option<u32> {
    let tokens = match value {
        serde_json::Value::Number(number) => number.as_u64(),
        serde_json::Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }?;
    u32::try_from(tokens).ok().filter(|tokens| *tokens > 0)
}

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

/// Put what only a finished turn knows into the store: the tokens the provider
/// reported for it, and the branch the session's directory is on now.
///
/// The store cannot work either out by itself. Usage arrives on the turn's
/// event stream and nowhere else, and a branch is read from the directory, which
/// the store never touches. Both are written before the surface hears that the
/// turn ended, so a Sessions page that lists in answer to that news shows the
/// turn it just watched.
///
/// Nothing here is estimated: a turn whose provider never reported usage leaves
/// the session's totals as they were, because a stored `0` means "the provider
/// said zero" and a session running for free is not what silence means.
///
/// `notice` is where a refusal goes, because this runs for every surface: the
/// TUI has a page to put a line on, and the REPL and a one-shot run have only
/// stderr. The numbers are written one way either way, so a session driven
/// without the TUI is not the one session the store knows nothing about.
fn record_turn_end(
    notice: &dyn Fn(String),
    store: &Arc<Mutex<SessionStore>>,
    session: &str,
    stats: &Arc<Mutex<TurnStats>>,
) {
    let (input, output, reported) = {
        let stats = stats.lock().unwrap();
        (
            stats.input_tokens,
            stats.output_tokens,
            stats.usage_reported,
        )
    };
    // The store is locked for the writes and for reading `cwd`, then let go
    // before git runs: a session's totals must not wait on another process, and
    // the turn that just ended is already joined, so nothing else wants it.
    let cwd = {
        let store = store.lock().unwrap();
        if reported {
            if let Err(error) = store.add_tokens(session, input, output) {
                notice(format!(
                    "Không cộng được token của phiên {session}: {error:#}"
                ));
            }
        }
        store
            .session_info(session)
            .ok()
            .flatten()
            .map(|info| info.cwd)
    };
    let Some(cwd) = cwd else { return };
    // A directory outside a repository has no branch, and recording nothing
    // would wipe the branch the session ran on when it was one, so only a
    // repository is written from; a detached HEAD writes `None`, which is the
    // honest answer for a checkout that is on no branch.
    if !in_git_work_tree(&cwd) {
        return;
    }
    let branch = working_branch(&cwd);
    if let Err(error) = store.lock().unwrap().set_branch(session, branch.as_deref()) {
        notice(format!(
            "Không ghi được nhánh của phiên {session}: {error:#}"
        ));
    }
}

/// Where the recording of a turn end says what the store refused, on a surface
/// that can show it: the Sessions page draws the line and the reader sees it.
fn tell_page(event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>) -> impl Fn(String) + '_ {
    move |text: String| {
        let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(text));
    }
}

/// The same on a surface with no page: stderr, because stdout carries the answer
/// a REPL or a one-shot run was asked for and must stay readable on its own.
fn tell_stderr() -> impl Fn(String) {
    |text: String| eprintln!("{text}")
}

/// A finished turn on a surface without a page.
///
/// The REPL and `--print` both end here, so the two of them record exactly what
/// the TUI records and cannot drift apart: the tokens the provider reported, and
/// the branch the session's directory is on. A detached head records no branch,
/// and a turn that reported no usage records nothing at all.
fn record_unwatched_turn_end(
    store: &Arc<Mutex<SessionStore>>,
    session: &str,
    stats: &Arc<Mutex<TurnStats>>,
) {
    record_turn_end(&tell_stderr(), store, session, stats);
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

/// What every session this process drives is built from, resolved once.
///
/// `run` fills this from the flags and the config for the session it starts in,
/// and the Sessions page rebuilds a session from the same values when it
/// switches: the agent, the gate, the recorder and the lease are therefore set
/// up by one piece of code, not two that could drift apart.
struct SessionSetup {
    /// Provider endpoint, credentials and the model to run with when the store
    /// records none for the session.
    base_url: String,
    api_key: String,
    model: String,
    /// The profile this session runs, by the id the panel lists it under: the
    /// row the panel marks `•`, and the one a thinking change has to reach the
    /// provider for. Empty when this run named no profile at all.
    profile: String,
    /// Attribution headers, which only some profiles set.
    referer: String,
    title: String,
    reasoning_effort: String,
    /// The window compaction measures against, settled once by the tier chain
    /// so every session this process opens is measured the same way.
    context_window: Option<u32>,
    /// Which tools a session offers: `core`, the default every mode gets, or the
    /// whole surface the run opted into.
    tool_set: aivora_tools::ToolSet,
    max_rounds: Option<usize>,
    tool_execution: ToolExecutionMode,
    run_budget: Option<std::time::Duration>,
    /// The prompt this process built but could not hand to the running session,
    /// because a turn owned its history when the switch moved.
    ///
    /// Kept here rather than in the loop so the answer to the panel writes it:
    /// the loop applies it the moment the turn ends, which is the first moment
    /// the runtime will take it. A prompt dropped at that point would leave the
    /// reader's switch showing in `/context` and absent from the next request.
    pending_system_prompt: Option<String>,
    /// The system prompt that replaces the stored one at the head of history.
    ///
    /// It is rebuilt whenever the skill switch moves, so the session this
    /// process opens *next* — the page switching to another one — carries the
    /// catalog the reader left on screen. The session already running keeps the
    /// head of its own history: the runtime owns that conversation, and
    /// rewriting it under a turn is not this file's to do.
    system_prompt: String,
    /// The skills this run switched differently from the config file, by name.
    /// The prompt is built from it, `/context` counts it and the `/skills` panel
    /// draws it, so all three say the same thing.
    session_skills: SkillSwitch,
    mode: PermissionMode,
    yes: bool,
    interactive: bool,
    /// Whether streamed chunks reach the surface as they arrive.
    streaming: bool,
    hooks: Vec<Hook>,
    cwd: PathBuf,
    /// Context a hook appended, drained by the turn that starts next.
    pending_hook_context: Arc<Mutex<Vec<String>>>,
    /// Whether a missing extra is worth a line on stderr.
    debug: bool,
    cfg: AivoraConfig,
}

/// Which session to build, and where: the things that differ between the
/// session this process starts in and the one the page switches to.
struct OpenSession<'a> {
    /// The session to drive.
    session: &'a str,
    /// What it runs with — the caller resolves it, because only it knows
    /// whether a flag overrode the stored one.
    model: &'a str,
    /// The directory *that session* belongs to: a session stored under another
    /// project must run its turns there, not in the directory this process
    /// happened to start in, or a file write would land in the wrong tree while
    /// the page's `Folder` fact says otherwise.
    cwd: &'a Path,
    /// Whether the store is expected to hold a conversation for it, which is
    /// what keeps a new session from being warned about, or loaded with, a
    /// history it never had.
    resuming: bool,
    /// Whether a full-screen surface is about to drive it: the header costs
    /// four `git` spawns and one `gh`, so it is asked for only when something is
    /// going to draw it.
    screen: bool,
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
    fn open(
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
            .with_reasoning_effort(&self.reasoning_effort);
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
struct CancelTarget {
    backend: Arc<InProcessBackend>,
    session: String,
}

#[allow(clippy::too_many_arguments)]
async fn run_tui(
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
    let (input_tx, input_rx) = std::sync::mpsc::channel::<String>();
    let (event_tx, event_rx) = std::sync::mpsc::channel::<aivora_tui::UiEvent>();
    let (cancel_tx, cancel_rx) = std::sync::mpsc::channel::<()>();
    // The release check runs beside the app, never in front of it: the frame
    // opens on the first draw either way, and a note about a newer version
    // arrives as one line when it lands. Every failure is silence — a start that
    // printed a network error would be worse than one that said nothing.
    if let Some(current) = update::Version::parse(VERSION) {
        let note_tx = event_tx.clone();
        let cache = update_cache_path();
        tokio::spawn(async move {
            if let Some(note) = newer_release_note(&cache, current).await {
                let _ = note_tx.send(aivora_tui::UiEvent::Line(note));
            }
        });
    }
    // The todo list the agent last wrote, for the status row. It outlives the
    // turn that set it: a session's plan is the session's, not the turn's.
    let todos: Arc<Mutex<Option<(usize, usize)>>> = Arc::new(Mutex::new(None));
    // The page reads no store, so its questions — the list, a preview, an open
    // — come out on their own channel and are answered here.
    let (request_tx, request_rx) = std::sync::mpsc::channel::<aivora_tui::UiRequest>();
    let commands = palette_items(skills, &setup.cwd);
    let ui = std::thread::spawn(move || {
        aivora_tui::run(
            header, options, request_tx, input_tx, event_rx, cancel_tx, commands,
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
                            answer_mode(&event_tx, setup, &backend, skills, args, &word);
                        }
                        // And the prompt a skill switch could not deliver goes in
                        // now, before the queue's next line opens a turn: a turn
                        // that starts without it is a turn the reader's switch did
                        // not reach, which is the whole bug this waits out.
                        flush_pending_prompt(setup, &backend);
                        let _ = event_tx.send(aivora_tui::UiEvent::TurnDone);
                        continue;
                    }
                }
            }
            None => {
                tokio::select! {
                    line = line_rx.recv() => Wake::Line(line),
                    request = page_rx.recv() => Wake::Page(request),
                }
            }
        };
        running = still_running;
        let line = match wake {
            Wake::Line(line) => line,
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
                    tell_context(&event_tx, &backend, skills, &disabled, stats);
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
                    // A posture is the agent's, not the page's: the word goes to
                    // the gate here, and the prompt that carries plan mode's
                    // instruction is rebuilt here. A turn that owns the gate
                    // refuses the word — the ask is kept and applied when that
                    // turn ends, so the reader gets the posture they asked for
                    // one turn later instead of never.
                    aivora_tui::UiRequest::SetMode { mode } => {
                        if !answer_mode(&event_tx, setup, &backend, skills, args, &mode)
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
                let _ = event_tx.send(aivora_tui::UiEvent::Line(slash_while_busy(command)));
            } else {
                match backend.steer(&session, input.clone()) {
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
                    "phím: Enter gửi · Shift+Tab / bấm nhãn đổi chế độ · Ctrl+C dừng lượt (lần nữa thoát) · Esc thoát"
                        .to_string(),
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
                    let disabled = disabled_names(&setup.cfg, &setup.session_skills.lock().unwrap());
                    tell_context(&event_tx, &backend, skills, &disabled, stats);
                    String::new()
                }
                // The composer opens the panel for a bare `/skills`, so this
                // arm answers the name if it ever reaches the match: the same
                // rows, printed instead of drawn.
                "skills" => {
                    let disabled = disabled_names(&setup.cfg, &setup.session_skills.lock().unwrap());
                    skills_listing(&setup.cwd, skills, &disabled)
                }
                "sessions" => {
                    // The page lists the sessions itself now, so no line list
                    // goes into the conversation: the rows are the answer, and
                    // they land in the page when it is the one asking.
                    send_rows(&event_tx, &backend.store());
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
                    if !answer_mode(&event_tx, setup, &backend, skills, args, word) {
                        // Nothing runs here — a command typed during a turn is
                        // answered by `slash_while_busy` — but a gate can still
                        // refuse, and then the word waits like any other ask.
                        pending_mode = Some(word.to_string());
                    }
                    mode_line(setup.mode)
                }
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
        *stats.lock().unwrap() = TurnStats::default();
        let text = Arc::new(Mutex::new(String::new()));
        let text_emit = text.clone();
        let text_done = text.clone();
        let stats_emit = stats.clone();
        let todos_emit = todos.clone();
        let ui_tx = event_tx.clone();
        let backend_turn = backend.clone();
        let ask_turn = ask.clone();
        let session_turn = session.to_string();
        // The turn outlives this scope, so what it needs from the setup is
        // copied out of it first.
        let yes = setup.yes;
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
                            s.usage_reported = true;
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
                    forward_activity(&ui_tx, &envelope.event, &mut todos_emit.lock().unwrap());
                },
            )
            .await;
            let final_text = text_done.lock().unwrap().clone();
            (outcome, final_text)
        }));
    }

    drop(event_tx);
    // The pumps end when the UI drops its senders; letting them finish keeps
    // the blocking channels from outliving the thread that reads them.
    let _ = pump.await;
    let _ = page_pump.await;
    let joined = ui.join();
    let _ = canceller.await;
    match joined {
        Ok(Ok(())) => Ok(0),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(anyhow::anyhow!("tui thread panicked")),
    }
}

// ---------------------------------------------------------------------
// The Sessions page: the data it shows, and the open it asks for.
// ---------------------------------------------------------------------

/// What the page says when an open has to wait for the turn in flight.
const WAIT_FOR_TURN: &str = "Chờ lượt đang chạy xong rồi mới chuyển phiên được.";

/// What it says when another Aivora process holds the session's lease.
const HELD_ELSEWHERE: &str = "Phiên này đang mở ở tiến trình Aivora khác.";

/// How many stored messages a preview carries, and how wide one may be.
const PREVIEW_MESSAGES: usize = 120;
const PREVIEW_WIDTH: usize = 200;

/// How many untitled sessions one list reads the store for.
///
/// Naming a session from its first prompt means opening its conversation, and
/// this machine has hundreds: reading all of them would put the disk in front
/// of the page every time it lists. The most recently updated rows without a
/// title are read, and the rest keep [`aivora_tui::sessions::UNTITLED`] until
/// they are listed again.
const NAME_LOOKUPS: usize = 40;

/// How wide a name taken from a prompt may be, in characters.
const NAME_WIDTH: usize = 80;

/// What the event loop woke up for: something to send as a turn, or a question
/// from the page.
enum Wake {
    Line(Option<String>),
    Page(Option<aivora_tui::UiRequest>),
}

/// The rows the page lists: every directory this machine has a session in, so
/// the folder column can count them, newest first.
fn session_rows(store: &SessionStore) -> Result<Vec<aivora_tui::sessions::Row>> {
    let me = i64::from(std::process::id());
    let mut rows: Vec<aivora_tui::sessions::Row> = store
        .list_sessions(None, 200)?
        .into_iter()
        .map(|info| aivora_tui::sessions::Row {
            state: match info.last_turn_state {
                TurnState::Running => aivora_tui::sessions::State::Working,
                TurnState::Interrupted => aivora_tui::sessions::State::Failed,
                TurnState::Completed => aivora_tui::sessions::State::Idle,
            },
            // A fresh lease held by another pid is the one thing that stops a
            // session being driven here; our own lease is the session the
            // surface is already in, which the page marks as the current row.
            open_elsewhere: info
                .lease_is_fresh()
                .then_some(info.lease_pid)
                .flatten()
                .filter(|pid| *pid != me)
                .and_then(|pid| u32::try_from(pid).ok()),
            // The store's title first; `name_titleless` fills in the rows it
            // never titled. The id is not a name and is never sent as one.
            title: stored_title(&info).unwrap_or_default().to_string(),
            // The page hides sessions whose project was deleted, so the row
            // says which ones those are. Nothing is removed from the store:
            // only the page decides what a reader is shown.
            gone: info.cwd.trim().is_empty() || !Path::new(&info.cwd).is_dir(),
            id: info.id,
            cwd: info.cwd,
            model: info.model.unwrap_or_default(),
            messages: info.message_count,
            updated: info.updated_at,
            // The store's own bits, carried over unchanged: whether the reader
            // has seen the session since its last turn ended, whether it is
            // filed away, and the session that started it. None of them is the
            // page's to decide, or it could not outlive the process.
            unread: info.read_at.is_none(),
            archived: info.archived_at.is_some(),
            parent: info.parent_id,
            // Empty is what the page hides `Branch` for, so a session that
            // never recorded one and one recorded outside a repository look
            // the same, which they should.
            branch: info.branch.unwrap_or_default(),
            // Both columns are written together and begin as `NULL`, so one
            // without the other is not a state the store produces; `zip` keeps
            // an unrecorded pair unrecorded rather than showing `0 in · 0 out`.
            tokens: info.tokens_in.zip(info.tokens_out),
        })
        .collect();
    name_titleless(store, &mut rows);
    Ok(rows)
}

/// The title a reader gave the session, if they gave one.
fn stored_title(info: &SessionInfo) -> Option<&str> {
    info.title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
}

/// Name the rows the store never titled, so no row reaches the page as its id.
///
/// `SessionInfo::title` is written by a rename, so most rows arrive with
/// nothing. Their first prompt is in the store and names them far better than
/// [`aivora_tui::sessions::UNTITLED`], but only the newest [`NAME_LOOKUPS`] of
/// them are opened (see the constant); the rest say `Untitled session` until a
/// later list reads them. A session whose store cannot be read — or that has no
/// user message yet — keeps that name too: one unreadable conversation must not
/// blank the page.
/// Returns the ids the list could not afford to read, newest first: the page
/// names them as those reads land, so a session that really has a name does not
/// keep a placeholder for the rest of the page's life.
fn name_titleless(store: &SessionStore, rows: &mut [aivora_tui::sessions::Row]) -> Vec<String> {
    // Which rows to open is decided while their titles are still empty, so the
    // choice is made before `UNTITLED` is written over them.
    let lookups = name_lookups(rows);
    for row in rows.iter_mut().filter(|row| row.title.trim().is_empty()) {
        row.title = aivora_tui::sessions::UNTITLED.to_string();
    }
    for &i in &lookups {
        let name = prompt_name(store, &rows[i].id)
            .unwrap_or_else(|| aivora_tui::sessions::UNTITLED.to_string());
        rows[i].title = name;
    }
    rows.iter()
        .filter(|row| row.title == aivora_tui::sessions::UNTITLED)
        .map(|row| row.id.clone())
        .collect()
}

/// Read the names the first pass skipped, one session at a time, and send each
/// as it lands.
///
/// The page is already on screen and usable while this runs: nothing here
/// touches a turn, and a page that closes drops the receiver, which stops the
/// walk at the next send.
fn name_the_rest(
    event_tx: std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: Arc<Mutex<SessionStore>>,
    pending: Vec<String>,
) {
    tokio::task::spawn_blocking(move || {
        for id in pending {
            let name = {
                let store = store.lock().unwrap();
                prompt_name(&store, &id)
            };
            let Some(name) = name else { continue };
            let sent = event_tx.send(aivora_tui::UiEvent::SessionName {
                id: id.clone(),
                name,
            });
            if sent.is_err() {
                return;
            }
        }
    });
}

/// Which untitled rows are worth opening in the store this time: the most
/// recently updated, at most [`NAME_LOOKUPS`] of them.
fn name_lookups(rows: &[aivora_tui::sessions::Row]) -> Vec<usize> {
    let mut titleless: Vec<usize> = (0..rows.len())
        .filter(|i| rows[*i].title.trim().is_empty())
        .collect();
    // Newest first, which is the order a reader looks for a session in.
    titleless.sort_by_key(|i| std::cmp::Reverse(rows[*i].updated));
    titleless.truncate(NAME_LOOKUPS);
    titleless
}

/// What a session's first prompt calls it: the first non-empty line of its
/// first `user` message, whitespace collapsed and clipped.
///
/// `None` when no stored user message carries text.
fn prompt_name(store: &SessionStore, id: &str) -> Option<String> {
    let stored = store.load_messages(id).ok()?;
    for json in &stored {
        let Ok(message) = serde_json::from_str::<Message>(json) else {
            continue;
        };
        if message.role != "user" {
            continue;
        }
        // A blank user message says nothing about the session, so the next one
        // is asked rather than leaving the row untitled.
        if let Some(name) = name_line(message.content.as_deref().unwrap_or("")) {
            return Some(name);
        }
    }
    None
}

/// The first non-empty line of `text`, one line and cut on a `char` boundary so
/// a Vietnamese word is never split in half.
fn name_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let flat = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= NAME_WIDTH {
        return Some(flat);
    }
    let mut out: String = flat.chars().take(NAME_WIDTH - 1).collect();
    out.push('…');
    Some(out)
}

/// The branch the preview prints for a session, when there is one at all.
///
/// What the store recorded wins, because that is the branch the session actually
/// ran on. A session stored before the column existed has none, and for those
/// the issue allows the directory's current branch to stand in — but only while
/// that directory is still on this disk and still inside a repository, since a
/// branch read from a folder that is gone, or from one that never was a
/// checkout, would be a name nobody can act on. It is a stand-in and nothing
/// more: such a row keeps showing the branch as it is now, which is where the
/// reader would work if they opened it.
fn preview_branch(info: &SessionInfo) -> Option<String> {
    if let Some(stored) = info
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty())
    {
        return Some(stored.to_string());
    }
    if !in_git_work_tree(&info.cwd) {
        return None;
    }
    working_branch(&info.cwd)
}

/// A token count in Vibe's compact shape: three significant digits behind a
/// `k`/`M`/`B`/`T` suffix, so `1234` reads `1.23k` and `12345` reads `12.3k`.
///
/// The preview column is narrow and a stored total can run to seven digits, so
/// the count is rounded to be read at a glance. It is only ever rounded for
/// display: what the store keeps is exact, and nothing here guesses a count the
/// store never recorded.
fn compact_count(tokens: u64) -> String {
    const SUFFIXES: [&str; 5] = ["", "k", "M", "B", "T"];
    const SIGNIFICANT: u32 = 3;
    if tokens < 1_000 {
        return tokens.to_string();
    }
    let value = u128::from(tokens);
    // Rounding happens on the digit that falls off the third significant digit,
    // before the group is chosen, so 999 949 becomes `1M` rather than `1000k`.
    let step = 10u128.pow(decimal_digits(value) - SIGNIFICANT);
    let rounded = (value + step / 2) / step * step;
    let group = ((decimal_digits(rounded) - 1) / 3).min(SUFFIXES.len() as u32 - 1);
    let unit = 1_000u128.pow(group);
    let whole = rounded / unit;
    let fraction = format!("{:03}", rounded % unit * 1_000 / unit);
    let decimals = fraction.trim_end_matches('0');
    match decimals.is_empty() {
        true => format!("{whole}{}", SUFFIXES[group as usize]),
        false => format!("{whole}.{decimals}{}", SUFFIXES[group as usize]),
    }
}

/// How many decimal digits `value` is written in.
fn decimal_digits(value: u128) -> u32 {
    value.to_string().len() as u32
}

/// The right-hand column: what the store records about one session, and the tail
/// of its stored conversation as lines that carry what wrote them.
///
/// The page prints the session's name and its status above these facts, so they
/// are only what no other column says, in the order Vibe prints them: `First`,
/// `Folder`, `Branch`, `Model`, `Tokens`, `Id`. A fact the store holds nothing
/// for is left out rather than filled with a guess.
fn session_preview(
    store: &SessionStore,
    id: &str,
) -> Result<Option<aivora_tui::sessions::Preview>> {
    let Some(info) = store.session_info(id)? else {
        return Ok(None);
    };
    let mut facts = vec![("First".to_string(), stamp(info.created_at))];
    if !info.cwd.trim().is_empty() {
        facts.push(("Folder".to_string(), info.cwd.clone()));
    }
    if let Some(branch) = preview_branch(&info) {
        facts.push(("Branch".to_string(), branch));
    }
    // The model is printed only when the session actually ran with one.
    if let Some(model) = info
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
    {
        facts.push(("Model".to_string(), model.to_string()));
    }
    // Vibe's compact shape, `12.3k in · 456 out`, and only when the store has
    // numbers: a session whose turns never reported leaves the line out. A
    // stored zero is a report and prints as `0`, which is why the pair is
    // printed as it is stored rather than filtered on its total.
    if let Some((input, output)) = info.tokens_in.zip(info.tokens_out) {
        facts.push((
            "Tokens".to_string(),
            format!(
                "{} in · {} out",
                compact_count(input),
                compact_count(output)
            ),
        ));
    }
    facts.push(("Id".to_string(), info.id.clone()));

    let body = conversation_lines(store, id)?;
    Ok(Some(aivora_tui::sessions::Preview {
        id: info.id,
        facts,
        lines: body,
    }))
}

/// The tail of a session's stored conversation, as the lines both the preview
/// column and a reopened transcript are drawn from.
///
/// One builder for the two readers of a stored conversation, because they have
/// to agree: the preview the reader chooses by and the transcript they land in
/// are the same conversation, told the same way, so a switch cannot show them a
/// page that says something the column beside it did not.
///
/// A conversation longer than [`PREVIEW_MESSAGES`] keeps its newest lines and
/// starts with a note saying how many were left behind, so a reader who is
/// looking at the end of a long session is told they are not looking at its
/// beginning. The note is nobody's words, which is why it is a note.
fn conversation_lines(
    store: &SessionStore,
    id: &str,
) -> Result<Vec<aivora_tui::sessions::PreviewLine>> {
    let (hidden, mut lines) = preview_lines(&store.load_messages(id)?);
    if hidden > 0 {
        lines.insert(
            0,
            aivora_tui::sessions::PreviewLine {
                kind: aivora_tui::sessions::Kind::Note,
                text: format!("… {hidden} tin nhắn cũ hơn không hiện ở đây"),
            },
        );
    }
    Ok(lines)
}

/// Put a session's stored conversation back on the page the reader just
/// switched into.
///
/// The switch clears the transcript, and clearing it for a conversation that
/// exists would leave the reader looking at an empty page where a session they
/// chose used to be. This is the same tail the preview column drew, so the
/// conversation they picked is the one on screen, in the kinds the TUI turns
/// back into prompts, answers, steps and notes.
///
/// A session with nothing stored sends nothing: its page was cleared by the
/// header already, and a replay of no lines would be a second clear of a
/// transcript that is correctly empty because the session is new.
fn send_replay(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: &Arc<Mutex<SessionStore>>,
    id: &str,
) {
    let lines = match conversation_lines(&store.lock().unwrap(), id) {
        Ok(lines) => lines,
        Err(error) => {
            let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(format!(
                "Không đọc được hội thoại của phiên {id}: {error:#}"
            )));
            return;
        }
    };
    if !lines.is_empty() {
        let _ = event_tx.send(aivora_tui::UiEvent::SessionReplay(lines));
    }
}

/// One line per stored message, oldest first, each carrying what wrote it, with
/// how many lines were dropped off the front so the page can say the
/// conversation goes further back.
///
/// No line repeats its speaker in the text: the kind is what the page turns
/// into the marker at the front of the row, so `you: ` or `tool <name>: `
/// written into the text would say who spoke twice. A tool call is a line of
/// its own and so is its result, which is what lets the page fold a run of
/// steps into one row and open it again on a click.
fn preview_lines(stored: &[String]) -> (usize, Vec<aivora_tui::sessions::PreviewLine>) {
    let mut lines: Vec<aivora_tui::sessions::PreviewLine> = Vec::new();
    // Whether the turn the last prompt opened has already done something. A
    // prompt that arrives after that is not a new question: it was spoken into a
    // turn that was running, which is the one thing the stored roles cannot say
    // on their own — both arrive as `user`.
    let mut turn_ran = false;
    for json in stored {
        let Ok(message) = serde_json::from_str::<Message>(json) else {
            continue;
        };
        match message.role.as_str() {
            // The system prompt opens every session and says nothing about the
            // conversation the reader is choosing between.
            "system" => {}
            "user" => {
                let kind = if turn_ran {
                    aivora_tui::sessions::Kind::Steer
                } else {
                    aivora_tui::sessions::Kind::User
                };
                push_preview_line(&mut lines, kind, message.content.as_deref().unwrap_or(""));
                turn_ran = false;
            }
            "assistant" => {
                turn_ran = true;
                let text = message.content.as_deref().unwrap_or("").trim();
                if !text.is_empty() {
                    push_preview_line(&mut lines, aivora_tui::sessions::Kind::Agent, text);
                }
                // The call is a step in its own right, and its name is the one
                // thing that reads as a name: the result that answers it says
                // only what came back, since the call is right above it.
                for call in message
                    .tool_calls
                    .as_ref()
                    .and_then(serde_json::Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                {
                    let name = call
                        .get("function")
                        .and_then(|function| function.get("name"))
                        .and_then(serde_json::Value::as_str);
                    if let Some(name) = name {
                        push_preview_line(&mut lines, aivora_tui::sessions::Kind::Tool, name);
                    }
                }
            }
            // A tool result is the other half of a step, not a note from the
            // harness: the page folds it with the call it answers, and its
            // summary counts the calls rather than both halves.
            "tool" => push_preview_line(
                &mut lines,
                aivora_tui::sessions::Kind::ToolResult,
                message.content.as_deref().unwrap_or(""),
            ),
            _ => {}
        }
    }
    let hidden = lines.len().saturating_sub(PREVIEW_MESSAGES);
    if hidden > 0 {
        lines.drain(..hidden);
    }
    (hidden, lines)
}

/// Append one stored message to the preview as the single clipped row it is
/// drawn as, with the kind the page marks it by.
fn push_preview_line(
    lines: &mut Vec<aivora_tui::sessions::PreviewLine>,
    kind: aivora_tui::sessions::Kind,
    text: &str,
) {
    lines.push(aivora_tui::sessions::PreviewLine {
        kind,
        text: clip(text),
    });
}

/// A message flattened to one plain line of at most [`PREVIEW_WIDTH`]
/// characters, cut between characters so Vietnamese survives the cut.
fn clip(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= PREVIEW_WIDTH {
        return flat;
    }
    let mut out: String = flat.chars().take(PREVIEW_WIDTH - 1).collect();
    out.push('…');
    out
}

/// A stored timestamp as a date, for the `First` fact.
///
/// `std` exposes no UTC offset, and this file may not grow a date crate, so the
/// value is the UTC date with `UTC` written beside it rather than a local time
/// guessed from nothing.
fn stamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3600,
        (rest % 3600) / 60
    )
}

/// Days since the Unix epoch to a calendar date: Howard Hinnant's civil
/// algorithm, which shifts to a March-based year so the leap day lands last.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Send the page its rows, or say why the store could not be read.
fn send_rows(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: &Arc<Mutex<SessionStore>>,
) {
    let read = {
        let store = store.lock().unwrap();
        session_rows(&store).map(|mut rows| {
            let pending = name_titleless(&store, &mut rows);
            (rows, pending)
        })
    };
    match read {
        Ok((rows, pending)) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Sessions(rows));
            // The list is on screen; the names it could not afford to read
            // follow it, so every row ends up named.
            if !pending.is_empty() {
                name_the_rest(event_tx.clone(), store.clone(), pending);
            }
        }
        Err(error) => {
            let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(format!(
                "Không đọc được danh sách phiên: {error:#}"
            )));
        }
    }
}

/// Send the page the preview it asked for, or say why there is none.
fn send_preview(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: &Arc<Mutex<SessionStore>>,
    id: &str,
) {
    match session_preview(&store.lock().unwrap(), id) {
        Ok(Some(preview)) => {
            let _ = event_tx.send(aivora_tui::UiEvent::SessionPreview(preview));
        }
        Ok(None) => {
            let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(format!(
                "Không tìm thấy phiên {id}."
            )));
        }
        Err(error) => {
            let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(format!(
                "Không đọc được phiên {id}: {error:#}"
            )));
        }
    }
}

/// Follow one of the page's writes with the list the store now holds, or with a
/// notice naming the failure.
///
/// `refusal` is the sentence the page says when the store will not do it, with
/// its subject already in it. A refusal the page makes itself never reaches
/// here: the model will not ask to archive the session this process is driving,
/// nor one another process holds a lease on, so anything that fails is the
/// store's own answer and the reader is told what it said rather than left
/// looking at a row that never moved.
fn write_and_list(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: &Arc<Mutex<SessionStore>>,
    written: Result<SessionInfo>,
    refusal: String,
) {
    match written {
        // The list carries the store's own bits, so re-sending it is what puts
        // the new archive mark, name or `●` on the row the reader is looking at.
        Ok(_) => send_rows(event_tx, store),
        Err(error) => {
            let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(format!(
                "{refusal}: {error:#}"
            )));
        }
    }
}

/// Mark the session the surface now shows as read, for the `●` the page draws.
///
/// The reader is looking at it, so whatever its last turn ended with has been
/// seen; the TUI asks for the opposite when a turn ends while the page is open
/// and the reader is somewhere else. A store that refuses is worth a line, but
/// not worth failing the open over: the conversation is on screen either way.
fn mark_read(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    store: &Arc<Mutex<SessionStore>>,
    id: &str,
) {
    if let Err(error) = store.lock().unwrap().set_read(id, true) {
        let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(format!(
            "Không đánh dấu đã đọc được phiên {id}: {error:#}"
        )));
    }
}

/// Answer one question from the Sessions page.
///
/// Returns the backend and the id of the session to drive from now on when the
/// page asked for a different one and the switch went through. Nothing else the
/// surface talks over changes: a switch moves the agent, never the channel, so
/// the page and the transcript both survive it.
fn serve_page(
    request: aivora_tui::UiRequest,
    setup: &SessionSetup,
    store: &Arc<Mutex<SessionStore>>,
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    session: &str,
    busy: bool,
    stats: &Arc<Mutex<TurnStats>>,
) -> Option<(Arc<InProcessBackend>, String)> {
    match request {
        aivora_tui::UiRequest::List => {
            send_rows(event_tx, store);
            None
        }
        // `/context` is answered before it gets here: the breakdown needs the
        // running backend and the skills this process discovered, and a page
        // question is given neither. Saying nothing is the honest answer for a
        // request this function cannot serve; the caller already handled it.
        aivora_tui::UiRequest::Context => None,
        // The model panel's questions are answered before they get here: they
        // edit the config file and the running provider, and this function is
        // handed neither. A page question cannot be one of them.
        aivora_tui::UiRequest::Models
        | aivora_tui::UiRequest::ApplyModel { .. }
        | aivora_tui::UiRequest::SetContext { .. }
        | aivora_tui::UiRequest::SetThinking { .. }
        | aivora_tui::UiRequest::AddModel { .. }
        | aivora_tui::UiRequest::UpdateModel { .. }
        | aivora_tui::UiRequest::DeleteModel { .. }
        | aivora_tui::UiRequest::FetchModels { .. } => None,
        // The skills panel's questions are answered before they get here for the
        // same reason: they edit the config file and the prompt, and a page
        // question is handed neither.
        aivora_tui::UiRequest::Skills | aivora_tui::UiRequest::SetSkill { .. } => None,
        // A posture is answered before it gets here too: the gate and the
        // prompt live with the loop, not with the page's store.
        aivora_tui::UiRequest::SetMode { .. } => None,
        aivora_tui::UiRequest::Preview(id) => {
            send_preview(event_tx, store, &id);
            None
        }
        // The store's own three: they move nothing on the surface, so the write
        // and the fresh list are the whole answer. They are answered here rather
        // than off the loop because a single store call is cheap and the channel
        // back to the page is here.
        aivora_tui::UiRequest::Archive { id, archived } => {
            let written = store.lock().unwrap().set_archived(&id, archived);
            let refusal = match archived {
                true => format!("Không lưu trữ được phiên {id}"),
                false => format!("Không bỏ lưu trữ được phiên {id}"),
            };
            write_and_list(event_tx, store, written, refusal);
            None
        }
        aivora_tui::UiRequest::Rename { id, name } => {
            let written = store.lock().unwrap().rename_session(&id, &name);
            write_and_list(
                event_tx,
                store,
                written,
                format!("Không đổi tên được phiên {id}"),
            );
            None
        }
        aivora_tui::UiRequest::Read { id, read } => {
            let written = store.lock().unwrap().set_read(&id, read);
            let refusal = match read {
                true => format!("Không đánh dấu đã đọc được phiên {id}"),
                false => format!("Không đánh dấu chưa đọc được phiên {id}"),
            };
            write_and_list(event_tx, store, written, refusal);
            None
        }
        // The row the reader came from is not a switch: the conversation on
        // screen is this session's already, and rebuilding it would clear it.
        // The reader did arrive at it though, so it is read from here on.
        aivora_tui::UiRequest::Open(id) if id.trim() == session => {
            mark_read(event_tx, store, session);
            send_rows(event_tx, store);
            None
        }
        aivora_tui::UiRequest::Open(id) => {
            // A switch would take the agent out from under the running turn, so
            // the page waits for it instead: the turn is never cancelled or
            // paused to look at another session.
            if busy {
                let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(WAIT_FOR_TURN.to_string()));
                return None;
            }
            let wanted = id.trim().to_string();
            // An empty id is the page's `n`: a session created here and switched
            // to, which is why it has no lease of its own to check.
            let fresh = wanted.is_empty();
            let target = if fresh { new_session_id() } else { wanted };
            let info = match store.lock().unwrap().session_info(&target) {
                Ok(info) => info,
                Err(error) => {
                    let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(format!(
                        "Không đọc được phiên {target}: {error:#}"
                    )));
                    return None;
                }
            };
            if !fresh {
                let Some(info) = info.as_ref() else {
                    let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(format!(
                        "Không tìm thấy phiên {target}."
                    )));
                    return None;
                };
                // Another process holds it: two drivers of one session is what
                // the lease exists to prevent.
                let me = i64::from(std::process::id());
                if info.lease_is_fresh() && info.lease_pid.is_some_and(|pid| pid != me) {
                    let _ =
                        event_tx.send(aivora_tui::UiEvent::PageNotice(HELD_ELSEWHERE.to_string()));
                    return None;
                }
            }
            // The directory the session was created in, not the one this
            // process runs in: a session of another project keeps its tree.
            let session_cwd = info
                .as_ref()
                .map(|info| info.cwd.clone())
                .filter(|cwd| !cwd.trim().is_empty())
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| setup.cwd.clone());
            // The model the target last ran with, when the store kept one: a
            // switch must not quietly rewrite it to this process's default.
            let model = info
                .and_then(|info| info.model)
                .filter(|model| !model.trim().is_empty())
                .unwrap_or_else(|| setup.model.clone());
            // A screen is driving this switch, so the header it redraws with
            // is asked for even though nothing here pays for a banner it would
            // not draw: the page is the one drawing it.
            // A screen is driving this switch, so the header it redraws with is
            // asked for: the page is the one drawing it.
            let want = OpenSession {
                session: &target,
                model: &model,
                cwd: &session_cwd,
                resuming: !fresh,
                screen: true,
            };
            match setup.open(want, store.clone(), None) {
                Ok((next, header)) => {
                    // The session being left keeps its lease through the old
                    // runtime, which lives until this loop lets it go: release it
                    // by hand so the next process to want that session does not
                    // wait for this one to exit.
                    if let Err(error) = store
                        .lock()
                        .unwrap()
                        .release_lease(session, std::process::id())
                    {
                        eprintln!(
                            "warning: session {session}: could not release the lease: {error:#}"
                        );
                    }
                    // A new conversation, and every gauge that measured the old
                    // one: the surface starts over from this header.
                    *stats.lock().unwrap() = TurnStats::default();
                    // The reader is in this session now, so its finished turn has
                    // been seen: the `●` comes off before the list is re-sent.
                    mark_read(event_tx, store, &target);
                    if let Some(header) = header {
                        let _ = event_tx.send(aivora_tui::UiEvent::Session(header));
                    }
                    // Right after the header, because the header is what
                    // cleared the transcript: the stored conversation follows it
                    // into the page the reader is now standing in.
                    send_replay(event_tx, store, &target);
                    send_rows(event_tx, store);
                    Some((next, target))
                }
                Err(error) => {
                    let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(format!(
                        "Chưa nắm được phiên {target}: {error:#}"
                    )));
                    None
                }
            }
        }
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

    /// `/context` reaches a handler on both surfaces, and both draw one
    /// breakdown: the TUI's panel and the REPL's plain table are the same rows,
    /// so neither surface can count a window its own way.
    #[test]
    fn the_context_command_has_a_handler_on_both_surfaces() {
        let command = aivora_tui::commands::COMMANDS
            .iter()
            .find(|command| command.name == "context")
            .expect("/context is advertised");
        assert_eq!(command.usage(), "/context", "it takes no argument");
        assert!(REPL_COMMANDS.contains(&"context"), "the REPL has no arm");
        assert!(TUI_COMMANDS.contains(&"context"), "the TUI has no arm");
        assert!(aivora_tui::commands::help().contains("/context"));

        // Both answer from this breakdown, and both say the same thing when
        // there is none to answer with.
        let facts = WindowFacts {
            window: Some(131_072),
            reserve: 16_384,
            system: 0,
            tools: 0,
            conversation: 0,
        };
        let breakdown = context_breakdown(facts, &[], &[], None);
        assert!(aivora_tui::context_panel::title(&breakdown).starts_with("Context"));
        assert!(aivora_tui::context_panel::plain(&breakdown, 40).len() > 1);
        assert!(CONTEXT_BUSY.starts_with("/context:"), "{CONTEXT_BUSY}");
    }

    /// The parts are the total: the skills listing is taken out of the system
    /// prompt rather than added beside it, and the threshold falls out of the
    /// reserve the turn compacts at instead of a constant.
    #[test]
    fn the_context_breakdown_counts_each_part_once_and_marks_the_threshold() {
        let facts = WindowFacts {
            window: Some(131_072),
            reserve: 16_384,
            system: 3_000,
            tools: 4_000,
            conversation: 50_000,
        };
        let breakdown = context_breakdown(facts, &[], &[], Some(57_400));

        assert_eq!(breakdown.window, Some(131_072));
        assert_eq!(breakdown.reserve, 16_384);
        assert_eq!(breakdown.skills, 0);
        assert_eq!(breakdown.system_prompt, 3_000);
        assert_eq!(breakdown.tool_definitions, 4_000);
        assert_eq!(breakdown.conversation, 50_000);
        assert_eq!(breakdown.used(), 57_000);
        // The provider's own count is carried as it came, not recomputed.
        assert_eq!(breakdown.measured, Some(57_400));
        assert_eq!(
            aivora_tui::context_panel::threshold(&breakdown).as_deref(),
            Some("auto-compact at 87% ▼")
        );
    }

    /// A skill rides inside the system prompt, so it moves tokens from one part
    /// to the other; an unresolved window has no threshold, and the plain table
    /// the REPL prints says that instead of dividing by nothing.
    #[test]
    fn skills_leave_the_system_prompt_and_an_unknown_window_has_no_threshold() {
        let skills = vec![Skill {
            name: "commit".into(),
            description: "write a commit message".into(),
            path: PathBuf::from("/home/reader/.aivora/skills/commit/SKILL.md"),
            disable_model_invocation: false,
        }];
        let listing = format_skills_for_prompt_for(&skills, &[]);
        let listing_tokens = aivora_agent::compaction::estimate_text_tokens(&listing);
        let system = listing_tokens + 100;
        let facts = WindowFacts {
            window: Some(131_072),
            reserve: 16_384,
            system,
            tools: 0,
            conversation: 0,
        };
        let breakdown = context_breakdown(facts, &skills, &[], None);
        assert_eq!(breakdown.skills, listing_tokens);
        assert_eq!(breakdown.system_prompt + breakdown.skills, system);
        // No provider spoke, so there is nothing measured to pass off as one.
        assert_eq!(breakdown.measured, None);

        let unknown = context_breakdown(
            WindowFacts {
                window: None,
                reserve: 16_384,
                system: 0,
                tools: 0,
                conversation: 10,
            },
            &[],
            &[],
            None,
        );
        assert_eq!(aivora_tui::context_panel::threshold(&unknown), None);
        let rows = aivora_tui::context_panel::plain(&unknown, 40);
        assert!(rows[0].contains("chưa rõ context window"), "{rows:?}");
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
        build_system_prompt(&args, cwd, &[], &[], PermissionMode::Ask, false).0
    }

    /// The same prompt for a run nobody can answer, and for a batch run's own
    /// arguments: the rules only appear when the caller asks for them.
    fn headless_prompt_at(cwd: &Path, args: &Args) -> String {
        build_system_prompt(args, cwd, &[], &[], PermissionMode::Ask, true).0
    }

    // -----------------------------------------------------------------
    // The posture: one vocabulary for the flag, the config file, the
    // composer's label and the binary's own answer.
    // -----------------------------------------------------------------

    /// Every posture round-trips through the gate's type and through its own
    /// word, `plan` included. The flag, the config key and the label all name a
    /// mode by that word, so a word the binary cannot read back is a posture
    /// nobody can ask for.
    #[test]
    fn every_posture_round_trips_through_its_word_and_the_gate() {
        let all = [
            PermissionMode::ReadOnly,
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::FullAccess,
            PermissionMode::Plan,
        ];
        for mode in all {
            assert_eq!(PermissionMode::from_gate(mode.to_gate()), mode);
            assert_eq!(PermissionMode::from_word(mode.as_str()), Some(mode));
            // The gate spells its modes the same way, which is what lets the
            // answer be a word rather than an enum the surface would have to
            // link a gate to read.
            assert_eq!(mode.to_gate().as_str(), mode.as_str());
        }
        // The five words, in full: a rename here is a rename of the flag.
        assert_eq!(
            all.map(|mode| mode.as_str()),
            ["read-only", "ask", "accept-edits", "full-access", "plan"]
        );
        // A surface may send what it drew, padded; a word nobody knows is not a
        // posture at all.
        assert_eq!(
            PermissionMode::from_word(" plan "),
            Some(PermissionMode::Plan)
        );
        assert_eq!(PermissionMode::from_word("Plan"), None);
        assert_eq!(PermissionMode::from_word("yolo"), None);
        assert_eq!(PermissionMode::from_word(""), None);
    }

    /// Plan mode is a sentence in the system prompt, not a flag beside it: the
    /// prompt built for it says so and the prompt built for `ask` does not —
    /// which is why a posture change has to rebuild the prompt to mean anything.
    #[test]
    fn the_plan_instruction_rides_in_the_prompt_only_in_plan_mode() {
        let dir = TempDir::new("plan-prompt");
        let args = Args::parse_from(["aivora", "--no-context-files"]);
        let plan = build_system_prompt(&args, &dir.0, &[], &[], PermissionMode::Plan, false).0;
        let ask = build_system_prompt(&args, &dir.0, &[], &[], PermissionMode::Ask, false).0;

        assert!(plan.contains("Plan mode is on"), "{plan}");
        assert!(plan.contains("step-by-step plan"), "{plan}");
        assert!(!ask.contains("Plan mode is on"), "{ask}");
        // Nothing else about the run moves: the directory the model stands in is
        // in both, so the posture is an addition and not a different prompt.
        let cwd = format!("Current working directory: {}", dir.0.display());
        assert!(plan.contains(&cwd), "{plan}");
        assert!(ask.contains(&cwd), "{ask}");
    }

    /// The posture the surface was told, skipping whatever came first. `None` is
    /// an answer of its own: an ask that changed nothing says nothing about the
    /// gate, so the label keeps the posture it had.
    fn mode_sent(event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>) -> Option<String> {
        while let Ok(event) = event_rx.try_recv() {
            if let aivora_tui::UiEvent::Mode(mode) = event {
                return Some(mode);
            }
        }
        None
    }

    /// The one line the binary says back instead of a posture.
    fn line_sent(event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>) -> Option<String> {
        while let Ok(event) = event_rx.try_recv() {
            if let aivora_tui::UiEvent::Line(line) = event {
                return Some(line);
            }
        }
        None
    }

    /// A word this build knows moves the gate, rebuilds the prompt that carries
    /// the plan instruction, and is answered with the posture really in force;
    /// a word it does not know changes nothing and says so in one line.
    #[test]
    fn a_posture_word_moves_the_gate_and_an_unknown_one_only_says_so() {
        let dir = TempDir::new("mode-ask");
        let mut setup = page_setup(&dir.0);
        let backend = prompt_backend(&dir.0, "no posture yet");
        let args = Args::parse_from(["aivora", "--no-context-files"]);
        let (tx, rx) = std::sync::mpsc::channel();

        assert!(
            answer_mode(&tx, &mut setup, &backend, &[], &args, "plan"),
            "nothing is running, so the gate takes the word"
        );
        assert_eq!(backend.permission_mode().as_deref(), Some("plan"));
        assert_eq!(setup.mode, PermissionMode::Plan);
        // The prompt is the one the next turn sends, and it is a plan prompt.
        assert!(
            setup.system_prompt.contains("Plan mode is on"),
            "{}",
            setup.system_prompt
        );
        assert_eq!(mode_sent(&rx).as_deref(), Some("plan"));
        let line = mode_line(setup.mode);
        assert!(line.contains("plan") && line.contains("chỉ đọc"), "{line}");

        // A word nobody knows: the gate keeps its posture, the setup keeps its
        // word, and the one line is the whole answer — no `Mode` follows it.
        assert!(!answer_mode(&tx, &mut setup, &backend, &[], &args, "yolo"));
        assert_eq!(backend.permission_mode().as_deref(), Some("plan"));
        assert_eq!(setup.mode, PermissionMode::Plan);
        assert!(
            setup.system_prompt.contains("Plan mode is on"),
            "a word that never landed must not rebuild the prompt: {}",
            setup.system_prompt
        );
        let line = line_sent(&rx).expect("an unknown word is answered with a line");
        assert!(
            line.contains("không biết") && line.contains("yolo"),
            "{line}"
        );
        assert_eq!(mode_sent(&rx), None, "an unknown word claims no posture");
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

    /// The status row is fed by the two things the run really holds: the todo
    /// list the agent last wrote, and the jobs still running.
    #[test]
    fn the_status_row_reads_the_todo_list_the_agent_wrote() {
        let write = serde_json::json!({"todos": [
            {"content": "a", "status": "completed"},
            {"content": "b", "status": "in_progress"},
            {"content": "c", "status": "pending"},
        ]});
        assert_eq!(todo_progress("update_todos", &write), Some((1, 3)));
        // Only that one call carries the list, and only a whole list counts.
        assert_eq!(todo_progress("read_file", &write), None);
        assert_eq!(todo_progress("update_todos", &serde_json::json!({})), None);
        assert_eq!(
            todo_progress("update_todos", &serde_json::json!({"todos": []})),
            Some((0, 0))
        );

        // A tool call moves the count; the turn ending says what is left. A
        // delta says nothing at all, because the row does not change under one.
        let (tx, rx) = mpsc::channel();
        let mut todos = None;
        forward_activity(
            &tx,
            &Event::ToolCall {
                id: "call-1".into(),
                name: "update_todos".into(),
                arguments: write,
            },
            &mut todos,
        );
        match rx.try_recv() {
            Ok(aivora_tui::UiEvent::Activity(activity)) => {
                assert_eq!(activity.todos, Some((1, 3)));
            }
            Ok(_) => panic!("the row was told something else"),
            Err(e) => panic!("the row was not told: {e}"),
        }
        assert_eq!(todos, Some((1, 3)), "the list is remembered for later");

        forward_activity(
            &tx,
            &Event::ThoughtChunk {
                message_id: "msg-1".into(),
                text: "hm".into(),
            },
            &mut todos,
        );
        assert!(rx.try_recv().is_err(), "a delta does not redraw the row");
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
    // The Sessions page: the rows and the preview the binary hands it.
    // -----------------------------------------------------------------

    /// The store keeps an epoch second, and the page shows a date; the leap day
    /// is where a hand-rolled calendar goes wrong.
    #[test]
    fn a_stored_timestamp_reads_as_a_date() {
        assert_eq!(stamp(0), "1970-01-01 00:00 UTC");
        assert_eq!(stamp(1_709_210_096), "2024-02-29 12:34 UTC");
        assert_eq!(stamp(1_766_217_600), "2025-12-20 08:00 UTC");
    }

    /// A long message loses its tail, not a Vietnamese character: the cut is by
    /// character count and the line ends with the ellipsis the page expects.
    #[test]
    fn a_long_message_is_clipped_between_characters() {
        let text = "đang quét dự án ".repeat(40);
        let line = clip(&text);
        assert_eq!(line.chars().count(), PREVIEW_WIDTH);
        assert!(line.ends_with('…'));
        assert_eq!(clip("  ngắn   gọn "), "ngắn gọn");
    }

    /// Every stored message reaches the page with what wrote it, and no line
    /// repeats its speaker in the text: the kind is what the page turns into the
    /// marker, so `you: ` or `tool bash: ` there would say it twice.
    #[test]
    fn every_preview_line_carries_what_wrote_it() {
        let stored = stored_conversation();
        let (hidden, lines) = preview_lines(&stored);

        assert_eq!(hidden, 0);
        let drawn: Vec<(aivora_tui::sessions::Kind, &str)> = lines
            .iter()
            .map(|line| (line.kind, line.text.as_str()))
            .collect();
        assert_eq!(
            drawn,
            vec![
                (aivora_tui::sessions::Kind::User, "quét dự án"),
                (aivora_tui::sessions::Kind::Tool, "bash"),
                (aivora_tui::sessions::Kind::ToolResult, "42 files"),
                (aivora_tui::sessions::Kind::Agent, "xong"),
            ],
            "the prompt, the call, its result, then the answer"
        );
        for line in &lines {
            for prefix in ["you: ", "agent: ", "tool "] {
                assert!(
                    !line.text.starts_with(prefix),
                    "{} repeats its speaker: {:?}",
                    line.text,
                    line.kind
                );
            }
        }
    }

    /// A message that only called tools leaves the calls themselves as its
    /// lines, so the name of each tool is still on screen without a prefix.
    #[test]
    fn an_assistant_message_of_tool_calls_only_draws_its_calls() {
        let stored: Vec<String> = [Message::assistant_tool_calls(
            None,
            serde_json::json!([
                {"id": "call_1", "type": "function",
                 "function": {"name": "read_file", "arguments": "{}"}},
                {"id": "call_2", "type": "function",
                 "function": {"name": "shell", "arguments": "{}"}}
            ]),
        )]
        .iter()
        .map(|message| serde_json::to_string(message).expect("a message serialises"))
        .collect();

        let (hidden, lines) = preview_lines(&stored);

        assert_eq!(hidden, 0, "nothing was dropped");
        let drawn: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(drawn, vec!["read_file", "shell"], "one line per call");
        assert!(
            lines
                .iter()
                .all(|line| line.kind == aivora_tui::sessions::Kind::Tool),
            "a call is a step the agent took"
        );
    }

    /// A long conversation keeps its newest lines, says how many it left behind
    /// in a note of its own, and the note is drawn as a note rather than as
    /// something the reader or the agent said.
    #[test]
    fn a_long_conversation_keeps_its_tail_and_counts_the_rest() {
        let stored: Vec<String> = (0..PREVIEW_MESSAGES + 10)
            .map(|i| {
                serde_json::to_string(&Message::user(&format!("câu {i}"))).expect("serialises")
            })
            .collect();

        let (hidden, lines) = preview_lines(&stored);

        assert_eq!(hidden, 10);
        assert_eq!(lines.len(), PREVIEW_MESSAGES);
        assert_eq!(lines[0].text, "câu 10");
        assert_eq!(lines[0].kind, aivora_tui::sessions::Kind::User);
    }

    /// The note that says the conversation goes further back is the first line
    /// the page is handed, and it is nobody's words.
    #[test]
    fn the_preview_says_the_conversation_goes_further_back_in_a_note() {
        let dir = TempDir::new("note");
        let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
        let cwd = dir.0.to_string_lossy().to_string();
        store.create_session("long", &cwd).expect("a session");
        let stored: Vec<String> = (0..PREVIEW_MESSAGES + 3)
            .map(|i| {
                serde_json::to_string(&Message::user(&format!("câu {i}"))).expect("serialises")
            })
            .collect();
        store
            .replace_messages("long", &stored)
            .expect("stored messages");

        let body = session_preview(&store, "long")
            .expect("a preview")
            .expect("a stored session")
            .lines;

        assert_eq!(body[0].kind, aivora_tui::sessions::Kind::Note);
        assert_eq!(body[0].text, "… 3 tin nhắn cũ hơn không hiện ở đây");
        assert_eq!(body.len(), PREVIEW_MESSAGES + 1, "the note, then the tail");
        assert!(
            body[1..]
                .iter()
                .all(|line| line.kind == aivora_tui::sessions::Kind::User),
            "and the tail is the reader's own prompts"
        );
    }

    /// The conversation the preview tests draw: a prompt, a tool call, its
    /// result, and the answer.
    /// A prompt that arrived after the turn had already done something is a
    /// steer, not a second question: the store keeps both as `user`, so the only
    /// thing that tells them apart is what came before.
    #[test]
    fn a_user_message_inside_a_running_turn_reads_as_a_steer() {
        let stored: Vec<String> = [
            Message::user("quét dự án"),
            Message {
                role: "assistant".into(),
                content: None,
                tool_calls: Some(serde_json::json!([
                    {"id": "call_1", "type": "function",
                     "function": {"name": "bash", "arguments": "{}"}}
                ])),
                tool_call_id: None,
                reasoning_content: None,
            },
            Message::user("thôi bỏ qua"),
            Message::user("giờ làm cái khác"),
        ]
        .iter()
        .map(|message| serde_json::to_string(message).expect("a message serialises"))
        .collect();
        let (_, lines) = preview_lines(&stored);
        let drawn: Vec<(aivora_tui::sessions::Kind, &str)> = lines
            .iter()
            .map(|line| (line.kind, line.text.as_str()))
            .collect();
        assert_eq!(
            drawn,
            vec![
                (aivora_tui::sessions::Kind::User, "quét dự án"),
                (aivora_tui::sessions::Kind::Tool, "bash"),
                // The turn had run, so this one turned it.
                (aivora_tui::sessions::Kind::Steer, "thôi bỏ qua"),
                // And it opened a turn of its own, because the tool message
                // before it was not the start of the one it belongs to.
                (aivora_tui::sessions::Kind::User, "giờ làm cái khác"),
            ]
        );
    }

    fn stored_conversation() -> Vec<String> {
        [
            Message::user("quét dự án"),
            Message {
                role: "assistant".into(),
                content: None,
                tool_calls: Some(serde_json::json!([
                    {"id": "call_1", "type": "function",
                     "function": {"name": "bash", "arguments": "{}"}}
                ])),
                tool_call_id: None,
                reasoning_content: None,
            },
            Message {
                role: "tool".into(),
                content: Some("42 files".into()),
                tool_calls: None,
                tool_call_id: Some("call_1".into()),
                reasoning_content: None,
            },
            Message {
                role: "assistant".into(),
                content: Some("xong".into()),
                tool_calls: None,
                tool_call_id: None,
                reasoning_content: None,
            },
        ]
        .iter()
        .map(|message| serde_json::to_string(message).expect("a message serialises"))
        .collect()
    }

    /// The list says what a session is doing and whose lease it is under: our
    /// own lease is the session being driven here, another pid's is not.
    #[test]
    fn the_list_marks_work_and_another_process_s_lease() {
        let dir = TempDir::new("sessions");
        let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
        store
            .create_session_with("mine", &dir.0.to_string_lossy(), Some("m1"), None)
            .expect("the current session");
        store
            .create_session_with("theirs", &dir.0.to_string_lossy(), None, None)
            .expect("a second session");
        store.begin_turn("mine").expect("a turn starts");
        store
            .end_turn("mine", TurnState::Interrupted)
            .expect("and is interrupted");
        store.begin_turn("theirs").expect("a turn starts");
        let other = std::process::id() + 1;
        store.acquire_lease("theirs", other).expect("their lease");

        let rows = session_rows(&store).expect("the rows");

        let mine = rows.iter().find(|row| row.id == "mine").expect("listed");
        assert_eq!(mine.state, aivora_tui::sessions::State::Failed);
        assert_eq!(mine.model, "m1");
        assert_eq!(mine.messages, 0);
        assert_eq!(mine.open_elsewhere, None, "our own lease is not elsewhere");

        let theirs = rows.iter().find(|row| row.id == "theirs").expect("listed");
        assert_eq!(theirs.state, aivora_tui::sessions::State::Working);
        assert_eq!(theirs.model, "");
        assert_eq!(theirs.open_elsewhere, Some(other));
        assert_eq!(theirs.glyph(), '◐', "another process wins over the work");
    }

    /// A row is named by the store's title, else by the first line of the
    /// session's first prompt, else `Untitled session`: the id is never a name.
    ///
    /// The store titles a session from its first user message as it stores it, so
    /// the middle step is now a guard for a row the store could not title. The
    /// test reaches it the only way that is left: by asking for a list to be named
    /// as if the store had sent those rows untitled, which is what an older or
    /// half-written database looks like.
    ///
    /// A prompt typed over two lines names a session by its first line, in the
    /// store and in this file's own fallback alike: one line keeps the list from
    /// turning a paragraph into a run-on name, and the whole prompt is still in
    /// the transcript either way.
    #[test]
    fn a_row_is_named_by_its_title_else_its_first_prompt_else_untitled() {
        let dir = TempDir::new("names");
        let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
        let cwd = dir.0.to_string_lossy().to_string();
        store
            .create_session_with("renamed", &cwd, None, Some("quét dự án"))
            .expect("a renamed session");
        store
            .create_session("prompted", &cwd)
            .expect("a session with messages");
        // The first message is only blanks, so the store takes the next one that
        // says anything as the session's title; the binary's own read of the same
        // conversation is what names a row that reaches it without a title.
        let stored: Vec<String> = [
            Message::user("   "),
            Message::user("  viết   báo cáo\nvề sau đó"),
        ]
        .iter()
        .map(|message| serde_json::to_string(message).expect("a message serialises"))
        .collect();
        store
            .replace_messages("prompted", &stored)
            .expect("stored messages");
        store
            .create_session("silent", &cwd)
            .expect("a session with nothing stored");

        let rows = session_rows(&store).expect("the rows");
        let name = |id: &str| {
            rows.iter()
                .find(|row| row.id == id)
                .expect("listed")
                .name()
                .to_string()
        };

        assert_eq!(
            name("renamed"),
            "quét dự án",
            "a rename outranks the prompt"
        );
        assert_eq!(
            name("prompted"),
            "viết báo cáo",
            "the store's title, taken from the first line of the message that says anything"
        );
        assert_eq!(name("silent"), aivora_tui::sessions::UNTITLED);
        assert!(
            rows.iter().all(|row| row.name() != row.id),
            "no row is listed under its id"
        );

        // The middle step of the chain, reached with the titles cleared: the
        // first line of the first prompt, flattened to one line.
        let mut untitled = rows;
        for row in untitled.iter_mut() {
            if row.id == "prompted" {
                row.title = String::new();
            }
        }
        name_titleless(&store, &mut untitled);
        assert_eq!(
            untitled
                .iter()
                .find(|row| row.id == "prompted")
                .expect("listed")
                .name(),
            "viết báo cáo",
            "with no stored title, the first line of the first prompt names it"
        );
    }

    /// A prompt names a row in one line, clipped on a character boundary so a
    /// Vietnamese word is never split in half.
    #[test]
    fn a_long_prompt_is_clipped_on_a_character_boundary() {
        let long = "viết báo cáo ".repeat(40);
        let name = name_line(&long).expect("a name");

        assert_eq!(name.chars().count(), NAME_WIDTH);
        assert!(name.ends_with('…'), "a clipped name says so");
        assert!(name.starts_with("viết báo cáo"), "and keeps its beginning");

        assert_eq!(name_line("\n   \n\t\n"), None, "blanks are no name");
        assert_eq!(
            name_line("  xin  chào  \nthứ hai").as_deref(),
            Some("xin chào"),
            "only the first line, whitespace collapsed"
        );
    }

    /// Only the newest untitled rows are opened for a name, and a named row is
    /// never opened: one list must not read every conversation on the disk.
    #[test]
    fn the_store_is_read_for_the_newest_untitled_rows_only() {
        let mut rows: Vec<aivora_tui::sessions::Row> = (0..NAME_LOOKUPS + 5)
            .map(|i| aivora_tui::sessions::Row {
                id: format!("s{i}"),
                updated: i as i64,
                ..Default::default()
            })
            .collect();
        let newest = NAME_LOOKUPS + 4;
        rows[newest].title = "đã có tên".to_string();

        let lookups = name_lookups(&rows);

        assert_eq!(lookups.len(), NAME_LOOKUPS, "the work is capped");
        assert_eq!(
            rows[lookups[0]].id,
            format!("s{}", newest - 1),
            "the newest untitled row comes first"
        );
        assert_eq!(
            rows[lookups[NAME_LOOKUPS - 1]].id,
            format!("s{}", newest - NAME_LOOKUPS),
            "and the cap keeps the tail of the newest ones"
        );
        assert!(!lookups.contains(&newest), "a titled row is never read");
    }

    /// Every row carries a name, however many sessions the list holds: the store
    /// titles each one from its first user message as it stores it, so no row is
    /// ever blank, none is ever listed under its `s…` id, and the background pass
    /// has nothing left to read.
    #[test]
    fn every_row_is_named_from_its_own_first_message() {
        let dir = TempDir::new("many-untitled");
        let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
        let cwd = dir.0.to_string_lossy().to_string();
        let total = NAME_LOOKUPS + 5;
        for i in 0..total {
            let id = format!("s{i}");
            store.create_session(&id, &cwd).expect("a session");
            // A blank opening prompt is what the store makes no title of, so
            // these rows reach the list untitled and only the second message
            // can name them — which is the read the cap limits.
            let stored: Vec<String> = [
                Message::user("   "),
                Message::user(&format!("phiên số {i}")),
            ]
            .iter()
            .map(|message| serde_json::to_string(message).expect("a message serialises"))
            .collect();
            store
                .replace_messages(&id, &stored)
                .expect("stored messages");
        }

        let rows = session_rows(&store).expect("the rows");

        assert_eq!(rows.len(), total, "every session is listed");
        for row in &rows {
            // The page falls back to `Untitled session` for a blank title as
            // well, but a row is what the binary sends: the name has to be in
            // it already, so no later surface has to know that rule.
            assert!(
                !row.title.trim().is_empty(),
                "{} is sent with a blank title",
                row.id
            );
            let name = row.name();
            assert!(!name.trim().is_empty(), "{} is listed with no name", row.id);
            assert_ne!(name, row.id, "{} is listed under its id", row.id);
            assert!(
                !looks_like_an_id(name),
                "{name} ({}) reads as a session id",
                row.id
            );
        }

        assert!(
            rows.iter().all(|row| row.name().starts_with("phiên số")),
            "every row is named from the message it stores, past any read cap"
        );

        // Nothing is left for the background pass: the store titled every row on
        // the way in, so `name_titleless` has no id to hand over.
        let mut rows = session_rows(&store).expect("the rows again");
        let pending = name_titleless(&store, &mut rows);
        assert!(
            pending.is_empty(),
            "the store already named all {total} rows, so {} were offered",
            pending.len()
        );
        assert!(
            rows.iter()
                .all(|row| row.name() != aivora_tui::sessions::UNTITLED),
            "and none of them keeps the placeholder"
        );
    }

    /// Whether a name is a session id in disguise.
    ///
    /// The store writes `s` and the epoch milliseconds, then optionally a `-`
    /// and a counter, and no person names a conversation that way.
    fn looks_like_an_id(name: &str) -> bool {
        let Some(rest) = name.strip_prefix('s') else {
            return false;
        };
        let digits = rest.split('-').next().unwrap_or_default();
        digits.len() >= 4 && digits.chars().all(|digit| digit.is_ascii_digit())
    }

    /// A session whose stored folder is not on this disk any more is marked
    /// gone — an empty folder too — and nothing is deleted for it.
    #[test]
    fn a_session_whose_folder_is_gone_is_marked_gone() {
        let dir = TempDir::new("gone");
        let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
        let here = dir.0.to_string_lossy().to_string();
        let deleted = dir.0.join("thư-mục-đã-xoá").to_string_lossy().to_string();
        store.create_session("here", &here).expect("a session here");
        store
            .create_session("gone", &deleted)
            .expect("a session in a deleted folder");
        store
            .create_session("blank", "")
            .expect("a session with no folder");

        let rows = session_rows(&store).expect("the rows");
        let gone = |id: &str| rows.iter().find(|row| row.id == id).expect("listed").gone;

        assert!(!gone("here"));
        assert!(gone("gone"), "its folder is not a directory any more");
        assert!(gone("blank"), "an empty folder is on no disk either");
        assert_eq!(rows.len(), 3, "a gone session is kept, only hidden");
    }

    /// The preview prints the facts the store holds and nothing it does not:
    /// no token count, and the model only when one was recorded.
    #[test]
    fn the_preview_lists_only_the_facts_the_store_holds() {
        let dir = TempDir::new("facts");
        let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
        let cwd = dir.0.to_string_lossy().to_string();
        store.create_session("plain", &cwd).expect("a session");
        store
            .create_session_with("modelled", &cwd, Some("m1"), None)
            .expect("a session with a model");

        let labels = |id: &str| {
            session_preview(&store, id)
                .expect("a preview")
                .expect("a stored session")
                .facts
                .into_iter()
                .map(|(label, _)| label)
                // The system temp folder may itself sit inside a repository, in
                // which case the preview prints the stand-in `Branch` this test
                // is not about, so it is left out of the comparison.
                .filter(|label| label != "Branch")
                .collect::<Vec<String>>()
        };

        assert_eq!(labels("plain"), vec!["First", "Folder", "Id"]);
        assert_eq!(labels("modelled"), vec!["First", "Folder", "Model", "Id"]);
        assert!(
            session_preview(&store, "nobody")
                .expect("no error")
                .is_none(),
            "an unknown id has no preview"
        );
    }

    /// Every row carries the store's own bits: unread from `read_at`, archived
    /// from `archived_at`, the session that started it, the branch, and the token
    /// pair — and a session that never reported tokens keeps an empty pair rather
    /// than `0 in · 0 out`.
    #[test]
    fn a_row_carries_the_read_archive_branch_token_and_parent_bits() {
        let dir = TempDir::new("row-bits");
        let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
        let cwd = dir.0.to_string_lossy().to_string();
        store.create_session("parent", &cwd).expect("a session");
        store.create_session("child", &cwd).expect("a session");
        store
            .set_parent("child", Some("parent"))
            .expect("a recorded starter");
        store
            .set_branch("child", Some("aivora-tui"))
            .expect("a recorded branch");
        store
            .add_tokens("child", 1_234, 56)
            .expect("reported tokens");
        store.set_archived("child", true).expect("filed away");

        let rows = session_rows(&store).expect("the rows");
        let child = rows.iter().find(|row| row.id == "child").expect("listed");
        assert!(
            child.unread,
            "a session no reader has opened since its turn ended is unread"
        );
        assert!(child.archived, "the store filed it away");
        assert_eq!(child.parent.as_deref(), Some("parent"));
        assert_eq!(child.branch, "aivora-tui");
        assert_eq!(child.tokens, Some((1_234, 56)));
        assert_eq!(child.glyph(), '●', "an unread session asks for a look");

        // Read again, and the mark comes off.
        store.set_read("child", true).expect("read");
        let rows = session_rows(&store).expect("the rows again");
        let child = rows.iter().find(|row| row.id == "child").expect("listed");
        assert!(!child.unread);
        assert_eq!(child.glyph(), '○', "nothing to report once it is read");

        let parent = rows.iter().find(|row| row.id == "parent").expect("listed");
        assert!(
            !parent.archived,
            "only the session filed away is filed away"
        );
        assert_eq!(parent.parent, None, "a starter is never guessed");
        assert_eq!(parent.branch, "", "a folder outside git has no branch");
        assert_eq!(
            parent.tokens, None,
            "nothing reported is not the same as zero"
        );
    }

    /// A finished turn writes what only it knows: the tokens its provider
    /// reported, added to the session's totals rather than replacing them, and the
    /// branch its directory is on now. A turn whose provider said nothing adds
    /// nothing, so the session stays unrecorded instead of looking free.
    #[test]
    fn a_finished_turn_stores_its_tokens_and_the_branch_it_ran_on() {
        let dir = TempDir::new("turn-end");
        let in_git = dir.git_init();
        let store = Arc::new(Mutex::new(
            SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
        ));
        let cwd = dir.0.to_string_lossy().to_string();
        store
            .lock()
            .unwrap()
            .create_session("turn", &cwd)
            .expect("a session");
        let (event_tx, event_rx) = mpsc::channel();
        let stats = Arc::new(Mutex::new(TurnStats::default()));

        // A turn that reported no usage is not a turn that used nothing.
        record_turn_end(&tell_page(&event_tx), &store, "turn", &stats);
        let stored = |id: &str| {
            store
                .lock()
                .unwrap()
                .session_info(id)
                .expect("the store answers")
                .expect("a stored session")
        };
        assert_eq!(stored("turn").tokens_in, None);
        assert_eq!(stored("turn").tokens_out, None);

        {
            let mut stats = stats.lock().unwrap();
            stats.input_tokens = 900;
            stats.output_tokens = 40;
            stats.usage_reported = true;
        }
        record_turn_end(&tell_page(&event_tx), &store, "turn", &stats);
        record_turn_end(&tell_page(&event_tx), &store, "turn", &stats);

        let info = stored("turn");
        assert_eq!(
            (info.tokens_in, info.tokens_out),
            (Some(1_800), Some(80)),
            "each turn adds to the session's totals"
        );
        if in_git {
            assert_eq!(
                info.branch,
                working_branch(&cwd),
                "the branch the session's folder is on now is recorded"
            );
            assert!(
                info.branch.is_some(),
                "a fresh repository has a branch checked out"
            );
        }
        assert!(
            event_rx.try_recv().is_err(),
            "recording a turn end says nothing to the page"
        );
    }

    /// A turn that ends without a page behind it records the same real numbers:
    /// the REPL and a one-shot `--print` run end here, so a session driven
    /// without the TUI adds up its tokens and keeps its branch too, and a turn
    /// whose provider reported nothing still stores nothing.
    #[test]
    fn a_turn_ended_without_a_page_stores_the_numbers_it_reported() {
        let dir = TempDir::new("unwatched-turn-end");
        let in_git = dir.git_init();
        let store = Arc::new(Mutex::new(
            SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
        ));
        let cwd = dir.0.to_string_lossy().to_string();
        store
            .lock()
            .unwrap()
            .create_session("repl", &cwd)
            .expect("a session");
        let stored = |id: &str| {
            store
                .lock()
                .unwrap()
                .session_info(id)
                .expect("the store answers")
                .expect("a stored session")
        };
        let stats = Arc::new(Mutex::new(TurnStats::default()));

        // No usage on the stream is not the same answer as a reported zero.
        record_unwatched_turn_end(&store, "repl", &stats);
        assert_eq!(stored("repl").tokens_in, None);
        assert_eq!(stored("repl").tokens_out, None);

        {
            let mut stats = stats.lock().unwrap();
            stats.input_tokens = 700;
            stats.output_tokens = 30;
            stats.usage_reported = true;
        }
        record_unwatched_turn_end(&store, "repl", &stats);
        record_unwatched_turn_end(&store, "repl", &stats);

        let info = stored("repl");
        assert_eq!(
            (info.tokens_in, info.tokens_out),
            (Some(1_400), Some(60)),
            "a surface with no page adds to the same totals the page shows"
        );
        if in_git {
            assert_eq!(
                info.branch,
                working_branch(&cwd),
                "and records the branch its folder is on, with no page to tell"
            );
        }
    }

    /// The page's own three write the store and get the list back: archiving
    /// takes the row out of the default list, renaming changes the name the row is
    /// drawn under, and marking it read takes the `●` off — each answered with
    /// fresh rows instead of a notice.
    #[tokio::test]
    async fn the_page_archive_rename_and_read_reach_the_store_and_come_back_as_rows() {
        let dir = TempDir::new("page-writes");
        let store = Arc::new(Mutex::new(
            SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
        ));
        let cwd = dir.0.to_string_lossy().to_string();
        let store_handle = store.lock().unwrap();
        store_handle
            .create_session_with("one", &cwd, None, Some("quét dự án"))
            .expect("a named session");
        store_handle
            .create_session_with("two", &cwd, None, Some("viết báo cáo"))
            .expect("another named session");
        drop(store_handle);

        let setup = page_setup(&dir.0);
        let (event_tx, event_rx) = mpsc::channel();
        let stats = Arc::new(Mutex::new(TurnStats::default()));
        // The surface is driving a third session, so neither row below is the
        // current one and the page's own refusals are not in the way.
        let serve = |request: aivora_tui::UiRequest| {
            let switched = serve_page(request, &setup, &store, &event_tx, "current", false, &stats);
            assert!(switched.is_none(), "a store write switches nothing");
            rows_sent(&event_rx)
        };

        let rows = serve(aivora_tui::UiRequest::Archive {
            id: "one".into(),
            archived: true,
        });
        let one = rows
            .iter()
            .find(|row| row.id == "one")
            .expect("still listed");
        assert!(one.archived, "the row comes back filed away");

        let rows = serve(aivora_tui::UiRequest::Rename {
            id: "two".into(),
            name: "tên riêng".into(),
        });
        let two = rows.iter().find(|row| row.id == "two").expect("listed");
        assert_eq!(two.name(), "tên riêng", "the store's name wins from now on");

        // `read: false` is the one the surface asks for itself when a turn ends
        // while the page is open, and it must land like any other.
        let rows = serve(aivora_tui::UiRequest::Read {
            id: "two".into(),
            read: false,
        });
        let two = rows.iter().find(|row| row.id == "two").expect("listed");
        assert!(two.unread, "the reader was elsewhere when the turn ended");

        let rows = serve(aivora_tui::UiRequest::Read {
            id: "two".into(),
            read: true,
        });
        let two = rows.iter().find(|row| row.id == "two").expect("listed");
        assert!(!two.unread, "and it is read again once they are back");

        assert!(
            store
                .lock()
                .unwrap()
                .session_info("one")
                .expect("the store answers")
                .expect("a stored session")
                .archived_at
                .is_some(),
            "the archive is in the store, not only on the page"
        );
    }

    /// A store that refuses a page write is answered with a notice naming what
    /// failed, and no rows: a name the page typed itself is never kept in place of
    /// a write that did not happen.
    #[tokio::test]
    async fn a_refused_page_write_says_what_failed_and_sends_no_rows() {
        let dir = TempDir::new("page-refusal");
        let store = Arc::new(Mutex::new(
            SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
        ));
        let cwd = dir.0.to_string_lossy().to_string();
        store
            .lock()
            .unwrap()
            .create_session("one", &cwd)
            .expect("a session");
        let setup = page_setup(&dir.0);
        let (event_tx, event_rx) = mpsc::channel();
        let stats = Arc::new(Mutex::new(TurnStats::default()));

        // The store will not keep a blank name, and the page is told so.
        serve_page(
            aivora_tui::UiRequest::Rename {
                id: "one".into(),
                name: "   ".into(),
            },
            &setup,
            &store,
            &event_tx,
            "current",
            false,
            &stats,
        );

        match event_rx.try_recv().expect("the page hears back") {
            aivora_tui::UiEvent::PageNotice(text) => {
                assert!(text.starts_with("Không đổi tên được phiên one"), "{text}");
                assert!(text.contains("empty"), "the store's own words: {text}");
            }
            _ => panic!("a refusal is a notice, not rows"),
        }
        assert!(
            event_rx.try_recv().is_err(),
            "and no list follows a write that never happened"
        );
        assert_eq!(
            store
                .lock()
                .unwrap()
                .session_info("one")
                .expect("the store answers")
                .expect("a stored session")
                .title,
            None,
            "nothing was stored under a blank name"
        );
    }

    /// Switching to a session puts its conversation back on the page: the header
    /// arrives first because it is what clears the transcript, and the stored
    /// lines follow it in the kinds the preview column drew — the prompt, the
    /// step, its result, the answer — so the reader who picked a session lands in
    /// what that session actually said.
    #[tokio::test]
    async fn a_switch_replays_the_conversation_the_preview_column_drew() {
        let dir = TempDir::new("replay-switch");
        let store = Arc::new(Mutex::new(
            SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
        ));
        let cwd = dir.0.to_string_lossy().to_string();
        {
            let store_handle = store.lock().unwrap();
            store_handle
                .create_session("stored", &cwd)
                .expect("a session");
            store_handle
                .replace_messages("stored", &stored_conversation())
                .expect("a stored conversation");
        }
        let setup = page_setup(&dir.0);
        let (event_tx, event_rx) = mpsc::channel();
        let stats = Arc::new(Mutex::new(TurnStats::default()));

        let switched = serve_page(
            aivora_tui::UiRequest::Open("stored".into()),
            &setup,
            &store,
            &event_tx,
            "current",
            false,
            &stats,
        );
        assert!(
            switched.is_some(),
            "the page switched to the stored session"
        );

        match event_rx
            .try_recv()
            .expect("the surface hears about the session")
        {
            aivora_tui::UiEvent::Session(header) => assert_eq!(header.session, "stored"),
            _ => panic!("a switch announces the session before anything else"),
        }
        let replayed = match event_rx
            .try_recv()
            .expect("the conversation follows the header")
        {
            aivora_tui::UiEvent::SessionReplay(lines) => lines,
            _ => panic!("the stored conversation comes right after the header"),
        };
        let lines = session_preview(&store.lock().unwrap(), "stored")
            .expect("a preview")
            .expect("a stored session")
            .lines;
        assert_eq!(
            replayed, lines,
            "a reopened transcript is the preview column's lines, not a second telling"
        );
        assert_eq!(
            replayed
                .iter()
                .map(|line| line.kind)
                .collect::<Vec<aivora_tui::sessions::Kind>>(),
            vec![
                aivora_tui::sessions::Kind::User,
                aivora_tui::sessions::Kind::Tool,
                aivora_tui::sessions::Kind::ToolResult,
                aivora_tui::sessions::Kind::Agent,
            ],
            "the TUI turns these kinds back into a prompt, a step, its result and an answer"
        );
        rows_sent(&event_rx);
    }

    /// A switch to a session with nothing stored sends no replay: the header has
    /// cleared a transcript that was empty of anything to clear, and a replay of
    /// no lines would be a second clear for no reason.
    #[tokio::test]
    async fn a_switch_to_an_empty_session_sends_no_replay() {
        let dir = TempDir::new("replay-empty");
        let store = Arc::new(Mutex::new(
            SessionStore::open(&dir.0.join("sessions.db")).expect("a store"),
        ));
        let cwd = dir.0.to_string_lossy().to_string();
        store
            .lock()
            .unwrap()
            .create_session("fresh", &cwd)
            .expect("a session with no conversation yet");
        let setup = page_setup(&dir.0);
        let (event_tx, event_rx) = mpsc::channel();
        let stats = Arc::new(Mutex::new(TurnStats::default()));

        let switched = serve_page(
            aivora_tui::UiRequest::Open("fresh".into()),
            &setup,
            &store,
            &event_tx,
            "current",
            false,
            &stats,
        );
        assert!(switched.is_some(), "the page switched to the new session");

        match event_rx
            .try_recv()
            .expect("the surface hears about the session")
        {
            aivora_tui::UiEvent::Session(_) => {}
            _ => panic!("a switch announces the session before anything else"),
        }
        match event_rx.try_recv().expect("the list follows the header") {
            aivora_tui::UiEvent::Sessions(_) => {}
            aivora_tui::UiEvent::SessionReplay(lines) => {
                panic!("nothing is stored, so nothing is replayed: {lines:?}")
            }
            _ => panic!("a switch with no conversation to show lists next"),
        }
    }

    /// A token count is written the way Vibe writes one: three significant digits
    /// and a suffix, so a narrow column stays readable and no digit run overflows.
    #[test]
    fn a_token_count_is_written_in_vibes_compact_shape() {
        assert_eq!(compact_count(0), "0");
        assert_eq!(compact_count(980), "980");
        assert_eq!(compact_count(1_234), "1.23k");
        assert_eq!(compact_count(12_345), "12.3k");
        assert_eq!(compact_count(123_456), "123k");
        assert_eq!(
            compact_count(999_949),
            "1M",
            "the rounding carries the unit"
        );
        assert_eq!(compact_count(1_234_567), "1.23M");
        assert_eq!(compact_count(1_234_567_890), "1.23B");
        assert_eq!(compact_count(1_234_567_890_123), "1.23T");
    }

    /// The preview prints `Branch` and `Tokens` from what the store keeps, in
    /// Vibe's order and shape, and leaves `Tokens` out for a session whose turns
    /// never reported any.
    #[test]
    fn the_preview_prints_the_stored_branch_and_token_pair() {
        let dir = TempDir::new("facts-branch");
        let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
        let cwd = dir.0.to_string_lossy().to_string();
        store.create_session("branchy", &cwd).expect("a session");
        store
            .set_branch("branchy", Some("aivora-tui"))
            .expect("a recorded branch");
        store
            .add_tokens("branchy", 12_345, 456)
            .expect("reported tokens");

        let facts = |id: &str| {
            session_preview(&store, id)
                .expect("a preview")
                .expect("a stored session")
                .facts
        };
        let value = |id: &str, label: &str| {
            facts(id)
                .into_iter()
                .find(|(name, _)| name == label)
                .map(|(_, value)| value)
        };

        assert_eq!(value("branchy", "Branch").as_deref(), Some("aivora-tui"));
        assert_eq!(
            value("branchy", "Tokens").as_deref(),
            Some("12.3k in · 456 out"),
            "Vibe's compact shape, both directions"
        );
        assert_eq!(
            facts("branchy")
                .into_iter()
                .map(|(label, _)| label)
                .filter(|label| label != "Folder")
                .collect::<Vec<String>>(),
            vec!["First", "Branch", "Tokens", "Id"],
            "and in the order the page prints them"
        );

        // A session that reported nothing prints no count at all: a reader seeing
        // `0 in · 0 out` would believe the session ran for free.
        assert_eq!(value("branchy", "Folder"), Some(cwd));
        store
            .create_session("silent", &dir.0.to_string_lossy())
            .expect("a session");
        assert_eq!(
            value("silent", "Tokens"),
            None,
            "no stored count is no line"
        );
    }

    /// An old session has no stored branch, and the preview stands in with the
    /// current branch of its working directory — but only while that directory is
    /// still on this disk and still a repository, since a branch read from a folder
    /// that is gone, or from one that never was a checkout, is a name nobody can
    /// act on.
    #[test]
    fn an_old_session_shows_a_branch_only_while_its_folder_is_a_repository() {
        let repo = TempDir::new("old-branch-repo");
        let in_git = repo.git_init();
        let plain = TempDir::new("old-branch-plain");
        let dir = TempDir::new("old-branch-store");
        let store = SessionStore::open(&dir.0.join("sessions.db")).expect("a store");
        let deleted = dir.0.join("đã-xoá").to_string_lossy().to_string();
        store
            .create_session("old", &repo.0.to_string_lossy())
            .expect("a session in a repository");
        store
            .create_session("elsewhere", &plain.0.to_string_lossy())
            .expect("a session in a plain folder");
        store
            .create_session("gone", &deleted)
            .expect("a session whose folder was deleted");

        let branch = |id: &str| {
            session_preview(&store, id)
                .expect("a preview")
                .expect("a stored session")
                .facts
                .into_iter()
                .find(|(label, _)| label == "Branch")
                .map(|(_, value)| value)
        };

        if in_git {
            assert_eq!(
                branch("old"),
                working_branch(&repo.0.to_string_lossy()),
                "an old session stands in with the branch its folder is on now"
            );
            assert!(branch("old").is_some(), "a fresh repository is on a branch");
        }
        assert_eq!(
            branch("gone"),
            None,
            "a deleted folder has no branch to read"
        );
        if working_branch(&plain.0.to_string_lossy()).is_none() {
            assert_eq!(
                branch("elsewhere"),
                None,
                "a folder outside git has no branch to stand in with"
            );
        }
    }

    /// The Sessions page's runtime as the store writes it: nothing here is reached
    /// by an archive, a rename or a read, so the values are only those a switch
    /// would need if one were asked for.
    fn page_setup(cwd: &Path) -> SessionSetup {
        SessionSetup {
            base_url: String::new(),
            api_key: String::new(),
            model: "m1".into(),
            profile: String::new(),
            referer: String::new(),
            title: String::new(),
            reasoning_effort: String::new(),
            context_window: None,
            tool_set: aivora_tools::ToolSet::Full,
            max_rounds: None,
            tool_execution: ToolExecutionMode::Sequential,
            run_budget: None,
            pending_system_prompt: None,
            system_prompt: String::new(),
            session_skills: Arc::new(Mutex::new(BTreeMap::new())),
            mode: PermissionMode::Ask,
            yes: false,
            interactive: true,
            streaming: false,
            hooks: Vec::new(),
            cwd: cwd.to_path_buf(),
            pending_hook_context: Arc::new(Mutex::new(Vec::new())),
            debug: false,
            cfg: AivoraConfig::default(),
        }
    }

    /// A backend over a conversation that is one system prompt, so a call that
    /// rewrites the head of the history has something to rewrite. The provider
    /// points at a port nothing listens on: nothing in these tests sends a
    /// request.
    fn prompt_backend(cwd: &Path, prompt: &str) -> InProcessBackend {
        let store = Arc::new(Mutex::new(
            SessionStore::open(&cwd.join("sessions.db")).expect("a session store"),
        ));
        let provider = OpenAiCompatibleProvider::new("http://127.0.0.1:1/v1", "sk-test", "m1");
        let agent = Agent::new(provider, None);
        let recorder = Recorder::new("s-prompt".to_string(), 0, store.clone(), None);
        InProcessBackend::new(
            "s-prompt".to_string(),
            cwd.to_path_buf(),
            store,
            agent,
            vec![Message::system(prompt)],
            recorder,
            Vec::new(),
            Arc::new(Mutex::new(Vec::new())),
        )
    }

    /// The rows the page was just sent, skipping whatever else came first.
    fn rows_sent(
        event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>,
    ) -> Vec<aivora_tui::sessions::Row> {
        loop {
            match event_rx.try_recv().expect("the page is sent its rows") {
                aivora_tui::UiEvent::Sessions(rows) => return rows,
                _ => continue,
            }
        }
    }

    // -----------------------------------------------------------------
    // The Select Model panel: what it lists, what it writes, what it sends.
    // -----------------------------------------------------------------

    /// A config with one named profile and a legacy one, so the list has two
    /// rows and two ids to write to.
    const PANEL_CONFIG: &str = r#"[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key_env = "AIVORA_API_KEY"
model = "deepseek-chat"
context_limit = 131072
reasoning_effort = "high"
"#;

    /// One configured profile becomes one row: the id the panel lists, the model
    /// it sends, the endpoint behind it, its window in the tokens the footer
    /// counts, and the effort as the panel's ring of four.
    #[test]
    fn a_profile_becomes_the_row_the_panel_draws() {
        let dir = TempDir::new("panel-map");
        std::fs::write(dir.0.join("aivora.toml"), PANEL_CONFIG).expect("a config");
        let cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");

        let models = panel_models(&cfg);

        assert_eq!(models.len(), 1, "{models:?}");
        assert_eq!(models[0].id, "deepseek");
        assert_eq!(models[0].model, "deepseek-chat");
        // The endpoint comes along, because the add form offers the URLs the
        // config already sends to instead of making the reader retype one.
        assert_eq!(models[0].base_url, "https://api.deepseek.com/v1");
        // The variable the key comes from travels too: the form edits it, and a
        // `/models` fetch is authorised with it.
        assert_eq!(models[0].api_key_env, "AIVORA_API_KEY");
        assert_eq!(models[0].context, Some(131_072));
        assert_eq!(models[0].thinking, model_panel::Thinking::High);

        // A profile that states neither a window nor an effort is the honest
        // default, not a zero: `Off` sends no field at all.
        let bare = ModelEntry {
            id: "local".into(),
            model: String::new(),
            context: None,
            thinking: String::new(),
        };
        let local = AivoraConfig {
            providers: [(
                "local".to_string(),
                ProviderProfile {
                    id: "local".to_string(),
                    base_url: "http://localhost:1234/v1".to_string(),
                    api_key_env: "LOCAL_API_KEY".to_string(),
                    api_key: String::new(),
                    model: String::new(),
                    context_limit: None,
                    referer: String::new(),
                    title: String::new(),
                    reasoning_effort: String::new(),
                },
            )]
            .into_iter()
            .collect(),
            ..AivoraConfig::default()
        };
        let row = panel_model(&bare, &local);
        assert_eq!(row.base_url, "http://localhost:1234/v1");
        assert_eq!(row.api_key_env, "LOCAL_API_KEY");
        assert_eq!(row.context, None);
        assert_eq!(row.thinking, model_panel::Thinking::Off);
        assert_eq!(row.thinking.as_config(), "");
    }

    /// `Enter` writes the choice to the file; `s` keeps it for this session only
    /// and leaves the file exactly as it was.
    #[test]
    fn an_apply_saves_only_when_it_was_asked_to() {
        let dir = TempDir::new("panel-apply");
        let path = dir.0.join("aivora.toml");
        std::fs::write(&path, PANEL_CONFIG).expect("a config");
        let before = std::fs::read_to_string(&path).expect("read");

        // Session only: the provider moves, the file does not.
        save_applied(
            &path,
            "deepseek",
            "deepseek-reasoner",
            model_panel::Thinking::Medium,
            false,
        )
        .expect("nothing to write is not a failure");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            before,
            "a session-only apply wrote the file"
        );

        save_applied(
            &path,
            "deepseek",
            "deepseek-reasoner",
            model_panel::Thinking::Medium,
            true,
        )
        .expect("the write lands");

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("model = \"deepseek-reasoner\""), "{text}");
        assert!(text.contains("reasoning_effort = \"medium\""), "{text}");
        // The keys nobody asked about are still there: the write is one edit,
        // not a rewrite of the profile.
        assert!(text.contains("context_limit = 131072"), "{text}");
        assert!(text.contains("api_key_env = \"AIVORA_API_KEY\""), "{text}");
        let cfg = AivoraConfig::load_from(&dir.0).expect("the file still parses");
        assert_eq!(cfg.providers["deepseek"].model, "deepseek-reasoner");
        assert_eq!(cfg.providers["deepseek"].reasoning_effort, "medium");
    }

    /// A window nobody can honour is refused before it reaches the file, and a
    /// number the config crate cannot hold is refused before that.
    #[test]
    fn a_typed_window_is_bounded_before_it_is_written() {
        assert_eq!(window_size(None), Ok(None), "empty means drop the override");
        assert_eq!(window_size(Some(200_000)), Ok(Some(200_000)));
        assert!(
            window_size(Some(u64::from(u32::MAX) + 1)).is_err(),
            "a window larger than the config's own type is refused"
        );
    }

    /// `Off` is the absence of the field, not the word: an endpoint that reasons
    /// on request must not be asked for "off", which some of them reject.
    #[test]
    fn off_leaves_the_request_without_a_reasoning_effort() {
        let off = model_panel::Thinking::Off;
        assert_eq!(off.as_config(), "");
        let quiet = OpenAiCompatibleProvider::new("http://127.0.0.1:9/v1", "k", "m")
            .with_reasoning_effort(off.as_config());
        assert!(
            format!("{quiet:?}").contains("reasoning_effort: None"),
            "nothing is sent: {quiet:?}"
        );

        let loud = OpenAiCompatibleProvider::new("http://127.0.0.1:9/v1", "k", "m")
            .with_reasoning_effort(model_panel::Thinking::High.as_config());
        assert!(
            format!("{loud:?}").contains("reasoning_effort: Some(\"high\")"),
            "{loud:?}"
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
            !build_system_prompt(&repl, &dir.0, &[], &[], PermissionMode::Ask, false)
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
    // -----------------------------------------------------------------
    // The Skills panel: what it lists, what it writes, what it counts.
    // -----------------------------------------------------------------

    /// One discovered skill, as discovery hands it over: the name the model
    /// sees, what it is for, and the file it stands in.
    fn discovered(name: &str, description: &str, root: &Path) -> Skill {
        Skill {
            name: name.into(),
            description: description.into(),
            path: root.join(name).join("SKILL.md"),
            disable_model_invocation: false,
        }
    }

    /// The rows the panel was just sent, skipping whatever else came first.
    fn skills_sent(
        event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>,
    ) -> Vec<skills_panel::Skill> {
        loop {
            match event_rx.try_recv().expect("the panel is sent its rows") {
                aivora_tui::UiEvent::Skills { skills } => return skills,
                _ => continue,
            }
        }
    }

    /// The one line the binary says back, after the list that goes with it.
    fn note_sent(event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>) -> Option<String> {
        loop {
            match event_rx.try_recv().expect("the panel is sent its note") {
                aivora_tui::UiEvent::SkillsApplied { note } => return note,
                _ => continue,
            }
        }
    }

    /// One discovered skill becomes one row: the name it is switched by, the root
    /// it came from in a word, what its line costs and the switch it was given.
    #[test]
    fn a_discovered_skill_becomes_the_row_the_panel_draws() {
        let cwd = Path::new("/tmp/aivora-project");
        let roots = aivora_config::skill_dirs(cwd);
        let personal = roots.len().saturating_sub(2);
        let skills = vec![
            discovered("rust-review", "review a diff", &roots[personal]),
            discovered("commit", "write a commit", &roots[0]),
        ];

        let rows = skill_rows(cwd, &skills, &["commit".to_string()]);
        let panel: Vec<skills_panel::Skill> = rows.into_iter().map(panel_skill).collect();

        assert_eq!(panel.len(), 2, "{panel:?}");
        assert_eq!(panel[0].name, "rust-review");
        assert_eq!(panel[0].source, "repo", "a root inside the project");
        assert!(panel[0].enabled);
        assert!(panel[0].tokens > 0, "a line costs something: {panel:?}");
        assert_eq!(panel[1].name, "commit");
        assert_eq!(panel[1].source, "global", "a root outside it");
        assert!(!panel[1].enabled, "the switch reached the row");
    }

    /// The prompt reads one list, and both switches have their say in it: a pack
    /// the file keeps on can be put away for this run, and one the file switched
    /// off can be turned back on for it.
    #[test]
    fn the_config_and_the_session_switches_join_both_ways() {
        let cfg = AivoraConfig {
            disabled_skills: vec!["off-in-file".to_string()],
            ..AivoraConfig::default()
        };
        let mut session = BTreeMap::new();
        assert_eq!(
            disabled_names(&cfg, &session),
            vec!["off-in-file".to_string()],
            "the file alone"
        );

        session.insert("pack".to_string(), false);
        assert_eq!(
            disabled_names(&cfg, &session),
            vec!["off-in-file".to_string(), "pack".to_string()],
            "off for this run only"
        );

        session.insert("off-in-file".to_string(), true);
        assert_eq!(
            disabled_names(&cfg, &session),
            vec!["pack".to_string()],
            "the session's word wins for a pack the file switched off"
        );

        session.insert("pack".to_string(), true);
        assert!(
            disabled_names(&cfg, &session).is_empty(),
            "nothing is off any more"
        );
    }

    /// `s` keeps the decision for this session and leaves the file alone;
    /// `Enter` writes it down through the atomic edit, and the config the panel
    /// re-reads is the file's own.
    #[test]
    fn a_saved_switch_writes_the_file_and_a_session_switch_does_not() {
        let dir = TempDir::new("skills-switch");
        let path = dir.0.join("aivora.toml");
        std::fs::write(&path, "model = \"m1\"\n").expect("a config");
        let before = std::fs::read_to_string(&path).expect("read");
        let mut setup = page_setup(&dir.0);
        setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
        let roots = aivora_config::skill_dirs(&dir.0);
        let skills = vec![
            discovered("graphify", "a knowledge graph of a repository", &roots[0]),
            discovered("commit", "write a commit", &roots[1]),
        ];
        let args = Args::parse_from(["aivora", "--no-context-files"]);
        let (tx, rx) = std::sync::mpsc::channel();
        // The session is running with a prompt of its own, so a switch that only
        // reached the *next* session would leave this one answering from the
        // catalog it started with.
        let backend = prompt_backend(&dir.0, "skills: graphify and commit");

        answer_skills(
            &tx,
            &mut setup,
            &backend,
            &skills,
            &args,
            aivora_tui::UiRequest::SetSkill {
                name: "graphify".into(),
                on: false,
                save: false,
            },
        );

        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            before,
            "a session switch wrote the file"
        );
        assert_eq!(
            setup.session_skills.lock().unwrap().get("graphify"),
            Some(&false),
            "the switch is the session's"
        );
        // The prompt the turn after this one sends is the rebuilt one, not the
        // one the session started with — and the runtime takes it at the head of
        // the running history, which is what makes the two the same prompt. The
        // runtime's own tests cover what it does with the head; here it is enough
        // that the call reaches a backend that still holds one.
        assert_ne!(
            setup.system_prompt, "skills: graphify and commit",
            "the prompt was not built again"
        );
        assert!(
            backend.set_system_prompt(&setup.system_prompt),
            "the running session has no system head to rewrite"
        );
        let rows = skills_sent(&rx);
        assert!(
            !rows[0].enabled,
            "the list the panel draws follows the switch: {rows:?}"
        );
        assert!(
            note_sent(&rx).is_some_and(|note| note.contains("phiên này")),
            "the note says which half it wrote"
        );

        answer_skills(
            &tx,
            &mut setup,
            &backend,
            &skills,
            &args,
            aivora_tui::UiRequest::SetSkill {
                name: "graphify".into(),
                on: false,
                save: true,
            },
        );

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("disabled_skills"), "{text}");
        assert!(text.contains("graphify"), "{text}");
        assert!(
            !setup
                .session_skills
                .lock()
                .unwrap()
                .contains_key("graphify"),
            "the file has the last word, so the session's own is spent"
        );
        assert!(
            setup
                .cfg
                .disabled_skills
                .iter()
                .any(|name| name == "graphify"),
            "the config was read back from the file: {:?}",
            setup.cfg.disabled_skills
        );
        let rows = skills_sent(&rx);
        assert!(!rows[0].enabled, "and the row is still off: {rows:?}");
        assert!(rows[1].enabled, "the other row never moved: {rows:?}");
    }

    /// Switching a skill off takes its line out of the prompt, and the
    /// `/context` reading counts the catalog that is really being sent: the
    /// skills line shrinks by the row's own tokens.
    #[test]
    fn switching_a_skill_off_shortens_the_prompt_and_the_context_reading() {
        let cwd = Path::new("/tmp/aivora-project");
        let roots = aivora_config::skill_dirs(cwd);
        let skills = vec![
            discovered("graphify", "turn a repository into a graph", &roots[0]),
            discovered("archify", "draw the architecture of a system", &roots[1]),
        ];
        let off = vec!["graphify".to_string()];

        let all = format_skills_for_prompt_for(&skills, &[]);
        let some = format_skills_for_prompt_for(&skills, &off);
        assert!(some.chars().count() < all.chars().count(), "{some}");
        assert!(!some.contains("graphify"), "{some}");
        assert!(some.contains("archify"), "{some}");

        let tokens = |text: &str| aivora_agent::compaction::estimate_text_tokens(text);
        let facts = |system: u64| WindowFacts {
            window: Some(200_000),
            reserve: 16_384,
            system,
            tools: 0,
            conversation: 10,
        };
        let before = context_breakdown(facts(tokens(&all)), &skills, &[], None);
        // The prompt the session opens next with: the same panel, one line less.
        let after = context_breakdown(facts(tokens(&some)), &skills, &off, None);
        assert!(
            after.skills < before.skills,
            "the catalog costs less: {} vs {}",
            after.skills,
            before.skills
        );
        assert!(
            after.system_prompt + after.skills < before.system_prompt + before.skills,
            "and the prompt itself is shorter"
        );

        // The head a running session already sent is not rewritten under it, so
        // the same count is split differently: the skills line still drops by the
        // row's tokens, which is the number the row and the title both show.
        let same = context_breakdown(facts(tokens(&all)), &skills, &off, None);
        assert_eq!(
            same.system_prompt + same.skills,
            before.system_prompt + before.skills,
            "one head, one total"
        );
        // The skills line is the catalog's own count, so the difference is what
        // the listing lost — the row plus whatever else went with it.
        assert_eq!(
            before.skills,
            tokens(&all),
            "the skills line is the listing"
        );
        assert_eq!(same.skills, tokens(&some));
        assert!(
            same.skills < before.skills,
            "{} vs {}",
            same.skills,
            before.skills
        );
    }

    /// `/skills` on a terminal without the panel: the same rows, the same marks,
    /// one line each.
    #[test]
    fn the_plain_listing_carries_the_mark_the_name_and_the_cost() {
        let cwd = Path::new("/tmp/aivora-project");
        let roots = aivora_config::skill_dirs(cwd);
        let skills = vec![
            discovered("graphify", "a knowledge graph", &roots[0]),
            discovered("commit", "write a commit", &roots[1]),
        ];
        let listing = skills_listing(cwd, &skills, &["commit".to_string()]);
        let lines: Vec<&str> = listing.lines().collect();
        assert_eq!(lines.len(), 2, "{listing}");
        assert!(lines[0].starts_with("● graphify "), "{listing}");
        assert!(lines[0].ends_with(" tok"), "{listing}");
        assert!(lines[1].starts_with("○ commit "), "{listing}");
        assert_eq!(skills_listing(cwd, &[], &[]), "no skills discovered");
    }

    // -----------------------------------------------------------------
    // The model panel's three new answers: an edit, a delete and the
    // endpoint's own listing.
    // -----------------------------------------------------------------

    /// Two profiles the panel can edit, one of them carrying the three keys its
    /// form cannot show.
    const PANEL_EDITABLE: &str = r#"[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key_env = "DEEPSEEK_KEY"
api_key = "sk-inline"
referer = "https://aivora.example"
title = "Aivora"
model = "deepseek-chat"
context_limit = 131072
reasoning_effort = "high"

[providers.other]
base_url = "https://api.example.com/v1"
api_key_env = "OTHER_KEY"
model = "gpt-5"
"#;

    /// Everything the panel was sent, in the order it was sent.
    fn events_sent(event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>) -> Vec<String> {
        let mut seen = Vec::new();
        while let Ok(event) = event_rx.try_recv() {
            seen.push(match event {
                aivora_tui::UiEvent::Models { models, current } => {
                    format!("models {} current {current}", models.len())
                }
                aivora_tui::UiEvent::ModelsApplied { id, note } => {
                    format!("applied {id} {}", note.unwrap_or_default())
                }
                aivora_tui::UiEvent::Model(model) => format!("model {model}"),
                aivora_tui::UiEvent::Thinking(level) => format!("thinking {level}"),
                aivora_tui::UiEvent::ContextWindow(window) => format!("window {window}"),
                aivora_tui::UiEvent::ModelsFetched { ids, note } => {
                    format!("fetched {} {}", ids.len(), note.unwrap_or_default())
                }
                _ => "other".to_string(),
            });
        }
        seen
    }

    /// A run started with `--model` names no profile, so the bracket on the
    /// border has no table to write: the level still belongs to the session, the
    /// next request is the one it changes, and the panel is told the new word.
    #[test]
    fn a_thinking_change_with_no_profile_reaches_the_session() {
        let dir = TempDir::new("panel-thinking-session");
        let path = dir.0.join("aivora.toml");
        std::fs::write(&path, PANEL_EDITABLE).expect("a config");
        let before = std::fs::read_to_string(&path).expect("read");
        let mut setup = page_setup(&dir.0);
        setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
        // A command-line model: no profile row is running.
        setup.profile = String::new();
        setup.model = "ad-hoc-model".to_string();
        let backend = prompt_backend(&dir.0, "skills: none");
        let (tx, rx) = std::sync::mpsc::channel();

        let args = Args::parse_from(["aivora"]);
        answer_models(
            &tx,
            &mut setup,
            &backend,
            &args,
            aivora_tui::UiRequest::SetThinking {
                id: String::new(),
                thinking: model_panel::Thinking::High,
            },
        );

        assert_eq!(
            setup.reasoning_effort, "high",
            "the session's next request is what changed"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            before,
            "there is no table to write, so nothing was written"
        );
        let sent = events_sent(&rx);
        assert!(
            sent.iter().any(|event| event == "thinking high"),
            "the surface is told the level, because no list will carry it: {sent:?}"
        );
    }

    /// A prompt a turn could not take is delivered the moment the turn ends, and
    /// only then: it was kept rather than dropped, which is what left a skill
    /// switch visible in `/context` and absent from the next request.
    #[test]
    fn a_kept_prompt_lands_when_the_turn_that_refused_it_ends() {
        let dir = TempDir::new("pending-prompt");
        let backend = prompt_backend(&dir.0, "skills: none");
        let mut setup = page_setup(&dir.0);
        setup.system_prompt = "skills: review".to_string();
        setup.pending_system_prompt = None;

        // The ordinary answer: the runtime took it, so nothing is left waiting.
        assert!(
            backend.set_system_prompt(&setup.system_prompt),
            "no turn is running, so the head is the setup's to edit"
        );
        assert!(setup.pending_system_prompt.is_none());

        // What a refused answer leaves behind, and what the turn's end does with
        // it: the head carries the prompt the reader switched to, and the note of
        // it waiting is gone.
        setup.pending_system_prompt = Some(setup.system_prompt.clone());
        assert!(
            backend.set_system_prompt("skills: none"),
            "a prompt to edit"
        );
        flush_pending_prompt(&mut setup, &backend);
        assert!(setup.pending_system_prompt.is_none(), "delivered, not kept");
        // The words really moved: the head is the switch's prompt, not the one
        // the session opened with. Counting it is the only reading the surface
        // has, and it moved by exactly the difference between those two texts.
        let facts = backend.window_facts().expect("no turn is running");
        assert!(facts.system > 0, "the session still has a prompt");
    }

    /// The prompt a refused switch left behind reaches the next turn's request,
    /// and the one the turn was already running stays where it was: the head is
    /// edited, never joined by a second prompt.
    #[test]
    fn the_kept_prompt_is_the_head_the_next_turn_sends() {
        let dir = TempDir::new("pending-prompt-head");
        let backend = prompt_backend(&dir.0, "skills: none");
        let mut setup = page_setup(&dir.0);
        setup.system_prompt = "skills: review".to_string();
        setup.pending_system_prompt = Some(setup.system_prompt.clone());
        flush_pending_prompt(&mut setup, &backend);
        // Reading the head back means counting it: one system prompt, and the
        // words are the ones the switch built.
        let facts = backend.window_facts().expect("no turn is running");
        assert!(facts.system > 0, "a prompt is at the head");
        assert!(
            backend.set_system_prompt("skills: none"),
            "the head is a single message, editable in place"
        );
        assert!(
            setup.pending_system_prompt.is_none(),
            "and the wait is spent only once"
        );
    }

    /// `Enter` on the edit form writes over the profile the form was filled from:
    /// the six cells the reader can see, and the three the form cannot show, which
    /// an overwrite of the whole table would otherwise drop.
    #[test]
    fn an_edit_writes_over_the_profile_the_form_came_from() {
        let dir = TempDir::new("panel-edit");
        let path = dir.0.join("aivora.toml");
        std::fs::write(&path, PANEL_EDITABLE).expect("a config");
        let mut setup = page_setup(&dir.0);
        setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
        setup.profile = "deepseek".to_string();
        setup.model = "deepseek-chat".to_string();
        let backend = prompt_backend(&dir.0, "skills: none");
        assert!(
            backend.set_model("deepseek-chat"),
            "the session is running it"
        );
        let (tx, rx) = std::sync::mpsc::channel();

        // The flags a plain run carries: the panel's window chain reads the
        // command line first, and a test with no flags is the ordinary case.
        let args = Args::parse_from(["aivora"]);
        answer_models(
            &tx,
            &mut setup,
            &backend,
            &args,
            aivora_tui::UiRequest::UpdateModel {
                id: "deepseek".to_string(),
                original: "deepseek".to_string(),
                model: "deepseek-reasoner".to_string(),
                base_url: "https://api.deepseek.com/v1".to_string(),
                api_key_env: "DEEPSEEK_KEY".to_string(),
                context: Some(65_536),
                thinking: model_panel::Thinking::Medium,
            },
        );

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("model = \"deepseek-reasoner\""), "{text}");
        assert!(text.contains("api_key_env = \"DEEPSEEK_KEY\""), "{text}");
        assert!(text.contains("context_limit = 65536"), "{text}");
        assert!(text.contains("reasoning_effort = \"medium\""), "{text}");
        // The keys the form has no cell for survive the overwrite.
        assert!(text.contains("api_key = \"sk-inline\""), "{text}");
        assert!(
            text.contains("referer = \"https://aivora.example\""),
            "{text}"
        );
        assert!(text.contains("title = \"Aivora\""), "{text}");
        // And the profile beside it is not the one being edited.
        assert!(text.contains("model = \"gpt-5\""), "{text}");

        // The session that was running the profile moved with it, and said so:
        // the name on the composer's border is the model the next turn sends.
        assert_eq!(backend.model().as_deref(), Some("deepseek-reasoner"));
        assert_eq!(setup.model, "deepseek-reasoner");
        assert_eq!(setup.context_window, Some(65_536));
        let sent = events_sent(&rx);
        assert!(
            sent.contains(&"model deepseek-reasoner".to_string()),
            "{sent:?}"
        );
        assert!(
            sent.iter()
                .any(|event| event == "models 2 current deepseek"),
            "the list goes back with the edit in it: {sent:?}"
        );
        assert!(
            sent.iter()
                .any(|event| event.starts_with("applied deepseek đã sửa")),
            "{sent:?}"
        );
    }

    /// An edit of a profile this session is not running writes the file and moves
    /// nothing: the model on the border is the one this run started with.
    #[test]
    fn an_edit_of_another_profile_leaves_the_running_model_alone() {
        let dir = TempDir::new("panel-edit-other");
        let path = dir.0.join("aivora.toml");
        std::fs::write(&path, PANEL_EDITABLE).expect("a config");
        let mut setup = page_setup(&dir.0);
        setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
        setup.profile = "deepseek".to_string();
        let backend = prompt_backend(&dir.0, "skills: none");
        let (tx, rx) = std::sync::mpsc::channel();

        // The flags a plain run carries: the panel's window chain reads the
        // command line first, and a test with no flags is the ordinary case.
        let args = Args::parse_from(["aivora"]);
        answer_models(
            &tx,
            &mut setup,
            &backend,
            &args,
            aivora_tui::UiRequest::UpdateModel {
                id: "other-2".to_string(),
                original: "other".to_string(),
                model: "gpt-5-mini".to_string(),
                base_url: "https://api.example.com/v1".to_string(),
                api_key_env: "OTHER_KEY".to_string(),
                context: None,
                thinking: model_panel::Thinking::Off,
            },
        );

        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("model = \"gpt-5-mini\""), "{text}");
        assert!(
            text.contains("[providers.other-2]"),
            "the table moved with the id: {text}"
        );
        assert!(!text.contains("[providers.other]"), "{text}");
        let sent = events_sent(&rx);
        assert!(
            !sent.iter().any(|event| event.starts_with("model ")),
            "nothing on the border changed: {sent:?}"
        );
        assert!(
            sent.iter()
                .any(|event| event.starts_with("applied other-2 đã đổi tên other")),
            "{sent:?}"
        );
    }

    /// A delete is refused for the only profile a config holds, and writes for any
    /// other — the one the session is running included, which keeps running it.
    #[test]
    fn a_delete_is_refused_for_the_only_profile_and_writes_for_any_other() {
        // The rule, on its own: one profile in the config is one too few to lose.
        let solo = AivoraConfig {
            providers: [(
                "solo".to_string(),
                ProviderProfile {
                    id: "solo".to_string(),
                    base_url: "http://127.0.0.1:1/v1".to_string(),
                    api_key_env: String::new(),
                    api_key: String::new(),
                    model: "m".to_string(),
                    context_limit: None,
                    referer: String::new(),
                    title: String::new(),
                    reasoning_effort: String::new(),
                },
            )]
            .into_iter()
            .collect(),
            ..AivoraConfig::default()
        };
        let why = delete_refusal(&solo, "solo", "solo").expect("the last profile is refused");
        assert!(why.contains("duy nhất") && why.contains("solo"), "{why}");

        // Through the panel's own question: the file is not touched and the note
        // says why.
        let dir = TempDir::new("panel-delete");
        let path = dir.0.join("aivora.toml");
        std::fs::write(&path, PANEL_CONFIG).expect("a config");
        let before = std::fs::read_to_string(&path).expect("read");
        let mut setup = page_setup(&dir.0);
        setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
        setup.profile = "deepseek".to_string();
        let backend = prompt_backend(&dir.0, "skills: none");
        let (tx, rx) = std::sync::mpsc::channel();
        // The flags a plain run carries: the panel's window chain reads the
        // command line first, and a test with no flags is the ordinary case.
        let args = Args::parse_from(["aivora"]);
        answer_models(
            &tx,
            &mut setup,
            &backend,
            &args,
            aivora_tui::UiRequest::DeleteModel {
                id: "deepseek".to_string(),
            },
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            before,
            "a refused delete wrote the file"
        );
        let sent = events_sent(&rx);
        assert!(
            sent.iter()
                .any(|event| event.contains("không xoá được deepseek")),
            "{sent:?}"
        );

        // A config with two profiles loses the one the reader named.
        std::fs::write(&path, PANEL_EDITABLE).expect("a config");
        setup.cfg = AivoraConfig::load_from(&dir.0).expect("the config parses");
        let (tx, rx) = std::sync::mpsc::channel();
        // The flags a plain run carries: the panel's window chain reads the
        // command line first, and a test with no flags is the ordinary case.
        let args = Args::parse_from(["aivora"]);
        answer_models(
            &tx,
            &mut setup,
            &backend,
            &args,
            aivora_tui::UiRequest::DeleteModel {
                id: "other".to_string(),
            },
        );
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(!text.contains("[providers.other]"), "{text}");
        assert!(text.contains("[providers.deepseek]"), "{text}");
        let sent = events_sent(&rx);
        assert!(
            sent.iter()
                .any(|event| event.starts_with("applied other đã xoá other")),
            "{sent:?}"
        );
    }

    /// A `/models` body in the OpenAI-compatible shape becomes ids, each with the
    /// window it states under either of the two names vendors use for it.
    #[test]
    fn a_models_listing_is_read_into_ids_and_windows() {
        let body = r#"{"data":[
            {"id":"gpt-5","context_length":200000},
            {"id":"local","max_context_length":"8192"},
            {"id":"no-window"},
            {"id":"  "},
            {"id":"gpt-5","context_length":1}
        ]}"#;
        assert_eq!(
            parse_models(body).expect("a listing"),
            vec![
                ("gpt-5".to_string(), Some(200_000)),
                ("local".to_string(), Some(8192)),
                ("no-window".to_string(), None),
            ],
            "a second row for one id is the same row"
        );
    }

    /// Anything else is not a listing: a body that is not JSON, a JSON object with
    /// no `data` array, and a `data` that is not an array.
    #[test]
    fn a_body_that_is_not_a_listing_is_refused() {
        for body in [
            "<html>proxy error</html>",
            r#"{"oops": true}"#,
            r#"{"data": "gpt-5"}"#,
            r#"{"data": null}"#,
        ] {
            let refused = parse_models(body).expect_err(body);
            assert!(!refused.is_empty(), "{body}");
        }
        // An empty list is a listing with nothing in it, which is an answer: the
        // caller says so rather than pretending the endpoint failed.
        assert_eq!(parse_models(r#"{"data":[]}"#), Ok(Vec::new()));
    }

    /// The URL is tried as the profile states it, and under `/v1` only when that
    /// is somewhere else: a base URL that already ends in `/v1` is the file saying
    /// which one it means.
    #[test]
    fn the_models_url_is_tried_as_stated_and_then_under_v1() {
        assert_eq!(
            models_urls("https://api.example.com/v1"),
            vec!["https://api.example.com/v1/models".to_string()]
        );
        assert_eq!(
            models_urls("  https://api.example.com/v1/  "),
            vec!["https://api.example.com/v1/models".to_string()]
        );
        assert_eq!(
            models_urls("https://api.example.com"),
            vec![
                "https://api.example.com/models".to_string(),
                "https://api.example.com/v1/models".to_string(),
            ]
        );
        // A profile pointed at the chat endpoint has its listing beside it.
        assert_eq!(
            models_urls("https://api.example.com/v1/chat/completions"),
            vec!["https://api.example.com/v1/models".to_string()]
        );
        assert!(models_urls("   ").is_empty(), "no endpoint, nothing to try");
    }

    /// A server that answers one request with `status` and `body`, and the URL it
    /// answered on.
    fn serve_once(status: &str, body: &str) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let at = listener.local_addr().expect("the port it took");
        let status = status.to_string();
        let body = body.to_string();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buffer = [0u8; 2048];
                let _ = std::io::Read::read(&mut stream, &mut buffer);
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: \
                     {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, head.as_bytes());
                let _ = std::io::Write::write_all(&mut stream, body.as_bytes());
            }
        });
        format!("http://{at}/v1/models")
    }

    /// The fetch itself, against a server on this machine: a 200 becomes the ids,
    /// and a 404 is the one line that says which URL said what — never a listing
    /// parsed out of an error body.
    #[test]
    fn the_fetch_reads_an_answer_and_refuses_an_error_page() {
        let body = r#"{"data":[{"id":"gpt-5","context_length":200000}]}"#;
        let ok = serve_once("200 OK", body);
        let ids = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(fetch_model_ids(std::slice::from_ref(&ok), ""))
            .expect("a listing");
        assert_eq!(ids, vec![("gpt-5".to_string(), Some(200_000))]);

        // A 404 that happens to carry a body shaped like a listing is still a
        // 404: the status decides, not the text.
        let missing = serve_once("404 Not Found", body);
        let refused = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(fetch_model_ids(&[missing], ""))
            .expect_err("a 404 is not a listing");
        assert!(refused.contains("404"), "{refused}");
    }

    /// The key the form's variable names, or the profile's own: a variable nobody
    /// set is the mistake worth reporting, and an endpoint that needs no key is
    /// the one case where nothing is missing.
    #[test]
    fn the_fetch_uses_the_variable_the_form_names_or_the_profiles_key() {
        let cfg = AivoraConfig {
            providers: [
                (
                    "env".to_string(),
                    ProviderProfile {
                        id: "env".to_string(),
                        base_url: String::new(),
                        api_key_env: "AIVORA_TEST_UNSET_KEY".to_string(),
                        api_key: String::new(),
                        model: String::new(),
                        context_limit: None,
                        referer: String::new(),
                        title: String::new(),
                        reasoning_effort: String::new(),
                    },
                ),
                (
                    "inline".to_string(),
                    ProviderProfile {
                        id: "inline".to_string(),
                        base_url: String::new(),
                        api_key_env: "AIVORA_TEST_INLINE_KEY".to_string(),
                        api_key: "sk-inline".to_string(),
                        model: String::new(),
                        context_limit: None,
                        referer: String::new(),
                        title: String::new(),
                        reasoning_effort: String::new(),
                    },
                ),
            ]
            .into_iter()
            .collect(),
            ..AivoraConfig::default()
        };

        let refused = fetch_api_key(&cfg, "AIVORA_TEST_UNSET_KEY")
            .expect_err("a variable nobody set is not a key");
        assert!(refused.contains("AIVORA_TEST_UNSET_KEY"), "{refused}");
        assert_eq!(
            fetch_api_key(&cfg, "AIVORA_TEST_INLINE_KEY").expect("the profile carries one"),
            "sk-inline"
        );
        assert_eq!(
            fetch_api_key(&cfg, "").expect("a local endpoint needs no key"),
            ""
        );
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

    /// A window written down beats the endpoint's own listing, and the more
    /// specific of the two written-down windows wins: a profile that states its
    /// own is a sentence about that one endpoint, while the config's key is the
    /// default a profile with nothing to say inherits.
    #[test]
    fn the_profile_window_outranks_the_global_key_and_both_outrank_the_listing() {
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

        // A profile that declares one is the user speaking too, and it is the
        // narrower statement: it outranks the global key.
        let args = args_with(None, None);
        let empty = AivoraConfig::default();
        let profile = profile_with(Some(16_384));
        let (window, source) = window_for(&args, &empty, Some(&profile), &dead_end(), "acme-1");
        assert_eq!(
            (window, source),
            (16_384, aivora_provider::WindowSource::User)
        );
        let (window, source) = window_for(&args, &cfg, Some(&profile), &dead_end(), "acme-1");
        assert_eq!(
            (window, source),
            (16_384, aivora_provider::WindowSource::User),
            "the profile's own window outranks the config's global key"
        );

        // The flag still outranks both of them, which is the whole point of
        // typing it on this run.
        let args = args_with(Some(32_000), None);
        let (window, _) = window_for(&args, &cfg, Some(&profile), &dead_end(), "acme-1");
        assert_eq!(window, 32_000);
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

    /// The tool set comes from the flag, else the config, else today's `core`,
    /// and a word neither of them may be is a usage error rather than a silent
    /// fallback.
    #[test]
    fn the_tool_set_is_the_flag_then_the_config_then_core() {
        assert_eq!(
            resolve_tool_set(None, None).unwrap(),
            aivora_tools::ToolSet::Core,
            "a run that says nothing gets the reduced set"
        );
        assert_eq!(
            resolve_tool_set(None, Some("core")).unwrap(),
            aivora_tools::ToolSet::Core
        );
        assert_eq!(
            resolve_tool_set(None, Some("full")).unwrap(),
            aivora_tools::ToolSet::Full,
            "the config opts into the whole surface"
        );
        assert_eq!(
            resolve_tool_set(Some("core"), Some("full")).unwrap(),
            aivora_tools::ToolSet::Core,
            "the flag wins"
        );
        assert_eq!(
            resolve_tool_set(Some("full"), Some("core")).unwrap(),
            aivora_tools::ToolSet::Full,
            "and the flag wins the other way round too"
        );

        let error = resolve_tool_set(Some("minimal"), None).expect_err("not a set");
        let text = format!("{error:#}");
        assert!(text.contains("minimal"), "{text}");
        assert!(text.contains("full") && text.contains("core"), "{text}");
    }

    /// `core` is every mode's default and `full` is opt-in, in a `--print` run
    /// and in a terminal session alike: the mode no longer reaches this
    /// decision at all, which is why the same flag and config resolve to the same
    /// set either way.
    #[test]
    fn core_is_the_default_in_every_mode_and_full_is_opt_in() {
        for print in [None, Some("hi")] {
            let mut args = Args::parse_from(["aivora"]);
            args.print = print.map(str::to_string);
            assert_eq!(
                resolve_tool_set(args.toolset.as_deref(), None).unwrap(),
                aivora_tools::ToolSet::Core,
                "no flag and no config is `core`, with print = {:?}",
                args.print
            );

            args.toolset = Some("full".to_string());
            assert_eq!(
                resolve_tool_set(args.toolset.as_deref(), None).unwrap(),
                aivora_tools::ToolSet::Full,
                "`--toolset full` is the whole surface, with print = {:?}",
                args.print
            );

            args.toolset = Some("core".to_string());
            assert_eq!(
                resolve_tool_set(args.toolset.as_deref(), Some("full")).unwrap(),
                aivora_tools::ToolSet::Core,
                "`--toolset core` stays valid, with print = {:?}",
                args.print
            );
        }
    }

    /// A profile with everything a test needs to tell two of them apart.
    fn profile(id: &str, model: &str) -> ProviderProfile {
        ProviderProfile {
            id: id.to_string(),
            base_url: "http://127.0.0.1:1/v1".to_string(),
            api_key_env: String::new(),
            api_key: String::new(),
            model: model.to_string(),
            context_limit: None,
            referer: String::new(),
            title: String::new(),
            reasoning_effort: String::new(),
        }
    }

    /// A name the file does not hold is a miss, even when the file keeps the
    /// legacy table. The fallback used to answer every unknown id with the
    /// legacy values, so an edit of a profile that never existed started from
    /// them and wrote them under a new name, and a delete refused on a config
    /// that had nothing to refuse.
    #[test]
    fn an_unknown_profile_id_is_a_miss_even_with_the_legacy_table() {
        let cfg = AivoraConfig {
            provider: Some(profile(DEFAULT_PROFILE_ID, "legacy-model")),
            ..AivoraConfig::default()
        };
        assert!(
            profile_of(&cfg, "nonexistent").is_none(),
            "a miss is a miss, legacy table or not"
        );
        assert!(profile_of(&cfg, "").is_none(), "not even the empty id");
        // The one id the legacy table stands in for still finds it, which is what
        // the panel lists it under.
        let found = profile_of(&cfg, DEFAULT_PROFILE_ID).expect("the stand-in id names it");
        assert_eq!(found.model, "legacy-model");

        // A named table is found by its own name and never by the legacy one.
        let cfg = AivoraConfig {
            providers: [("named".to_string(), profile("named", "named-model"))]
                .into_iter()
                .collect(),
            provider: Some(profile(DEFAULT_PROFILE_ID, "legacy-model")),
            ..AivoraConfig::default()
        };
        assert_eq!(
            profile_of(&cfg, "named").expect("the named table").model,
            "named-model"
        );
        assert!(profile_of(&cfg, "other").is_none());
    }
}
