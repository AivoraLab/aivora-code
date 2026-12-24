use super::*;

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

// ValueEnum names default to kebab-case: text, json, stream-json.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum OutputFormat {
    Text,
    Json,
    StreamJson,
}

// Variants surface as read-only, ask, accept-edits, full-access, plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum PermissionMode {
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
    pub(crate) fn to_gate(self) -> GateMode {
        match self {
            PermissionMode::ReadOnly => GateMode::ReadOnly,
            PermissionMode::Ask => GateMode::Ask,
            PermissionMode::AcceptEdits => GateMode::AcceptEdits,
            PermissionMode::FullAccess => GateMode::FullAccess,
            PermissionMode::Plan => GateMode::Plan,
        }
    }

    pub(crate) fn from_gate(mode: GateMode) -> Self {
        match mode {
            GateMode::ReadOnly => PermissionMode::ReadOnly,
            GateMode::Ask => PermissionMode::Ask,
            GateMode::AcceptEdits => PermissionMode::AcceptEdits,
            GateMode::FullAccess => PermissionMode::FullAccess,
            GateMode::Plan => PermissionMode::Plan,
        }
    }

    pub(crate) fn as_str(&self) -> &'static str {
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
    pub(crate) fn from_word(word: &str) -> Option<Self> {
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
pub(crate) struct Args {
    /// Project directory to work in (default: current directory).
    #[arg(long, value_name = "DIR")]
    pub(crate) cwd: Option<PathBuf>,
    /// Provider profile id from the config file ([providers.<id>]).
    #[arg(long, value_name = "ID")]
    pub(crate) provider: Option<String>,
    /// OpenAI-compatible base URL. Env: AIVORA_BASE_URL
    #[arg(long, env = "AIVORA_BASE_URL")]
    pub(crate) base_url: Option<String>,
    /// API key. Env: AIVORA_API_KEY
    #[arg(long, env = "AIVORA_API_KEY")]
    pub(crate) api_key: Option<String>,
    /// Model id on that provider. Env: AIVORA_MODEL
    #[arg(long, value_name = "ID", env = "AIVORA_MODEL")]
    pub(crate) model: Option<String>,
    /// Replace the system prompt entirely.
    #[arg(long, value_name = "TEXT")]
    pub(crate) system_prompt: Option<String>,
    /// Append text to the system prompt.
    #[arg(long, value_name = "TEXT")]
    pub(crate) append_system_prompt: Option<String>,
    /// Do not load AGENTS.md / CLAUDE.md context files.
    #[arg(short = 'c', long = "no-context-files")]
    pub(crate) no_context_files: bool,
    /// Resume a session by id; bare --resume lists recent sessions
    /// and prompts for a pick. (Empty string is the bare-flag
    /// sentinel from default_missing_value.)
    #[arg(long, value_name = "ID", num_args = 0..=1, default_missing_value = "")]
    pub(crate) resume: Option<String>,
    /// Continue the most recent session in this directory.
    #[arg(long = "continue", conflicts_with = "resume")]
    pub(crate) continue_: bool,
    /// Permission mode for tool calls.
    #[arg(long, value_enum, value_name = "MODE")]
    pub(crate) permission_mode: Option<PermissionMode>,
    /// Run one turn with this prompt and exit.
    #[arg(long, value_name = "PROMPT")]
    pub(crate) print: Option<String>,
    /// Print-mode output format (default: text). Requires --print.
    #[arg(long, value_enum, value_name = "FORMAT", requires = "print")]
    pub(crate) output_format: Option<OutputFormat>,
    /// Approve every ask-tier tool call without prompting
    /// (full-access behaviour unless --permission-mode says otherwise).
    #[arg(long)]
    pub(crate) yes: bool,
    /// The model's context window in tokens. Env: AIVORA_CONTEXT_WINDOW.
    /// Wins over the endpoint's /models listing, the built-in table and the
    /// assumed window; the config's `context_window` is the same value written
    /// down instead of typed.
    #[arg(long, value_name = "TOKENS", env = "AIVORA_CONTEXT_WINDOW")]
    pub(crate) context_window: Option<u32>,
    /// Which tools to advertise: `core` (default, the twelve reading, editing,
    /// searching, job and plan tools) or `full` (all 38). Only `--toolset full` — or
    /// `toolset = "full"` in the config — advertises the whole surface. A tool
    /// outside the chosen set is refused as unknown.
    #[arg(long, value_name = "SET")]
    pub(crate) toolset: Option<String>,
    /// Print diagnostics (paths, profile, loaded files) to stderr.
    #[arg(long)]
    pub(crate) debug: bool,

    #[command(subcommand)]
    pub(crate) command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub(crate) enum Command {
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
    /// Write a provider profile with a guided first-run wizard.
    Setup,
    /// Remove this installation and leave the machine as it was found.
    Uninstall {
        /// Remove the state directory (`~/.aivora`) too: config, sessions,
        /// skills and hooks. Kept by default.
        #[arg(long)]
        purge: bool,
        /// Answer the confirmation without asking. Required where stdin is not
        /// a terminal.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum SessionCommand {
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
pub(crate) struct StartupTrace {
    /// The first line of `main`, before anything this process does.
    pub(crate) start: Instant,
    /// The lap before this one.
    pub(crate) at: Instant,
    /// Whether `--debug` asked for the table; until the flags are parsed,
    /// false.
    pub(crate) enabled: bool,
}

impl StartupTrace {
    pub(crate) fn new() -> Self {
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
    pub(crate) fn line(&self, step: &str, now: Instant) -> String {
        format!(
            "debug: startup {:>7.2} ms (total {:>7.2} ms) {step}",
            (now - self.at).as_secs_f64() * 1_000.0,
            (now - self.start).as_secs_f64() * 1_000.0,
        )
    }

    /// Report the step that just finished, when `--debug` asked for it.
    pub(crate) fn lap(&mut self, step: &str) {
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
pub(crate) struct ExitError {
    pub(crate) code: u8,
    pub(crate) message: String,
}

impl std::fmt::Display for ExitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ExitError {}

pub(crate) fn exit_error(code: u8, message: impl Into<String>) -> anyhow::Error {
    ExitError {
        code,
        message: message.into(),
    }
    .into()
}

/// The tool set a run offers: the flag, else the config key, else `core`.
///
/// `core` is the default in every mode, a terminal session as much as a
/// `--print` run: the full surface's 38 schemas cost 5,917 tokens, which is 58%
/// of the ten thousand a session already carries when it opens — 4.6% of a
/// 128k window, and `/context` measures it — where `core`'s twelve cost about
/// 2,000, two more schemas than the ten it used to offer. The
/// whole surface is opt-in — `--toolset full`, or `toolset = "full"` in the
/// config — so nothing pays for it by accident.
///
/// A word neither of them may be is a usage error rather than a fallback: a run
/// that asked for `core` and silently got `full` would produce numbers that look
/// like a comparison and are not one.
pub(crate) fn resolve_tool_set(
    flag: Option<&str>,
    config: Option<&str>,
) -> Result<aivora_tools::ToolSet> {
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
pub(crate) async fn resolve_context_window(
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
