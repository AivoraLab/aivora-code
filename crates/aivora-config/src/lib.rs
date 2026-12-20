//! Configuration, on-disk layout, and the file-based extension points
//! (context files, skills, hooks). Everything here is plain files the
//! user can read and edit; nothing is fetched from the network.
//!
//! Layout:
//! - agent dir: `%USERPROFILE%\.aivora` on Windows, `~/.aivora` elsewhere
//! - config: `<cwd>/aivora.toml`, else `<cwd>/.aivora/config.toml`,
//!   else `<agent dir>/config.toml`
//! - sessions: `<agent dir>/sessions.db` (owned by aivora-runtime)
//! - skills: `<agent dir>/skills`, `~/.agents/skills`,
//!   `<cwd>/.aivora/skills`, `<cwd>/.agents/skills`
//! - hooks: `<agent dir>/hooks/*.json`, `<cwd>/.aivora/hooks/*.json`

mod context;
mod hooks;
mod skills;

pub use context::{
    load_context_files, load_prompt_files, ContextFile, PromptFiles, CONTEXT_FILE_NAMES,
};
pub use hooks::{
    glob_match, load_hooks, run_hooks, run_hooks_cancellable, Hook, HookAction, HookDecision,
    HookEventKind, HookLoad, HookOutcome,
};
pub use skills::{discover_skills, format_skills_for_prompt, Skill};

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
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderProfile {
    /// Filled from the `[providers.<id>]` table key when omitted there.
    #[serde(default)]
    pub id: String,
    pub base_url: String,
    /// Name of the env var holding the API key. Empty string means the
    /// endpoint needs no key (typical for a local server).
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
    #[serde(default = "default_context")]
    pub context_limit: u32,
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

fn default_context() -> u32 {
    131072
}

/// Smallest `context_limit` a profile may declare. Below this the window
/// cannot hold a system prompt, the tool definitions and one exchange, so a
/// value under it is a typo rather than a setting: compaction would either
/// never stop or have nothing left to say.
pub const MIN_CONTEXT_LIMIT: u32 = 4096;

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
                if let Some(profile) = &cfg.provider {
                    check_context_limit(&p, "provider", profile)?;
                }
                for (id, profile) in cfg.providers.iter() {
                    check_context_limit(&p, &format!("providers.{id}"), profile)?;
                }
                if cfg.max_rounds == Some(0) {
                    anyhow::bail!(
                        "parse config {}: max_rounds = 0 is not a cap; omit max_rounds \
                         entirely for a turn with no round cap, or set it to 1 or more \
                         to stop after that many tool rounds",
                        p.display()
                    );
                }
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
    pub fn profile(&self, selector: Option<&str>) -> Result<Option<&ProviderProfile>> {
        match selector {
            Some(id) => {
                if let Some(p) = self.providers.get(id) {
                    return Ok(Some(p));
                }
                if let Some(p) = self.provider.as_ref().filter(|p| p.id == id) {
                    return Ok(Some(p));
                }
                let mut known: Vec<&str> = self.providers.keys().map(|k| k.as_str()).collect();
                if let Some(p) = self
                    .provider
                    .as_ref()
                    .filter(|p| !p.id.is_empty() && !known.contains(&p.id.as_str()))
                {
                    known.push(p.id.as_str());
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
}

/// Refuse a `context_limit` that cannot be a window.
///
/// A written 0 would mean "unknown" if it were allowed, but the documented way
/// to say that is to omit the key and let the default stand; accepting 0 here
/// would make compaction divide by a window of nothing.
fn check_context_limit(path: &Path, label: &str, profile: &ProviderProfile) -> Result<()> {
    if profile.context_limit >= MIN_CONTEXT_LIMIT {
        return Ok(());
    }
    anyhow::bail!(
        "parse config {}: {label}.context_limit = {} is too small; use at least \
         {MIN_CONTEXT_LIMIT} tokens, or omit the key for the documented default \
         of {}",
        path.display(),
        profile.context_limit,
        default_context()
    )
}

/// Agent dir: `%USERPROFILE%\.aivora` on Windows, `~/.aivora` elsewhere.
pub fn aivora_home() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".aivora")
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
