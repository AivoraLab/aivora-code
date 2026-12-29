//! Configuration, on-disk layout, and the file-based extension points
//! (context files, skills, hooks). Everything here is plain files the
//! user can read and edit; nothing is fetched from the network.
//!
//! Layout:
//! - state dir: `AIVORA_HOME` when set, else `%USERPROFILE%\.aivora` on Windows
//!   and `~/.aivora` elsewhere
//! - config: `<cwd>/aivora.toml`, else `<cwd>/.aivora/config.toml`,
//!   else `<state dir>/config.toml`
//! - sessions: `<state dir>/sessions.db` (owned by aivora-runtime)
//! - per-workspace state: `<state dir>/workspaces/<key>/` — the event database
//!   and the audit log of one workspace, kept out of the workspace itself
//! - skills: `<state dir>/skills`, `~/.agents/skills`,
//!   `<cwd>/.aivora/skills`, `<cwd>/.agents/skills`
//! - hooks: `<state dir>/hooks/*.json`, `<cwd>/.aivora/hooks/*.json`
//!
//! The split is deliberate: what the *user* configured — the global config,
//! skills and hooks — lives under the state dir, and so does what a *run
//! produced* — events, audit, spill files — because neither belongs to the
//! project. What the *project* configured stays in the project: `aivora.toml`,
//! `.aivora/config.toml`, `.aivora/hooks` and `.aivora/skills` are part of the
//! repository and are reviewed with it.

mod context;
mod hooks;
mod mcp;
mod models;
mod settings;
mod skills;

pub use context::{
    load_context_files, load_prompt_files, ContextFile, PromptFiles, CONTEXT_FILE_NAMES,
};
pub use hooks::{
    glob_match, load_hooks, run_hooks, run_hooks_cancellable, Hook, HookAction, HookDecision,
    HookEventKind, HookLoad, HookOutcome,
};
pub use mcp::{
    expand_env_placeholders, set_mcp_server_enabled, McpConfig, McpServerConfig, McpServerEntry,
    McpTransport,
};
pub use models::{
    add_profile, parse_context_window, parse_output_tokens, parse_token_count, remove_profile,
    set_context_window, set_max_output_tokens, set_model, set_reasoning_effort, update_profile,
    ModelEntry, DEFAULT_PROFILE_ID,
};
pub use settings::{
    set_auto_update, set_co_author, set_language, set_permission_mode, set_turn_line, Language,
    AUTO_UPDATE_KEY, CO_AUTHOR_KEY, LANGUAGE_KEY, PERMISSIONS_TABLE, PERMISSION_MODES,
    PERMISSION_MODE_KEY, TURN_LINE_KEY,
};
pub use skills::{
    discover_skills, enabled_skills, format_skills_for_prompt, format_skills_for_prompt_for,
    set_skill_enabled, skill_rows, Skill, SkillRow,
};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One OpenAI-compatible endpoint the user can select with
/// `--provider <id>`. Profiles live in the config file, never in code:
///
/// ```toml
/// # legacy single-profile form (still supported)
/// [provider]
/// id = "router"
/// base_url = "https://router.example/v1"
/// api_key_env = "AIVORA_API_KEY"
/// model = "some-model-id"
///
/// # named profiles; the table key is the id `--provider` selects
/// [providers.deepseek]
/// base_url = "https://api.deepseek.com/v1"
/// api_key = "sk-..."          # or name an env var with api_key_env
/// model = "deepseek-chat"
///
/// [providers.local]
/// base_url = "http://localhost:1234/v1"
/// api_key_env = ""            # empty = endpoint needs no key
/// model = "local-model"
/// context_limit = 131072
/// max_output_tokens = 8192
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderProfile {
    /// Filled from the `[providers.<id>]` table key when omitted there.
    #[serde(default)]
    pub id: String,
    pub base_url: String,
    /// Name of the env var holding the API key. Empty string means the
    /// endpoint needs no key (typical for a local server).
    ///
    /// A name, not a key: a value that cannot be one — a pasted `sk-…`, a
    /// `where` path, anything with a hyphen or a space in it, or a name over
    /// 64 characters — is refused by the loader with an error that describes
    /// its shape and never repeats it.
    #[serde(default = "default_api_key_env")]
    pub api_key_env: String,
    /// The key itself, for setups that keep one profile per provider
    /// instead of one env var each. [`AivoraConfig::api_key_for`] still
    /// prefers the env var named by `api_key_env` when it is set and
    /// non-empty, so a temporary override stays possible.
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    /// The model's context window, in tokens, when the user wants to state it.
    ///
    /// `None` — no key written — is the documented default and means "size the
    /// run from the endpoint's `/models` listing, then from the built-in table,
    /// then from the assumed window", which is what a profile should usually
    /// do: the value written here is one the user is responsible for, and it
    /// wins over everything, including what the endpoint reports, so a proxy
    /// that truncates below the model's real window can be described here.
    #[serde(default)]
    pub context_limit: Option<u32>,
    /// The most tokens one answer may hold, in tokens, when the user wants to
    /// state it.
    ///
    /// `None` — no key written — means the endpoint's own default, which is what
    /// a profile should usually do: a cap the user states wins over everything,
    /// so a proxy that truncates answers below the model's real limit can be
    /// described here, and a model that rambles can be bounded without editing
    /// the request by hand.
    ///
    /// It bounds one answer, not one conversation: [`Self::context_limit`] sizes
    /// what goes in, this sizes what comes back, and they are read by different
    /// layers. Unlike a window there is no floor — 512 tokens is a legal cap on a
    /// short answer — and a zero is refused where one is typed rather than at
    /// load, because a hand-written zero costs the endpoint's own error message
    /// for one field, while refusing the file at load would take every other
    /// profile in it too.
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    /// Optional `HTTP-Referer` attribution header, for proxies that ask
    /// for one (OpenRouter). Empty means "send nothing".
    #[serde(default)]
    pub referer: String,
    /// Optional `X-Title` attribution header, paired with `referer`.
    #[serde(default)]
    pub title: String,
    /// Ask the endpoint to reason out loud (`low`, `medium`, `high`).
    /// Empty sends nothing: endpoints that reason on request, Agnes
    /// included, then return no thinking at all, and the transcript
    /// shows no `Suy nghĩ` row.
    #[serde(default)]
    pub reasoning_effort: String,
}

fn default_api_key_env() -> String {
    "AIVORA_API_KEY".to_string()
}

/// Whether `name` is a name an environment variable can have: ASCII letters,
/// digits and underscores, and not starting with a digit.
///
/// The portable rule rather than Windows' or Unix' own, because a config written
/// on one machine is read on the other, and a name refused here should be
/// refused for the same reason everywhere.
fn is_env_var_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// The longest string still read as a variable name: a name is a word a person
/// types, and anything much longer is a value that found the wrong key.
const MAX_ENV_NAME_LEN: usize = 64;

/// Whether `name` may stand as a profile's `api_key_env`: the empty string — an
/// endpoint that needs no key — or a name an environment variable can have.
///
/// This is the rule the loader reads a file with, stated as a function so the
/// writers can ask it *before* the file is written. A pasted key in that field is
/// refused at load, whole-file, which is the right answer for a file being read
/// and the wrong one for a form that never said so: the panel and the first-run
/// wizard ask here first, and [`models::add_profile`] refuses on the same rule so
/// no caller can write a config the next start-up could not read.
pub fn is_api_key_env_name(name: &str) -> bool {
    name.is_empty() || (is_env_var_name(name) && name.len() <= MAX_ENV_NAME_LEN)
}

/// The one refusal for an `api_key_env` holding a key instead of a name.
///
/// It describes the shape it wanted and the shape it found, and never the value:
/// that value is a secret which has just been written into a file, and an error
/// message is the last place it should be written a second time. `label` names
/// the field in the file that has to be edited, which is not a secret.
fn api_key_env_shape_error(label: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "{label}.api_key_env holds a value that looks like a key was given where a variable name \
         belongs. That field names the environment variable the key is read from — letters, \
         digits and underscores, not starting with a digit — and the value there cannot be such \
         a name. Put the key in `api_key`, or in the value of the variable this field names; \
         and if what was written there was a real key, rotate it, because it has been written \
         to a file."
    )
}

/// Refuse a profile whose `api_key_env` cannot be a variable name.
///
/// Empty stays legal — it is how a profile says "this endpoint needs no key" —
/// and so does every name a shell could set. A key pasted into the field is
/// refused at load, before anything tries to read it, so the run cannot echo it
/// back in a "missing API key: set …" line.
fn check_api_key_env(path: &Path, label: &str, profile: &ProviderProfile) -> Result<()> {
    if is_api_key_env_name(&profile.api_key_env) {
        return Ok(());
    }
    Err(api_key_env_shape_error(&format!(
        "parse config {}: {label}",
        path.display()
    )))
}

/// Smallest `context_limit` a profile may declare. Below this the window
/// cannot hold a system prompt, the tool definitions and one exchange, so a
/// value under it is a typo rather than a setting: compaction would either
/// never stop or have nothing left to say.
pub const MIN_CONTEXT_LIMIT: u32 = 4096;

/// The window a run falls back to when nothing knows it, restated here only so
/// the two error messages below can quote it.
///
/// The chain that actually picks a window lives in `aivora-provider`, which is
/// where this number really belongs; this crate cannot see it (the provider is
/// above it in the graph) and the loader never applies the value, so the copy
/// costs a constant and keeps the messages readable. A test in the provider
/// crate pins the number itself.
const ASSUMED_CONTEXT_WINDOW: u32 = 128_000;

/// Permission posture from config. The binary maps this onto the
/// gate: `mode` is the default session mode (a CLI flag wins), and
/// `rules` is a rule-key -> `allow`|`ask`|`deny` map, e.g.
///
/// ```toml
/// [permissions]
/// mode = "ask"
///
/// [permissions.rules]
/// "bash(git status*)" = "allow"
/// "write(~/secrets/*)" = "deny"
/// ```
///
/// Rule keys and decisions are validated by the gate layer when the
/// binary builds it, not here; this crate stays gate-agnostic.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PermissionsConfig {
    /// `read-only` | `ask` | `accept-edits` | `full-access` | `plan`.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub rules: BTreeMap<String, String>,
}

/// No field defaults to anything but its type default: no round cap, no
/// provider, no permission rules. That is the documented out-of-the-box shape.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AivoraConfig {
    /// Legacy single profile (`[provider]`).
    #[serde(default)]
    pub provider: Option<ProviderProfile>,
    /// Named profiles (`[providers.<id>]`), selectable via `--provider`.
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderProfile>,
    /// Cap on tool rounds in one user turn. Omitted means no cap: the turn
    /// keeps going as long as the model calls tools, which is how loop behaves.
    /// A written value of 1 or more is kept; a written 0 is rejected — omit the
    /// key to get no cap rather than spelling it 0.
    #[serde(default)]
    pub max_rounds: Option<usize>,
    /// How the tool calls of one assistant message are executed:
    /// `"parallel"` (default) runs allowed read-only calls side by side;
    /// `"sequential"` runs every call one at a time. A batch holding any
    /// effectful call is always sequential, whatever this says.
    #[serde(default)]
    pub tool_execution: Option<String>,
    /// Wall-clock budget for one user turn, tools included, in milliseconds.
    /// Omitted (or null) means no budget. A written 0 is rejected: omit the
    /// key for "no budget" rather than spelling it 0.
    #[serde(default)]
    pub run_budget_ms: Option<u64>,
    /// The context window every run in this project is sized against, in
    /// tokens. Omitted means "ask the tiers": the endpoint's `/models` listing,
    /// then the built-in table, then the assumed window. A written value wins
    /// over all three, which is the escape hatch for a proxy that truncates
    /// below what the endpoint advertises.
    #[serde(default)]
    pub context_window: Option<u32>,
    /// How much of the tool surface a run advertises: `"full"` (default) or
    /// `"core"`. `aivora_tools::ToolSet` owns the two words; the loader only
    /// refuses anything that is not one of them, because a typo must not
    /// quietly advertise the full set to a run meant to be compared against the
    /// reduced one.
    #[serde(default)]
    pub toolset: Option<String>,
    /// Pin the user message that opens the section over the top of the
    /// transcript while the reader is scrolled up. Omitted means on; a written
    /// `false` turns it off.
    ///
    /// On-by-default is the opposite of what this struct's own doc promises,
    /// namely that no field defaults to anything but its type default, so the
    /// key cannot be a plain `bool`: that would default to `false` and silently
    /// turn the pin off for every config that never mentions it. It is an
    /// `Option` instead, whose type default is "absent", and
    /// [`AivoraConfig::sticky_prompt`] resolves that absence to on. Only a key
    /// somebody actually wrote can turn the pin off.
    #[serde(default)]
    pub enable_sticky_prompt: Option<bool>,
    /// Default permission mode and gate rules (`[permissions]`).
    #[serde(default)]
    pub permissions: PermissionsConfig,
    /// Skills the user switched off, by name
    /// (`disabled_skills = ["name", ...]`).
    ///
    /// A name here is left out of the prompt catalog and out of the tokens that
    /// catalog is charged for, which is the one thing a skill costs before it is
    /// read. The list belongs to the user's file rather than to this crate's
    /// defaults, and the panel writes it with
    /// [`set_skill_enabled`]; a session can switch a name off for itself too,
    /// and the caller joins the two before asking for a listing.
    ///
    /// Names are matched as written against a skill's frontmatter `name`; a name
    /// no skill has is harmless, and stays in the file so a skill reinstalled
    /// later comes back off.
    #[serde(default)]
    pub disabled_skills: Vec<String>,
    /// MCP servers (`[mcp.servers.<id>]`), keyed by id.
    ///
    /// A table holds either a `command` to start a subprocess or a `url` to reach
    /// an endpoint, and the shape is what a client acts on; see
    /// [`McpServerConfig::transport`]. The servers are listed and switched from
    /// here, and nothing in this crate starts one.
    #[serde(default)]
    pub mcp: McpConfig,
    /// The language the interface speaks (`language = "en" | "vi"`).
    ///
    /// Absent means [`Language::En`], because an installation that has configured
    /// nothing has not chosen a language either, and English is the choice that
    /// asks the fewest readers to learn something first.
    #[serde(default)]
    pub language: Option<Language>,
    /// Whether this installation keeps itself current
    /// (`auto_update = true | false`).
    ///
    /// Absent means on: a tool that can replace its own executable safely should
    /// not need to be told to, and the reader who disagrees writes one key. The
    /// environment still wins over the file — see [`AivoraConfig::auto_update`].
    #[serde(default)]
    pub auto_update: Option<bool>,
    /// Whether a commit the agent writes carries the co-author trailer
    /// (`co_author = true | false`). Absent means yes.
    #[serde(default)]
    pub co_author: Option<bool>,
    /// Whether a finished turn is closed with the one line that says what it
    /// cost — its tokens, the session's, the tool calls it ran and how long it
    /// took (`turn_line = true | false`). Absent means yes.
    #[serde(default)]
    pub turn_line: Option<bool>,
    /// File this config was read from, for `--debug` / `aivora config`.
    #[serde(skip)]
    pub source_path: Option<PathBuf>,
}

impl AivoraConfig {
    /// Load using the process working directory as the project dir.
    pub fn load() -> Result<Self> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self::load_from(&cwd)
    }

    /// Load the first config found for project dir `cwd`:
    /// `<cwd>/aivora.toml`, `<cwd>/.aivora/config.toml`, then the
    /// agent-dir config. No file at all is fine (defaults).
    pub fn load_from(cwd: &Path) -> Result<Self> {
        for p in config_candidates(cwd) {
            if p.is_file() {
                let text = std::fs::read_to_string(&p)
                    .with_context(|| format!("read config {}", p.display()))?;
                let mut cfg: AivoraConfig = toml::from_str(&text)
                    .with_context(|| format!("parse config {}", p.display()))?;
                if cfg.run_budget_ms == Some(0) {
                    anyhow::bail!(
                        "parse config {}: run_budget_ms = 0 is not a budget; omit run_budget_ms \
                         entirely for a turn with no time budget, or set it to 1 or more",
                        p.display()
                    );
                }
                if let Some(mode) = cfg.tool_execution.as_deref() {
                    if !matches!(mode, "parallel" | "sequential") {
                        anyhow::bail!(
                            "parse config {}: tool_execution = {mode:?} is not a mode; \
                             use \"parallel\" (the default) or \"sequential\"",
                            p.display()
                        );
                    }
                }
                if let Some(toolset) = cfg.toolset.as_deref() {
                    if !matches!(toolset, "full" | "core") {
                        anyhow::bail!(
                            "parse config {}: toolset = {toolset:?} is not a tool set; use \
                             \"full\" (every tool) or \"core\" (the default: reading, editing \
                             and searching only)",
                            p.display()
                        );
                    }
                }
                if let Some(window) = cfg.context_window {
                    if window < MIN_CONTEXT_LIMIT {
                        anyhow::bail!(
                            "parse config {}: context_window = {window} is too small; use at \
                             least {MIN_CONTEXT_LIMIT} tokens, or omit the key to size the run \
                             from the endpoint, a known model, or the assumed \
                             {ASSUMED_CONTEXT_WINDOW}",
                            p.display()
                        );
                    }
                }
                if let Some(profile) = &cfg.provider {
                    check_context_limit(&p, "provider", profile)?;
                    check_api_key_env(&p, "provider", profile)?;
                }
                for (id, profile) in cfg.providers.iter() {
                    check_context_limit(&p, &format!("providers.{id}"), profile)?;
                    check_api_key_env(&p, &format!("providers.{id}"), profile)?;
                }
                if cfg.max_rounds == Some(0) {
                    anyhow::bail!(
                        "parse config {}: max_rounds = 0 is not a cap; omit max_rounds \
                         entirely for a turn with no round cap, or set it to 1 or more \
                         to stop after that many tool rounds",
                        p.display()
                    );
                }
                // A server table that cannot be reached is refused here, with the
                // server's id in the message: a start-up that skipped it would
                // leave the user with a server they can see in the file and a model
                // that never gets its tools.
                mcp::check_servers(&cfg)
                    .map_err(|err| anyhow::anyhow!("parse config {}: {err:#}", p.display()))?;
                for (id, profile) in cfg.providers.iter_mut() {
                    if profile.id.is_empty() {
                        profile.id = id.clone();
                    }
                }
                cfg.source_path = Some(p);
                return Ok(cfg);
            }
        }
        Ok(AivoraConfig::default())
    }

    /// Resolve the profile to use. `selector` is the `--provider <id>`
    /// value: it must match a `[providers.<id>]` table or the legacy
    /// `[provider]` id. Without a selector the legacy profile wins,
    /// else the first named profile (sorted by id, so deterministic).
    ///
    /// The legacy `[provider]` table answers to two names: the `id` its own body
    /// gives it, and [`DEFAULT_PROFILE_ID`], which is the name
    /// [`AivoraConfig::models`] lists it under because a table with no key of its
    /// own still has to be called something. Both are accepted here, so the id a
    /// reader copies out of the model panel and types after `--provider` selects
    /// what the panel showed them.
    ///
    /// Whatever the selector, the profile a run picks with no selector at all is
    /// always one [`AivoraConfig::models`] lists: a panel that omitted it would be
    /// showing every model except the one answering.
    pub fn profile(&self, selector: Option<&str>) -> Result<Option<&ProviderProfile>> {
        match selector {
            Some(id) => {
                if let Some(p) = self.providers.get(id) {
                    return Ok(Some(p));
                }
                if let Some(p) = self
                    .provider
                    .as_ref()
                    .filter(|p| p.id == id || id == DEFAULT_PROFILE_ID)
                {
                    return Ok(Some(p));
                }
                let mut known: Vec<&str> = self.providers.keys().map(|k| k.as_str()).collect();
                if let Some(p) = self.provider.as_ref() {
                    // The legacy table's own id and the one the panel gives it:
                    // a reader who mistyped a name is choosing between these.
                    for name in [p.id.as_str(), DEFAULT_PROFILE_ID] {
                        if !name.is_empty() && !known.contains(&name) {
                            known.push(name);
                        }
                    }
                }
                anyhow::bail!(
                    "unknown provider profile {:?} (known: {})",
                    id,
                    if known.is_empty() {
                        "none configured".to_string()
                    } else {
                        known.join(", ")
                    }
                )
            }
            None => Ok(self
                .provider
                .as_ref()
                .or_else(|| self.providers.values().next())),
        }
    }

    /// API key for `profile`, in priority order: the env var the profile
    /// names when it is set and non-empty (so a temporary override
    /// works), then the key written in the profile itself. With neither,
    /// the error names all three ways to supply one.
    ///
    /// An empty `api_key_env` means "no key needed" and yields the
    /// profile's own key, or "" — typical for a local server. With no
    /// profile at all, falls back to `AIVORA_API_KEY`.
    pub fn api_key_for(&self, profile: Option<&ProviderProfile>) -> Result<String> {
        let env_name = profile
            .map(|p| p.api_key_env.clone())
            .unwrap_or_else(default_api_key_env);
        let from_profile = profile.map(|p| p.api_key.clone()).unwrap_or_default();
        if env_name.is_empty() {
            return Ok(from_profile);
        }
        // A name that cannot be a variable name is a key that found the wrong
        // field: reading the environment for it would always miss, and the
        // error for that miss would print the value back. The loader refuses
        // this already; a profile built in code reaches it here.
        if !is_api_key_env_name(&env_name) {
            let which = profile
                .map(|p| p.id.clone())
                .filter(|id| !id.is_empty())
                .map(|id| format!(" `{id}`"))
                .unwrap_or_default();
            return Err(api_key_env_shape_error(&format!("provider{which}")));
        }
        match std::env::var(&env_name) {
            Ok(key) if !key.is_empty() => Ok(key),
            _ if !from_profile.is_empty() => Ok(from_profile),
            _ => {
                let which = profile
                    .map(|p| p.id.clone())
                    .filter(|id| !id.is_empty())
                    .map(|id| format!(" for provider `{id}`"))
                    .unwrap_or_default();
                Err(anyhow!(
                    "missing API key{which}: set {env_name}, write api_key in its \
                     profile, or pass --api-key"
                ))
            }
        }
    }

    /// Back-compat helper: key for the default profile.
    pub fn api_key(&self) -> Result<String> {
        let profile = self.profile(None)?;
        self.api_key_for(profile)
    }

    /// Whether the TUI pins the prompt that opens the section at the top of the
    /// page. On unless `enable_sticky_prompt = false` was written.
    ///
    /// The key is absent from nearly every config, and an absent key has to mean
    /// something, so the meaning is decided here rather than in the file: a
    /// reader scrolling back through a long answer expects the question to stay
    /// above it without configuring anything first.
    pub fn sticky_prompt(&self) -> bool {
        self.enable_sticky_prompt.unwrap_or(true)
    }

    /// The language the interface speaks: the one written, or English.
    pub fn language(&self) -> Language {
        self.language.unwrap_or_default()
    }

    /// Whether this installation updates itself without being asked.
    ///
    /// The file's answer, unless the environment says otherwise: a machine that
    /// must not reach the network — a build agent, an air-gapped box — cannot rely
    /// on a file inside the home directory of the account it happens to run as, so
    /// `AIVORA_NO_UPDATE_CHECK` is read last and wins. It is the same variable the
    /// background check has always honoured, and it still means what it meant.
    pub fn auto_update(&self) -> bool {
        if std::env::var("AIVORA_NO_UPDATE_CHECK")
            .is_ok_and(|value| !value.is_empty() && value != "0")
        {
            return false;
        }
        self.auto_update.unwrap_or(true)
    }

    /// Whether a commit the agent writes should name it as a co-author.
    pub fn co_author(&self) -> bool {
        self.co_author.unwrap_or(true)
    }

    /// Whether a finished turn is closed with the line that says what it cost.
    ///
    /// On unless `turn_line = false` was written, for the same reason the two
    /// switches above are on: what a read costs is a fact about the run rather
    /// than an opinion, and a reader has to be told to stop reading it. The one
    /// key turns off both halves of it — the line under the turn and the note the
    /// model is handed on the next one — because they are the same five numbers,
    /// and a reader who hides them from the page has not asked for the model to be
    /// told them instead.
    pub fn turn_line(&self) -> bool {
        self.turn_line.unwrap_or(true)
    }
}

/// Refuse a `context_limit` that cannot be a window.
///
/// A written 0 would mean "unknown" if it were allowed, but the documented way
/// to say that is to omit the key; accepting 0 here would make compaction
/// divide by a window of nothing. Omitted is the default and needs no check.
fn check_context_limit(path: &Path, label: &str, profile: &ProviderProfile) -> Result<()> {
    let Some(window) = profile.context_limit else {
        return Ok(());
    };
    if window >= MIN_CONTEXT_LIMIT {
        return Ok(());
    }
    anyhow::bail!(
        "parse config {}: {label}.context_limit = {window} is too small; use at least \
         {MIN_CONTEXT_LIMIT} tokens, or omit the key to size the run from the endpoint, \
         a known model, or the assumed {ASSUMED_CONTEXT_WINDOW}",
        path.display()
    )
}

/// The state directory: `AIVORA_HOME` when it is set and not empty, otherwise
/// `%USERPROFILE%\.aivora` on Windows and `~/.aivora` elsewhere.
///
/// `AIVORA_HOME` is the override a container, a shared machine or a test needs,
/// and it is read the same way `aivora-tools` reads it for the spill file it
/// writes: the two crates cannot see each other's helper (the tools crate is
/// above this one in the graph and depends on no config), so the rule is spelled
/// twice on purpose and both spellings must stay one rule.
pub fn aivora_home() -> PathBuf {
    match std::env::var_os("AIVORA_HOME").filter(|value| !value.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".aivora"),
    }
}

/// Same as [`aivora_home`]; named for the `aivora config` path listing.
pub fn agent_dir() -> PathBuf {
    aivora_home()
}

pub fn config_path() -> PathBuf {
    aivora_home().join("config.toml")
}

pub fn sessions_path() -> PathBuf {
    aivora_home().join("sessions.db")
}

/// The name the state directory gives one workspace.
///
/// A workspace is a directory the user works in, and its state has to be found
/// again from the same path, so the key is derived from the path and from
/// nothing else: the last component, sanitised so it can be a directory name,
/// plus a hash of the whole path so two checkouts called `aivora-core` in
/// different trees cannot share an event database.
///
/// The path is canonicalised first where it exists, so `./x`, `x` and
/// `D:/proj/x` name one workspace on the machine that can resolve them. Two
/// spellings that differ only in case are one directory on Windows and two on
/// Linux, which is the platform's answer rather than this function's.
pub fn workspace_key(cwd: &Path) -> String {
    let full = std::fs::canonicalize(cwd).unwrap_or_else(|_| {
        // Not a directory yet, or not readable: make it absolute against the
        // process directory rather than inventing anything.
        if cwd.is_absolute() {
            cwd.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|dir| dir.join(cwd))
                .unwrap_or_else(|_| cwd.to_path_buf())
        }
    });
    let text = full.to_string_lossy();
    let leaf: String = full
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let leaf = leaf.trim_matches('-');
    let leaf: String = leaf.chars().take(40).collect();
    let hash = fnv1a(text.to_lowercase().as_bytes());
    if leaf.is_empty() {
        format!("{hash:016x}")
    } else {
        format!("{leaf}-{hash:016x}")
    }
}

/// FNV-1a, 64 bit. A hash, not a checksum: it only has to keep two workspaces
/// apart, and it is written here rather than pulled in as a dependency because
/// nothing else needs one.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The state directory of one workspace: `<state dir>/workspaces/<key>`.
///
/// Everything a run produces *about* a workspace lives here — the event
/// database, the audit log — and nothing a run produces lives inside the
/// workspace, so a `git status` stays clean and a read-only checkout still
/// works.
pub fn workspace_state_dir(cwd: &Path) -> PathBuf {
    aivora_home().join("workspaces").join(workspace_key(cwd))
}

/// The event database of one workspace, in the state directory.
pub fn events_path(cwd: &Path) -> PathBuf {
    workspace_state_dir(cwd).join("events.sqlite")
}

/// Where a build before the move kept the event database: inside the workspace,
/// in the directory Aivora also uses for project config and skills.
///
/// It exists only so a run can adopt it once — see
/// `aivora_telemetry::TelemetrySink::open_in` — and the searching tools skip the
/// directory whatever it still holds.
pub fn legacy_events_path(cwd: &Path) -> PathBuf {
    cwd.join(".aivora").join("events.sqlite")
}

/// The audit log of one workspace: every gate decision, one JSON record a line,
/// kept beside the events of the same workspace and out of the repository.
pub fn audit_log_path(cwd: &Path) -> PathBuf {
    workspace_state_dir(cwd)
        .join("audit")
        .join("decisions.jsonl")
}

/// Config files checked for project dir `cwd`, in priority order.
pub fn config_candidates(cwd: &Path) -> Vec<PathBuf> {
    vec![
        cwd.join("aivora.toml"),
        cwd.join(".aivora").join("config.toml"),
        config_path(),
    ]
}

/// Skill roots for project dir `cwd`, global first, project last
/// (project skills win name clashes against global ones).
pub fn skill_dirs(cwd: &Path) -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    vec![
        aivora_home().join("skills"),
        home.join(".agents").join("skills"),
        cwd.join(".aivora").join("skills"),
        cwd.join(".agents").join("skills"),
    ]
}

/// Hook dirs for project dir `cwd`, global first, project last.
pub fn hook_dirs(cwd: &Path) -> Vec<PathBuf> {
    vec![
        aivora_home().join("hooks"),
        cwd.join(".aivora").join("hooks"),
    ]
}

/// Back-compat: just `<repo_root>/AGENTS.md`, empty when absent.
/// New code should use [`load_context_files`].
pub fn load_agents_md(repo_root: &str) -> String {
    let p = PathBuf::from(repo_root).join("AGENTS.md");
    std::fs::read_to_string(p).unwrap_or_default()
}
