use anyhow::Result;
use serde::{Deserialize, Serialize};

/// UI seam, Route B from the research.
/// session-view renders from a Transcript value, not from a live server.
/// This crate owns the Transcript shape in Aivora terms, so the core
/// never depends on Rune. The Rune embedding itself lives in
/// RUNE-EMBEDDING.md and is added only in M2, after the rev is pinned.
/// Do NOT add opencode-kit / session-view deps here until M2.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiPart {
    #[serde(rename = "type")]
    pub kind: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiMessage {
    pub role: String,
    pub parts: Vec<UiPart>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transcript {
    pub session: String,
    pub messages: Vec<UiMessage>,
}

impl Transcript {
    pub fn new(session: &str) -> Self {
        Self { session: session.to_string(), messages: Vec::new() }
    }

    pub fn push(&mut self, role: &str, content: &str) {
        self.messages.push(UiMessage {
            role: role.to_string(),
            parts: vec![UiPart { kind: "text".into(), content: content.to_string() }],
        });
    }

    /// Load the M0 JSONL session file (one JSON object per line,
    /// each with role + content) into a Transcript for session-view.
    pub fn from_jsonl(session: &str, path: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let mut t = Transcript::new(session);
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let v: serde_json::Value = serde_json::from_str(line)?;
            let role = v["role"].as_str().unwrap_or("user");
            let content = v["content"].as_str().unwrap_or("");
            t.push(role, content);
        }
        Ok(t)
    }
}
