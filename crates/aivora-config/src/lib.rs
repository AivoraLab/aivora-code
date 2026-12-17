use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Idea from jcode: provider profiles in one TOML file, not hardcoded.
/// File: ./aivora.toml, else ~/.aivora/config.toml
/// Example:
/// ```toml
/// [provider]
/// id = "router"
/// base_url = "https://router.example/v1"
/// api_key_env = "AIVORA_API_KEY"
/// model = "morph-dsv41flash"
/// context_limit = 1048576
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderProfile {
    pub id: String,
    pub base_url: String,
    pub api_key_env: String,
    pub model: String,
    #[serde(default = "default_context")]
    pub context_limit: u32,
}

fn default_context() -> u32 {
    131072
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AivoraConfig {
    #[serde(default)]
    pub provider: Option<ProviderProfile>,
    /// Max tool rounds per turn. jcode-style cap, Aivora default 3.
    #[serde(default = "default_rounds")]
    pub max_rounds: usize,
}

fn default_rounds() -> usize {
    3
}

impl Default for AivoraConfig {
    fn default() -> Self {
        // Derived Default would give max_rounds = 0 (agent never calls tools).
        Self { provider: None, max_rounds: default_rounds() }
    }
}

impl AivoraConfig {
    pub fn load() -> Result<Self> {
        for p in [PathBuf::from("aivora.toml"), config_path()] {
            if p.exists() {
                let text = std::fs::read_to_string(&p)
                    .with_context(|| format!("read config {}", p.display()))?;
                let cfg: AivoraConfig = toml::from_str(&text)
                    .with_context(|| format!("parse config {}", p.display()))?;
                return Ok(cfg);
            }
        }
        Ok(AivoraConfig::default())
    }

    pub fn api_key(&self) -> Result<String> {
        let env_name = self
            .provider
            .as_ref()
            .map(|p| p.api_key_env.clone())
            .unwrap_or_else(|| "AIVORA_API_KEY".to_string());
        std::env::var(&env_name)
            .with_context(|| format!("missing env {}", env_name))
    }
}

/// %USERPROFILE%\.aivora on Windows, ~/.aivora elsewhere.
pub fn aivora_home() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".aivora")
}

pub fn config_path() -> PathBuf {
    aivora_home().join("config.toml")
}

/// Idea from jcode: AGENTS.md in the repo is the agent's instruction file.
/// M0: read it if present, use as system prompt. No AGENTS.md = default prompt.
pub fn load_agents_md(repo_root: &str) -> String {
    let p = PathBuf::from(repo_root).join("AGENTS.md");
    std::fs::read_to_string(p).unwrap_or_default()
}
