//! Versioned event model shared by every surface (CLI, print mode,
//! future TUI). Surfaces render events; they never invent their own
//! shapes. Additive changes keep PROTOCOL_VERSION; breaking ones bump it.

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    TurnStarted { turn: u64 },
    UserMessage { text: String },
    AssistantMessage { text: String },
    ToolCall { id: String, name: String, arguments: serde_json::Value },
    ToolGate { id: String, name: String, decision: String },
    ToolResult { id: String, name: String, ok: bool, output: String },
    Usage { usage: Usage },
    TurnEnded { turn: u64, stop: String },
    Notice { text: String },
}

/// One event on the wire / in the log, with its place in the session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub v: u32,
    pub session: String,
    pub seq: u64,
    pub event: Event,
}

impl Envelope {
    pub fn new(session: &str, seq: u64, event: Event) -> Self {
        Self { v: PROTOCOL_VERSION, session: session.to_string(), seq, event }
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }
}
