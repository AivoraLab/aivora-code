//! Provider layer only: model calls and tool-call parsing.
//! Knows nothing about tools, sessions, gates, or UI.
//!
//! Everything streams. The wire format is OpenAI-compatible
//! server-sent events; [`OpenAiCompatibleProvider::chat_stream`]
//! turns it into typed [`StreamEvent`] deltas (visible text,
//! thinking/reasoning, tool-call argument fragments, usage,
//! done/error) and also returns the fully assembled
//! [`ChatResponse`]. [`OpenAiCompatibleProvider::chat`] is the
//! same call with the deltas discarded.
//!
//! Reasoning text (`reasoning_content` / `reasoning` delta fields
//! on OpenAI-compatible endpoints) is surfaced as thinking deltas
//! and in [`ChatResponse::reasoning_content`]; it is never mixed
//! into the visible text.
//!
//! Cancellation: no background task is spawned. Dropping the
//! returned future drops the HTTP connection with it, which is how a
//! cancel cuts an in-flight request — the caller races the future
//! against its own token (`tokio::select!`), as `aivora-agent` does.
//! Waiting for response headers is bounded by a configurable timeout
//! (default [`DEFAULT_HEADER_TIMEOUT`]); a stream that has
//! started is bounded only by the caller dropping the future.
//!
//! Retry: a request is re-sent with exponential backoff and jitter
//! only when the failure is transient — a transport error, or HTTP
//! `429` / `500` / `502` / `503` / `504` — honoring `Retry-After`.
//! `400` / `401` / `403` / `404` / `422` are never retried, and
//! neither is a header timeout. Retrying stops at the first delta, so
//! a stream that already reached the caller is never replayed.
//!
//! The API key and base URL come from the caller (config or
//! environment) only. They are never hardcoded and never logged;
//! `Debug` output redacts the key.
//!
//! One call is not about a model turn: [`model_context_window`] reads a
//! `/models` listing for the context window the endpoint reports, so a
//! caller can size its own budget from the endpoint instead of guessing.
//! It answers `None` for every way of not knowing, and never an error.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod dsml;
mod window;

pub use window::{
    assumed_window_warning, known_context_window, resolve_context_window, WindowSource,
    ASSUMED_CONTEXT_WINDOW,
};

use dsml::DsmlFilter;
use std::fmt;
use std::time::Duration;

/// Default bound on waiting for response headers.
pub const DEFAULT_HEADER_TIMEOUT: Duration = Duration::from_secs(120);

/// Default attempts per call, the first try included.
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;

/// Default first backoff delay; doubles per attempt.
pub const DEFAULT_RETRY_BASE_DELAY: Duration = Duration::from_millis(500);

/// Ceiling on a single backoff wait, including a server's
/// `Retry-After`, so no hint can park a turn indefinitely.
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: Option<String>,
    /// Raw `tool_calls` array exactly as the provider returned it.
    /// Must be echoed back unchanged on the assistant turn, or strict
    /// OpenAI-compatible providers reject the following tool results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<serde_json::Value>,
    /// Set only on role="tool" messages: the id of the call answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Thinking text of an assistant turn, echoed back only when
    /// set. Some thinking-mode endpoints require it on tool-call
    /// turns; endpoints that never produced it never see the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
}

impl Message {
    pub fn user(content: &str) -> Self {
        Self {
            role: "user".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }
    pub fn system(content: &str) -> Self {
        Self {
            role: "system".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }
    pub fn assistant(content: &str) -> Self {
        Self {
            role: "assistant".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }
    pub fn assistant_tool_calls(content: Option<String>, tool_calls: serde_json::Value) -> Self {
        Self {
            role: "assistant".into(),
            content,
            tool_calls: Some(tool_calls),
            tool_call_id: None,
            reasoning_content: None,
        }
    }
    pub fn tool_result(tool_call_id: &str, content: &str) -> Self {
        Self {
            role: "tool".into(),
            content: Some(content.into()),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            reasoning_content: None,
        }
    }
    /// Attach thinking text to an assistant turn for echo-back.
    pub fn with_reasoning_content(mut self, reasoning_content: Option<String>) -> Self {
        self.reasoning_content = reasoning_content;
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Parsed arguments. `{}` when the provider sent no arguments
    /// or sent text that is not valid JSON (e.g. truncated);
    /// [`ToolCall::arguments_raw`] keeps the original text.
    pub arguments: serde_json::Value,
    /// Argument text exactly as accumulated from the provider.
    #[serde(default)]
    pub arguments_raw: String,
    /// Provider-specific fields carried on the call, kept so the
    /// assistant turn can echo them back verbatim. Gemini's
    /// OpenAI-compatible port signs every call with
    /// `extra_content.google.thought_signature` and rejects the next
    /// request with HTTP 400 when the signature is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Input tokens served from the provider's prompt cache.
    /// (Field name kept from the original API; see
    /// [`Usage::cached_input_tokens`].)
    pub cached_tokens: u64,
    /// Thinking tokens, when the provider reports them separately.
    /// Usually already counted inside `output_tokens`.
    pub reasoning_tokens: u64,
    /// Provider-reported total, or input + output when unreported.
    pub total_tokens: u64,
}

impl Usage {
    pub fn cached_input_tokens(&self) -> u64 {
        self.cached_tokens
    }
}

/// Why generation stopped, normalized across providers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    /// Model finished its turn (`stop`).
    EndTurn,
    /// Output token limit hit (`length`); text and tool-call
    /// arguments may be truncated mid-way.
    MaxTokens,
    /// Model wants tool calls executed (`tool_calls`).
    ToolCalls,
    /// Model refused or the provider filtered the output
    /// (`refusal` / `content_filter`).
    Refusal,
    /// Generation failed provider-side (`error`).
    Error,
    /// Anything else; carries the provider's raw string.
    Other(String),
}

impl FinishReason {
    /// Stable snake_case name, for protocol events and logs.
    pub fn as_str(&self) -> &str {
        match self {
            FinishReason::EndTurn => "end_turn",
            FinishReason::MaxTokens => "max_tokens",
            FinishReason::ToolCalls => "tool_calls",
            FinishReason::Refusal => "refusal",
            FinishReason::Error => "error",
            FinishReason::Other(_) => "other",
        }
    }

    fn from_raw(raw: Option<&str>, has_tool_calls: bool) -> Self {
        match raw {
            Some("stop") | Some("end_turn") | None => {
                // Some providers report `stop` (or nothing) even
                // when the turn carries tool calls.
                if has_tool_calls {
                    FinishReason::ToolCalls
                } else {
                    FinishReason::EndTurn
                }
            }
            Some("length") | Some("max_tokens") => FinishReason::MaxTokens,
            Some("tool_calls") | Some("function_call") => FinishReason::ToolCalls,
            Some("refusal") | Some("content_filter") => FinishReason::Refusal,
            Some("error") => FinishReason::Error,
            Some(other) => FinishReason::Other(other.to_string()),
        }
    }
}

/// The assembled result of one model call.
///
/// Truncation handling: when [`ChatResponse::is_truncated`] is
/// true, `content` holds the partial visible text; a caller can
/// continue by appending it as an assistant message and asking
/// the model to continue. Tool calls in a truncated response may
/// have incomplete argument JSON and should not be executed
/// blindly. An empty response ([`ChatResponse::is_empty`]) with
/// `EndTurn` is the other degenerate case worth retrying.
#[derive(Debug, Clone)]
pub struct ChatResponse {
    pub content: Option<String>,
    /// Accumulated thinking text, kept apart from `content`.
    pub reasoning_content: Option<String>,
    /// Accumulated refusal text, when the model refused.
    pub refusal: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    /// The provider's tool_calls array, for echoing back verbatim
    /// on the assistant turn. On the streaming path this is
    /// reconstructed from the accumulated fragments with ids,
    /// names, and argument text preserved exactly.
    pub raw_tool_calls: Option<serde_json::Value>,
    pub usage: Option<Usage>,
    pub finish_reason: FinishReason,
    /// The provider's raw finish-reason string, when it sent one.
    pub finish_reason_raw: Option<String>,
}

impl ChatResponse {
    /// Output hit the token limit; `content` is partial.
    pub fn is_truncated(&self) -> bool {
        self.finish_reason == FinishReason::MaxTokens
    }

    /// No visible text, no tool calls, no refusal.
    pub fn is_empty(&self) -> bool {
        self.content.as_deref().unwrap_or("").is_empty()
            && self.tool_calls.is_empty()
            && self.refusal.as_deref().unwrap_or("").is_empty()
    }
}

/// Whether a provider error message says the request did not fit the
/// model's context window.
///
/// Every vendor words this differently, and the distinction matters: a
/// rate-limit or quota error must never trigger a compaction (the
/// conversation is fine, the account is not), and a context overflow must
/// not be retried blindly. The patterns below cover OpenAI, Azure,
/// DeepSeek, vLLM, llama.cpp, Ollama and Anthropic's compatible gateways;
/// the exclusions run first because a quota message often says "tokens"
/// and "too long" in the same sentence.
///
/// Pure text in, bool out: the caller decides whether to compact.
pub fn is_context_overflow_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    // Not a context problem: the account, the clock or the credentials.
    const NOT_OVERFLOW: [&str; 8] = [
        "rate limit",
        "tokens per minute",
        "requests per minute",
        "tpm",
        "rpm",
        "timed out",
        "timeout",
        "unauthorized",
    ];
    if NOT_OVERFLOW.iter().any(|pattern| lower.contains(pattern)) {
        return false;
    }
    const OVERFLOW: [&str; 13] = [
        "maximum context length",
        "context length",
        "context_length_exceeded",
        "model_context_window_exceeded",
        "context window",
        "prompt is too long",
        "input is too long",
        "too long for this model",
        "reduce the length of the messages",
        "exceeds the available context",
        "maximum number of tokens",
        "too many tokens",
        "string too long",
    ];
    OVERFLOW.iter().any(|pattern| lower.contains(pattern))
}

/// How long the `/models` probe may take. Short on purpose: it runs while a run
/// is starting, and a context window that could not be read is a fallback, not a
/// reason to make the user wait.
pub const DEFAULT_MODELS_TIMEOUT: Duration = Duration::from_secs(5);

/// The context window a `GET {base_url}/models` endpoint reports for `model`,
/// or `None` when it reports none.
///
/// Vendors agree on the endpoint and disagree on the field: the window is
/// `context_length` at OpenRouter, `max_model_len` at vLLM, `context_window` and
/// `max_context_tokens` elsewhere, sometimes on the model entry and sometimes
/// inside a `metadata` object. This reads all four in both places and accepts a
/// number or a numeric string.
///
/// Every other outcome is `None`, never an error: no answer within
/// [`DEFAULT_MODELS_TIMEOUT`], a non-2xx status, a body that is not JSON, an
/// endpoint that lists no such model, a window of zero. A probe runs while a
/// session starts and its answer only picks a tier, so it must not be able to
/// break the run it is trying to help — the caller falls back to its own
/// knowledge instead. The API key goes out as a bearer token when set, and
/// nothing here is logged.
pub async fn model_context_window(base_url: &str, api_key: &str, model: &str) -> Option<u32> {
    let base_url = base_url.trim_end_matches('/');
    if base_url.is_empty() {
        return None;
    }
    let mut request = reqwest::Client::new()
        .get(format!("{base_url}/models"))
        .header(reqwest::header::ACCEPT, "application/json");
    if !api_key.is_empty() {
        request = request.bearer_auth(api_key);
    }
    // The same timeout bounds the headers and the body: a listing endpoint
    // answers in one response, and a body that trickles is no more useful than
    // one that never arrives.
    let body = tokio::time::timeout(DEFAULT_MODELS_TIMEOUT, async {
        let response = request.send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.text().await.ok()
    })
    .await
    .ok()??;
    let listing: serde_json::Value = serde_json::from_str(&body).ok()?;
    window_from_listing(&listing, model)
}

/// Field names a model listing has used for the context window, in the order
/// tried. Ordered so the most specific name wins when a vendor sends two.
const CONTEXT_WINDOW_FIELDS: [&str; 4] = [
    "context_length",
    "context_window",
    "max_context_tokens",
    "max_model_len",
];

/// The window reported for `model` in a `/models` body.
///
/// The listing shape is usually `{"data": [{"id": ...}]}`, and a bare array or a
/// `models` key when it is not. The model is matched by id, then case
/// insensitively, and a listing that holds exactly one model is taken to be that
/// model: an endpoint serving one model cannot be reporting another's window.
fn window_from_listing(listing: &serde_json::Value, model: &str) -> Option<u32> {
    let entries: &[serde_json::Value] = match listing {
        serde_json::Value::Array(entries) => entries,
        _ => listing
            .get("data")
            .or_else(|| listing.get("models"))
            .and_then(serde_json::Value::as_array)?,
    };
    let id_of = |entry: &serde_json::Value| {
        entry
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let entry = entries
        .iter()
        .find(|entry| id_of(entry).as_deref() == Some(model))
        .or_else(|| {
            entries
                .iter()
                .find(|entry| id_of(entry).is_some_and(|id| id.eq_ignore_ascii_case(model)))
        })
        .or_else(|| (entries.len() == 1).then(|| &entries[0]))?;
    // The entry itself, then its `metadata` object: both are places vendors
    // have put the same number.
    let sources = [Some(entry), entry.get("metadata")];
    for source in sources.into_iter().flatten() {
        for field in CONTEXT_WINDOW_FIELDS {
            if let Some(window) = source.get(field).and_then(window_value) {
                return Some(window);
            }
        }
    }
    None
}

/// One reported window as a token count. A number or a numeric string, above
/// zero, clamped to what `u32` can hold: no model has four billion tokens of
/// context, and the callers' arithmetic is in `u32` all the way down.
fn window_value(value: &serde_json::Value) -> Option<u32> {
    let raw = match value {
        serde_json::Value::Number(number) => number.as_u64()?,
        serde_json::Value::String(text) => text.trim().parse::<u64>().ok()?,
        _ => return None,
    };
    (raw > 0).then(|| u32::try_from(raw).unwrap_or(u32::MAX))
}

/// One typed delta from a streaming model call.
///
/// Ordering: any number of text / thinking / refusal / tool-call
/// deltas in wire order, then at most one [`StreamEvent::Usage`],
/// then exactly one terminal event: [`StreamEvent::Done`] on
/// success or [`StreamEvent::Error`] on failure. The `Err` is
/// still returned to the caller after an `Error` event, so
/// callers should report failure once, not twice.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// Visible assistant text fragment.
    TextDelta { text: String },
    /// Thinking/reasoning fragment. Never part of visible text.
    ThinkingDelta { text: String },
    /// Refusal fragment, kept apart from visible text.
    RefusalDelta { text: String },
    /// One tool-call fragment. `index` identifies which call the
    /// fragment belongs to (calls may interleave). `id` / `name`
    /// are present only on the fragment(s) that carry them;
    /// `arguments_delta` is a raw JSON text fragment to append.
    /// A fragment may be entirely empty (a start marker).
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments_delta: String,
    },
    /// Final token usage, emitted once at the end when the
    /// provider reported it.
    Usage(Usage),
    /// Stream completed; carries the normalized finish reason.
    Done { finish_reason: FinishReason },
    /// Stream failed; the same failure is returned as `Err`.
    Error { message: String },
}

/// Optional per-request knobs. `None` fields are not sent, so the
/// provider's own defaults apply.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatOptions {
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    /// Override the provider's `reasoning_effort` for this one call.
    /// `Some(None)` sends no effort at all — a summariser does not
    /// need thinking — `Some(Some(effort))` sets one, and `None`
    /// keeps whatever the provider was configured with.
    pub reasoning_effort: Option<Option<String>>,
}

/// Caller-supplied provider configuration.
#[derive(Clone)]
pub struct ProviderConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// Bound on waiting for response headers. Does not bound a
    /// stream that has already started.
    pub header_timeout: Duration,
    /// Attempts for one call, the first try included. `1` disables
    /// retry.
    pub max_attempts: u32,
    /// First backoff delay; doubles per attempt and is capped at
    /// [`MAX_RETRY_DELAY`].
    pub retry_base_delay: Duration,
    /// Sent as `HTTP-Referer` when set. OpenRouter uses it for
    /// attribution; other endpoints ignore it.
    pub referer: Option<String>,
    /// Sent as `X-Title` when set, alongside `referer`.
    pub title: Option<String>,
    /// Sent as `reasoning_effort` when set (`low`, `medium`, `high`).
    /// Endpoints that reason on request — Agnes only reasons when asked
    /// — stay silent without it; endpoints that always reason ignore
    /// it. `None` sends nothing, so a profile that never sets it gets
    /// exactly the request it got before.
    pub reasoning_effort: Option<String>,
    /// Sent as `max_tokens` when the profile states a cap and the call
    /// states none. A call's own [`ChatOptions::max_tokens`] wins, which
    /// is what keeps a summariser on the budget it asked for: the
    /// profile bounds an answer, not the housekeeping around one.
    /// `None` sends nothing, so a profile that never sets it gets
    /// exactly the request it got before.
    pub max_output_tokens: Option<u32>,
}

impl ProviderConfig {
    pub fn new(base_url: &str, api_key: &str, model: &str) -> Self {
        Self {
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
            model: model.to_string(),
            header_timeout: DEFAULT_HEADER_TIMEOUT,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            retry_base_delay: DEFAULT_RETRY_BASE_DELAY,
            referer: None,
            title: None,
            reasoning_effort: None,
            max_output_tokens: None,
        }
    }

    pub fn with_header_timeout(mut self, header_timeout: Duration) -> Self {
        self.header_timeout = header_timeout;
        self
    }

    pub fn with_retry(mut self, max_attempts: u32, retry_base_delay: Duration) -> Self {
        self.max_attempts = max_attempts.max(1);
        self.retry_base_delay = retry_base_delay;
        self
    }

    /// Attribution headers for proxies that want them (OpenRouter).
    /// Empty strings are treated as unset.
    pub fn with_app_headers(mut self, referer: &str, title: &str) -> Self {
        self.referer = non_empty(referer.trim().to_string());
        self.title = non_empty(title.trim().to_string());
        self
    }

    /// Ask a reasoning-capable endpoint for its thinking. Empty means
    /// "send nothing": the endpoint's own default then decides.
    pub fn with_reasoning_effort(mut self, effort: &str) -> Self {
        self.reasoning_effort = non_empty(effort.trim().to_ascii_lowercase());
        self
    }
}

impl fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"***")
            .field("model", &self.model)
            .field("header_timeout", &self.header_timeout)
            .field("max_attempts", &self.max_attempts)
            .field("retry_base_delay", &self.retry_base_delay)
            .field("referer", &self.referer)
            .field("title", &self.title)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("max_output_tokens", &self.max_output_tokens)
            .finish()
    }
}

/// The four things that point a provider at one place: the base URL a request is
/// built from, the key it carries, and the attribution headers a proxy may ask
/// for.
///
/// One value rather than four arguments because the model panel resolves all four
/// from a profile at once — its key may come from the environment rather than
/// from the file — and hands them over together. A setter taking them one by one
/// would let a caller move the endpoint and leave half of it behind.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Endpoint {
    pub base_url: String,
    pub api_key: String,
    pub referer: Option<String>,
    pub title: Option<String>,
}

/// Written by hand so the key is masked the way
/// [`OpenAiCompatibleProvider`]'s own debug output masks it: this value is held
/// by panels and printed by failing tests, and a secret is not something either
/// should show.
impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Endpoint")
            .field("base_url", &self.base_url)
            .field("api_key", &"***")
            .field("referer", &self.referer)
            .field("title", &self.title)
            .finish()
    }
}

/// One provider for everything, OpenAI-compatible.
/// Aivora Router, DeepSeek, OpenRouter all speak this shape.
/// Do NOT add a second provider yet. One works, then add more.
#[derive(Clone)]
pub struct OpenAiCompatibleProvider {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    header_timeout: Duration,
    max_attempts: u32,
    retry_base_delay: Duration,
    referer: Option<String>,
    title: Option<String>,
    reasoning_effort: Option<String>,
    /// The cap the profile states, sent for every call that names none of
    /// its own. See [`ProviderConfig::max_output_tokens`].
    max_output_tokens: Option<u32>,
    client: reqwest::Client,
}

impl fmt::Debug for OpenAiCompatibleProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleProvider")
            .field("base_url", &self.base_url)
            .field("api_key", &"***")
            .field("model", &self.model)
            .field("header_timeout", &self.header_timeout)
            .field("max_attempts", &self.max_attempts)
            .field("retry_base_delay", &self.retry_base_delay)
            .field("referer", &self.referer)
            .field("title", &self.title)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("max_output_tokens", &self.max_output_tokens)
            .finish_non_exhaustive()
    }
}

impl OpenAiCompatibleProvider {
    pub fn new(base_url: &str, api_key: &str, model: &str) -> Self {
        Self::with_config(ProviderConfig::new(base_url, api_key, model))
    }

    pub fn with_config(config: ProviderConfig) -> Self {
        Self {
            base_url: config.base_url.trim_end_matches('/').to_string(),
            api_key: config.api_key,
            model: config.model,
            header_timeout: config.header_timeout,
            max_attempts: config.max_attempts.max(1),
            retry_base_delay: config.retry_base_delay,
            referer: config.referer,
            title: config.title,
            reasoning_effort: config.reasoning_effort,
            max_output_tokens: config.max_output_tokens,
            client: reqwest::Client::new(),
        }
    }

    /// Base URL and key from `AIVORA_BASE_URL` / `AIVORA_API_KEY`.
    /// The model stays an explicit argument.
    pub fn from_env(model: &str) -> Result<Self> {
        let base_url = std::env::var("AIVORA_BASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .context("AIVORA_BASE_URL is not set")?;
        let api_key = std::env::var("AIVORA_API_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .context("AIVORA_API_KEY is not set")?;
        Ok(Self::new(&base_url, &api_key, model))
    }

    pub fn with_header_timeout(mut self, header_timeout: Duration) -> Self {
        self.header_timeout = header_timeout;
        self
    }

    pub fn set_header_timeout(&mut self, header_timeout: Duration) {
        self.header_timeout = header_timeout;
    }

    pub fn header_timeout(&self) -> Duration {
        self.header_timeout
    }

    pub fn with_retry(mut self, max_attempts: u32, retry_base_delay: Duration) -> Self {
        self.max_attempts = max_attempts.max(1);
        self.retry_base_delay = retry_base_delay;
        self
    }

    /// Attribution headers for proxies that want them (OpenRouter).
    /// Empty strings are treated as unset.
    pub fn with_app_headers(mut self, referer: &str, title: &str) -> Self {
        self.referer = non_empty(referer.trim().to_string());
        self.title = non_empty(title.trim().to_string());
        self
    }

    /// Ask a reasoning-capable endpoint for its thinking. Empty means
    /// "send nothing": the endpoint's own default then decides.
    pub fn with_reasoning_effort(mut self, effort: &str) -> Self {
        self.reasoning_effort = non_empty(effort.trim().to_ascii_lowercase());
        self
    }

    /// Bound every answer this provider asks for, unless a call states its
    /// own cap. `None` sends nothing, which is what a profile that writes no
    /// `max_output_tokens` asks for: the endpoint decides.
    pub fn with_max_output_tokens(mut self, tokens: Option<u32>) -> Self {
        self.max_output_tokens = tokens;
        self
    }

    /// Replace the cap the next answer is bounded by, without rebuilding the
    /// provider around it — the same shape [`Self::with_reasoning_effort`] has,
    /// for the same reason: a panel that moves a profile moves this with it.
    pub fn set_max_output_tokens(&mut self, tokens: Option<u32>) {
        self.max_output_tokens = tokens;
    }

    /// Point the next request somewhere else: another base URL, another key, and
    /// the attribution headers that go with them.
    ///
    /// The client, the two timeouts, the retry policy and the reasoning switch
    /// stay as they are. A panel that moved the endpoint must not also forget how
    /// this session was told to think — a request that reached the right vendor
    /// with the wrong effort would be the other half of the same bug. The URL is
    /// trimmed the way [`Self::with_config`] trims it, so a configured base URL
    /// and an applied one spell the same endpoint; an empty header means "send
    /// none", which is how a switch to a profile that sets no `referer` takes the
    /// previous profile's away.
    pub fn set_endpoint(&mut self, endpoint: &Endpoint) {
        self.base_url = endpoint.base_url.trim_end_matches('/').to_string();
        self.api_key = endpoint.api_key.clone();
        self.referer = non_empty(
            endpoint
                .referer
                .clone()
                .unwrap_or_default()
                .trim()
                .to_string(),
        );
        self.title = non_empty(
            endpoint
                .title
                .clone()
                .unwrap_or_default()
                .trim()
                .to_string(),
        );
    }

    /// The endpoint the next request goes to, as one value: what
    /// [`Self::set_endpoint`] most recently put there, or what the provider was
    /// built with when nothing has moved it.
    pub fn endpoint(&self) -> Endpoint {
        Endpoint {
            base_url: self.base_url.clone(),
            api_key: self.api_key.clone(),
            referer: self.referer.clone(),
            title: self.title.clone(),
        }
    }

    /// One model call, deltas discarded. Runs on the streaming
    /// path, so the endpoint must support SSE streaming.
    pub async fn chat(
        &self,
        messages: &[Message],
        tools: &[serde_json::Value],
    ) -> Result<ChatResponse> {
        self.chat_stream(messages, tools, &mut |_: StreamEvent| {})
            .await
    }

    pub async fn chat_with_options(
        &self,
        messages: &[Message],
        tools: &[serde_json::Value],
        options: &ChatOptions,
    ) -> Result<ChatResponse> {
        self.chat_stream_with_options(messages, tools, options, &mut |_: StreamEvent| {})
            .await
    }

    /// One streaming model call. `on_event` is called synchronously
    /// for each delta as it arrives; the assembled response is
    /// returned at the end. Dropping this future cancels the
    /// request and closes the connection.
    pub async fn chat_stream(
        &self,
        messages: &[Message],
        tools: &[serde_json::Value],
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<ChatResponse> {
        self.chat_stream_with_options(messages, tools, &ChatOptions::default(), on_event)
            .await
    }

    pub async fn chat_stream_with_options(
        &self,
        messages: &[Message],
        tools: &[serde_json::Value],
        options: &ChatOptions,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<ChatResponse> {
        match self
            .chat_stream_inner(messages, tools, options, &mut *on_event)
            .await
        {
            Ok(resp) => Ok(resp),
            Err(e) => {
                // Redact the returned error itself, not only the
                // Error event: a mid-stream provider error message
                // can echo the key back, and callers log the Err.
                // The context chain is flattened into the message
                // so nothing unredacted rides along in a source.
                let message = self.redact(&format!("{e:#}"));
                on_event(StreamEvent::Error {
                    message: message.clone(),
                });
                Err(anyhow::anyhow!(message))
            }
        }
    }

    async fn chat_stream_inner(
        &self,
        messages: &[Message],
        tools: &[serde_json::Value],
        options: &ChatOptions,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<ChatResponse> {
        let url = format!("{}/chat/completions", self.base_url);
        // `stream_options` is optional in the spec, so a proxy that
        // rejects the whole request over it is worth one narrower
        // resend instead of a failed turn.
        let mut include_usage = true;
        let mut attempt = 0u32;
        let mut resp = loop {
            attempt += 1;
            let body = self.request_body(messages, tools, options, include_usage);
            match self.send(&url, &body).await {
                SendOutcome::Ready(resp) => break resp,
                SendOutcome::StreamOptionsRejected if include_usage => {
                    include_usage = false;
                    // Not a failed attempt: the request was refused on
                    // shape, so the retry budget is untouched.
                    attempt -= 1;
                }
                SendOutcome::StreamOptionsRejected => anyhow::bail!(
                    "provider rejected stream_options even when omitted; \
                     its request shape is not OpenAI-compatible"
                ),
                SendOutcome::Failed {
                    error,
                    retry_after,
                    retryable,
                } => {
                    if !retryable || attempt >= self.max_attempts {
                        return Err(error);
                    }
                    tokio::time::sleep(self.backoff(attempt, retry_after)).await;
                }
            }
        };

        // Headers are in hand and nothing has been decoded yet, so first
        // settle what actually answered. A proxy in front of the endpoint,
        // or a `base_url` missing its `/v1`, replies `200` with a web
        // page; decoding that as events reports the empty stream it
        // produced and never mentions the page that caused it.
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .trim()
            .to_string();
        let ctype = content_type.to_ascii_lowercase();
        // A few endpoints ignore `stream: true` and answer with a
        // plain JSON body. Parse that shape too instead of
        // reporting an empty stream.
        let is_json = ctype.contains("application/json");
        let is_event_stream = ctype.contains("text/event-stream");

        // The opening bytes can confess to a page even when the header
        // does not, and a page is only recognisable at its start, so they
        // are read once here and kept: when they turn out to begin a
        // stream they still have to reach the decoder below.
        let mut head: Vec<u8> = Vec::new();
        while head.len() < HTML_PROBE_BYTES && could_still_open_html(&head) {
            match resp.chunk().await.context("read provider body failed")? {
                Some(chunk) => head.extend_from_slice(&chunk),
                None => break,
            }
        }

        let opens_page = opens_like_html(&head);
        if opens_page || ctype.contains("text/html") {
            return Err(self.html_page_error(&url, &content_type, opens_page));
        }
        if !is_json && !is_event_stream {
            // Neither shape this layer speaks. Name what arrived and the
            // start of it, so a moved endpoint or a proxy is visible here
            // rather than as an empty stream much later.
            let mut body = head;
            while body.len() < UNEXPECTED_BODY_BYTES {
                match resp.chunk().await.context("read provider body failed")? {
                    Some(chunk) => body.extend_from_slice(&chunk),
                    None => break,
                }
            }
            let start = self.redact(&truncate(&String::from_utf8_lossy(&body), 200));
            let named = non_empty(content_type).unwrap_or_else(|| "none".to_string());
            anyhow::bail!(
                "provider answered with an unexpected Content-Type ({named}): neither an \
                 event stream nor a JSON completion, and its body starts: {start}"
            );
        }
        if is_json {
            let mut body = head;
            while let Some(chunk) = resp.chunk().await.context("read provider body failed")? {
                body.extend_from_slice(&chunk);
            }
            let text = String::from_utf8_lossy(&body);
            let v: serde_json::Value =
                serde_json::from_str(&text).context("provider JSON parse failed")?;
            let mut acc = StreamAccumulator::default();
            acc.apply_non_streaming(&v, on_event)?;
            return Ok(acc.finish(on_event));
        }

        let mut decoder = SseDecoder::default();
        let mut acc = StreamAccumulator::default();
        // What was read to look at the body is the stream's beginning:
        // decode it as if it had just arrived, or the caller never sees
        // its first deltas.
        for payload in decoder.push(&head) {
            acc.apply_payload(&payload, on_event)?;
        }
        while !acc.saw_done {
            let Some(chunk) = resp.chunk().await.context("read provider stream failed")? else {
                break;
            };
            for payload in decoder.push(&chunk) {
                acc.apply_payload(&payload, on_event)?;
            }
        }
        if !acc.saw_done {
            for payload in decoder.finish() {
                acc.apply_payload(&payload, on_event)?;
            }
        }
        if !acc.saw_done && acc.finish_reason_raw.is_none() {
            // Transport ended mid-generation. Partial text and
            // tool fragments were already delivered as deltas.
            anyhow::bail!("provider stream ended without a finish reason");
        }
        Ok(acc.finish(on_event))
    }

    /// What to say when a web page answers a chat request: the URL that
    /// was asked, the evidence that the answer is a page rather than an
    /// API stream, and the mistake that usually produces it. The page
    /// itself is never quoted — the caller needs to know why the stream
    /// was empty, not to read the site.
    fn html_page_error(
        &self,
        url: &str,
        content_type: &str,
        body_opens_page: bool,
    ) -> anyhow::Error {
        let named = non_empty(content_type.to_string());
        let evidence = match (body_opens_page, named) {
            (true, Some(named)) => format!("its body begins a page ({named})"),
            (true, None) => "its body begins a page".to_string(),
            (false, Some(named)) => format!("it answered {named}"),
            (false, None) => "it answered with no Content-Type at all".to_string(),
        };
        anyhow::anyhow!(
            "provider endpoint answered with an HTML page rather than an API stream: \
             {} {evidence}; base_url is probably missing /v1",
            self.redact(url)
        )
    }

    /// Strip the API key out of provider-supplied text before it
    /// can reach an error message or a log.
    fn redact(&self, text: &str) -> String {
        if self.api_key.is_empty() {
            text.to_string()
        } else {
            text.replace(&self.api_key, "***")
        }
    }

    /// Request body for one attempt. `include_usage` is cleared after
    /// a proxy rejects `stream_options`.
    fn request_body(
        &self,
        messages: &[Message],
        tools: &[serde_json::Value],
        options: &ChatOptions,
        include_usage: bool,
    ) -> serde_json::Value {
        let mut body = serde_json::json!({
            "model": self.model,
            "messages": messages,
            "stream": true,
        });
        if include_usage {
            body["stream_options"] = serde_json::json!({ "include_usage": true });
        }
        if !tools.is_empty() {
            body["tools"] = serde_json::json!(tools);
        }
        // The call's own cap first: the compactor asks for a budget of its own
        // and must get exactly that, while a plain turn names none and therefore
        // inherits the profile's. Falling back the other way round would let a
        // profile cap quietly resize a summary.
        if let Some(max_tokens) = options.max_tokens.or(self.max_output_tokens) {
            body["max_tokens"] = serde_json::json!(max_tokens);
        }
        if let Some(temperature) = options.temperature {
            body["temperature"] = serde_json::json!(temperature);
        }
        let effort = match &options.reasoning_effort {
            Some(override_effort) => override_effort.as_deref(),
            None => self.reasoning_effort.as_deref(),
        };
        if let Some(effort) = effort {
            body["reasoning_effort"] = serde_json::json!(effort);
        }
        body
    }

    /// One HTTP attempt: classification only, never a wait, so the
    /// caller owns the retry policy.
    async fn send(&self, url: &str, body: &serde_json::Value) -> SendOutcome {
        let mut request = self
            .client
            .post(url)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .json(body);
        if let Some(referer) = &self.referer {
            request = request.header("HTTP-Referer", referer);
        }
        if let Some(title) = &self.title {
            request = request.header("X-Title", title);
        }
        // Local endpoints often need no key; an empty bearer token
        // makes some of them reject the request.
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }

        // Header timeout only: once headers arrive, the stream is
        // bounded by the caller dropping this future. A timeout is
        // never retried — the caller already spent the full budget on
        // an endpoint that is not answering.
        let resp = match tokio::time::timeout(self.header_timeout, request.send()).await {
            Err(_) => {
                return SendOutcome::Failed {
                    error: anyhow::anyhow!(
                        "provider response headers timed out after {:?}",
                        self.header_timeout
                    ),
                    retry_after: None,
                    retryable: false,
                }
            }
            Ok(Err(e)) => {
                return SendOutcome::Failed {
                    error: anyhow::anyhow!(
                        "provider request failed: {}",
                        self.redact(&format!("{e:#}"))
                    ),
                    retry_after: None,
                    retryable: true,
                }
            }
            Ok(Ok(resp)) => resp,
        };

        let status = resp.status();
        if status.is_success() {
            return SendOutcome::Ready(resp);
        }
        let retry_after = retry_after(&resp);
        let text = resp.text().await.unwrap_or_default();
        let detail = self.redact(&truncate(&text, 2000));
        if status == reqwest::StatusCode::BAD_REQUEST && mentions_stream_options(&detail) {
            return SendOutcome::StreamOptionsRejected;
        }
        SendOutcome::Failed {
            error: anyhow::anyhow!("provider {status}: {detail}"),
            retry_after,
            retryable: is_retryable_status(status),
        }
    }

    /// Exponential backoff for the given (1-based) failed attempt,
    /// jittered and capped at [`MAX_RETRY_DELAY`]. A server
    /// `Retry-After` wins over the computed delay.
    fn backoff(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        if let Some(hint) = retry_after {
            return hint.min(MAX_RETRY_DELAY);
        }
        let factor = 1u32 << attempt.saturating_sub(1).min(8);
        let base = self
            .retry_base_delay
            .saturating_mul(factor)
            .min(MAX_RETRY_DELAY);
        // Jitter spreads bursts from concurrent sessions. The clock
        // supplies spread only; it never decides the delay itself.
        let span = (base.as_millis() / 4).max(1) as u64;
        let jitter = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::from(d.subsec_nanos()) % span)
            .unwrap_or(0);
        (base + Duration::from_millis(jitter)).min(MAX_RETRY_DELAY)
    }
}

/// Outcome of one HTTP attempt.
enum SendOutcome {
    Ready(reqwest::Response),
    /// `400` naming `stream_options`: resend once without it.
    StreamOptionsRejected,
    Failed {
        error: anyhow::Error,
        retry_after: Option<Duration>,
        retryable: bool,
    },
}

/// `Retry-After` in seconds, when the server sent a parseable one.
/// The HTTP-date form is ignored: the computed backoff substitutes,
/// and parsing dates would pull in a clock library.
fn retry_after(resp: &reqwest::Response) -> Option<Duration> {
    let raw = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    raw.parse::<f64>()
        .ok()
        .filter(|secs| secs.is_finite() && *secs > 0.0)
        .map(Duration::from_secs_f64)
}

/// Only transient failures are retried. A rejected request — bad
/// schema, bad key, unknown model — is deterministic, so retrying it
/// just burns the user's time.
fn is_retryable_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 429 | 500 | 502 | 503 | 504)
}

/// A proxy that does not implement `stream_options` rejects the whole
/// request and names the field; that is recoverable by dropping it.
fn mentions_stream_options(body: &str) -> bool {
    body.to_ascii_lowercase().contains("stream_options")
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let cut: String = text.chars().take(max_chars).collect();
        format!("{cut}...")
    }
}

/// Bytes read before the body is judged: enough for a document marker to
/// arrive whole behind leading whitespace, and few enough that a real
/// stream is not read ahead of the decoder.
const HTML_PROBE_BYTES: usize = 64;

/// How much of an answer this layer does not speak is kept before its
/// start is quoted. Sized for the two hundred characters the message
/// shows even when they are multi-byte.
const UNEXPECTED_BODY_BYTES: usize = 4096;

/// The markers that open an HTML document. Lowercase, because the body is
/// folded to lowercase as it is compared, never the other way round.
const HTML_MARKERS: [&str; 2] = ["<!doctype", "<html"];

/// The body with the whitespace a page may open with taken off.
fn trim_leading_space(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    &bytes[start..]
}

/// The body begins like an HTML document, whatever `Content-Type` claimed:
/// this is a page being served where an API answer was expected.
fn opens_like_html(bytes: &[u8]) -> bool {
    let head = trim_leading_space(bytes);
    HTML_MARKERS
        .iter()
        .any(|marker| matches_prefix(head, marker.as_bytes()))
}

/// Whether `bytes` are still too short — or still only whitespace — to
/// rule out an HTML opening, so one more chunk is worth reading.
fn could_still_open_html(bytes: &[u8]) -> bool {
    let head = trim_leading_space(bytes);
    if head.is_empty() {
        return true;
    }
    HTML_MARKERS.iter().any(|marker| {
        let marker = marker.as_bytes();
        head.len() < marker.len() && matches_prefix(head, &marker[..head.len()])
    })
}

/// Case-insensitive prefix test done on bytes: the markers are ASCII, and
/// a body under suspicion may hold anything at all, so nothing here may
/// assume it is text.
fn matches_prefix(bytes: &[u8], prefix: &[u8]) -> bool {
    bytes.len() >= prefix.len()
        && bytes
            .iter()
            .zip(prefix)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// Incremental server-sent-events decoder. Feed raw body bytes in
/// any chunking; get back complete `data:` payloads. Comment
/// lines (`: keepalive`) and non-data fields are ignored.
#[derive(Default)]
struct SseDecoder {
    buf: Vec<u8>,
    data_lines: Vec<String>,
}

impl SseDecoder {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(bytes);
        let mut payloads = Vec::new();
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop(); // '\n'
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            self.process_line(String::from_utf8_lossy(&line).into_owned(), &mut payloads);
        }
        payloads
    }

    /// Flush whatever is left at end of body, with or without a
    /// trailing newline / blank line.
    fn finish(&mut self) -> Vec<String> {
        let mut payloads = Vec::new();
        if !self.buf.is_empty() {
            let line = String::from_utf8_lossy(&self.buf).into_owned();
            self.buf.clear();
            let line = line.trim_end_matches(['\r', '\n']).to_string();
            self.process_line(line, &mut payloads);
        }
        if !self.data_lines.is_empty() {
            payloads.push(self.data_lines.join("\n"));
            self.data_lines.clear();
        }
        payloads
    }

    fn process_line(&mut self, line: String, payloads: &mut Vec<String>) {
        match line.strip_prefix("data:") {
            Some(rest) => {
                self.data_lines
                    .push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
            }
            None if line.is_empty() && !self.data_lines.is_empty() => {
                payloads.push(self.data_lines.join("\n"));
                self.data_lines.clear();
            }
            None => {}
        }
        // ':' comments and event:/id:/retry: fields carry nothing
        // this layer needs.
    }
}

#[derive(Default)]
struct ToolCallBuilder {
    id: String,
    name: String,
    arguments: String,
    /// Provider-specific fields to echo back (see [`ToolCall::extra`]).
    extra: Option<serde_json::Value>,
}

/// Assembles deltas into a [`ChatResponse`] while forwarding each
/// delta to the caller's callback.
#[derive(Default)]
struct StreamAccumulator {
    text: String,
    reasoning: String,
    refusal: String,
    tool_calls: BTreeMap<usize, ToolCallBuilder>,
    usage: Option<Usage>,
    finish_reason_raw: Option<String>,
    saw_done: bool,
    /// Removes leaked tool-call markup from `content`, see [`dsml`].
    dsml: DsmlFilter,
}

impl StreamAccumulator {
    fn apply_payload(
        &mut self,
        payload: &str,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<()> {
        let payload = payload.trim();
        if payload.is_empty() {
            return Ok(());
        }
        if payload == "[DONE]" {
            self.saw_done = true;
            return Ok(());
        }
        // Lenient reader: a non-JSON data line (some routers send
        // plain-text pings) is skipped, not fatal.
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(payload) {
            self.apply_chunk(&v, on_event)?;
        }
        Ok(())
    }

    fn apply_chunk(
        &mut self,
        v: &serde_json::Value,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<()> {
        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            let message = err["message"]
                .as_str()
                .or_else(|| err.as_str())
                .unwrap_or("unknown provider error");
            anyhow::bail!("provider error: {message}");
        }
        if let Some(usage) = v.get("usage").filter(|u| !u.is_null()) {
            self.usage = Some(parse_usage(usage));
        }
        let Some(choice) = v["choices"].get(0) else {
            return Ok(());
        };
        if let Some(raw) = choice["finish_reason"].as_str() {
            self.finish_reason_raw = Some(raw.to_string());
        }
        let delta = &choice["delta"];
        if !delta.is_object() {
            return Ok(());
        }

        // Thinking first: it precedes visible text on the wire,
        // and the two must never be merged. `reasoning_content`
        // and `reasoning` are alternate spellings of the same
        // field; take one, never both, or text would double.
        if let Some(thinking) =
            extract_text(&delta["reasoning_content"]).or_else(|| extract_text(&delta["reasoning"]))
        {
            if !thinking.is_empty() {
                self.reasoning.push_str(&thinking);
                on_event(StreamEvent::ThinkingDelta { text: thinking });
            }
        }
        if let Some(text) = extract_text(&delta["content"]).filter(|t| !t.is_empty()) {
            // Some endpoints leak tool calls as markup in `content`; the
            // filter shows the text and turns complete blocks into calls.
            for visible in self.dsml.push(&text) {
                self.text.push_str(&visible);
                on_event(StreamEvent::TextDelta { text: visible });
            }
        }
        if let Some(refusal) = extract_text(&delta["refusal"]).filter(|t| !t.is_empty()) {
            self.refusal.push_str(&refusal);
            on_event(StreamEvent::RefusalDelta { text: refusal });
        }

        if let Some(calls) = delta["tool_calls"].as_array() {
            for (pos, call) in calls.iter().enumerate() {
                let index = call["index"].as_u64().map(|i| i as usize).unwrap_or(pos);
                let id = call["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let name = call["function"]["name"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let arguments_delta = match &call["function"]["arguments"] {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Null => String::new(),
                    // A few endpoints send parsed arguments instead
                    // of a JSON text fragment.
                    other => other.to_string(),
                };
                let builder = self.tool_calls.entry(index).or_default();
                if builder.id.is_empty() {
                    builder.id = id.clone().unwrap_or_default();
                }
                if let Some(name) = &name {
                    if builder.name.is_empty() {
                        builder.name = name.clone();
                    } else if builder.name != *name {
                        // Name split across fragments.
                        builder.name.push_str(name);
                    }
                }
                builder.arguments.push_str(&arguments_delta);
                // A call may carry provider-specific fields (Gemini's
                // `extra_content.google.thought_signature`); they must
                // ride back out on the next request or it is rejected.
                if let Some(extra) = extra_fields(call) {
                    merge_extra(&mut builder.extra, extra);
                }
                on_event(StreamEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments_delta,
                });
            }
        }
        Ok(())
    }

    /// Feed a plain (non-streaming) completion body through the
    /// same accumulator, synthesizing one delta per part.
    fn apply_non_streaming(
        &mut self,
        v: &serde_json::Value,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
    ) -> Result<()> {
        let choice = &v["choices"][0];
        let message = &choice["message"];
        let chunk = serde_json::json!({
            "choices": [{
                "delta": {
                    "content": message["content"],
                    "reasoning_content": message["reasoning_content"],
                    "reasoning": message["reasoning"],
                    "refusal": message["refusal"],
                    "tool_calls": message["tool_calls"],
                },
                "finish_reason": choice["finish_reason"],
            }],
            "usage": v["usage"],
        });
        self.apply_chunk(&chunk, on_event)?;
        self.saw_done = true;
        Ok(())
    }

    fn finish(mut self, on_event: &mut (dyn FnMut(StreamEvent) + Send)) -> ChatResponse {
        // Flush the markup filter before the response is assembled: any call
        // it recovered still has to reach `finish_reason` and the echo array.
        let (visible, recovered) = self.dsml.finish();
        for text in visible {
            self.text.push_str(&text);
            on_event(StreamEvent::TextDelta { text });
        }
        let next_index = self
            .tool_calls
            .keys()
            .next_back()
            .map(|last| last + 1)
            .unwrap_or(0);
        for (offset, call) in recovered.into_iter().enumerate() {
            let index = next_index + offset;
            let id = format!("dsml_call_{}", index + 1);
            let arguments = call.arguments.clone();
            let builder = self.tool_calls.entry(index).or_default();
            builder.id = id.clone();
            builder.name = call.name.clone();
            builder.arguments = arguments.clone();
            on_event(StreamEvent::ToolCallDelta {
                index,
                id: Some(id),
                name: Some(call.name),
                arguments_delta: arguments,
            });
        }

        let mut tool_calls = Vec::new();
        let mut raw = Vec::new();
        for (index, builder) in &self.tool_calls {
            // An id is required to pair the tool result back;
            // synthesize a stable one when the provider sent none.
            let id = if builder.id.is_empty() {
                format!("call_{index}")
            } else {
                builder.id.clone()
            };
            let arguments: serde_json::Value =
                serde_json::from_str(&builder.arguments).unwrap_or_else(|_| serde_json::json!({}));
            let mut element = serde_json::json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": builder.name,
                    "arguments": builder.arguments,
                },
            });
            // Echo provider-specific fields at the top level of the
            // element, exactly where they arrived.
            if let (Some(obj), Some(extra)) = (
                element.as_object_mut(),
                builder.extra.as_ref().and_then(|e| e.as_object()),
            ) {
                for (key, value) in extra {
                    obj.insert(key.clone(), value.clone());
                }
            }
            raw.push(element);
            tool_calls.push(ToolCall {
                id,
                name: builder.name.clone(),
                arguments,
                arguments_raw: builder.arguments.clone(),
                extra: builder.extra.clone(),
            });
        }
        let finish_reason =
            FinishReason::from_raw(self.finish_reason_raw.as_deref(), !tool_calls.is_empty());
        if let Some(usage) = &self.usage {
            on_event(StreamEvent::Usage(usage.clone()));
        }
        on_event(StreamEvent::Done {
            finish_reason: finish_reason.clone(),
        });
        ChatResponse {
            content: non_empty(self.text),
            reasoning_content: non_empty(self.reasoning),
            refusal: non_empty(self.refusal),
            raw_tool_calls: if raw.is_empty() {
                None
            } else {
                Some(serde_json::Value::Array(raw))
            },
            tool_calls,
            usage: self.usage,
            finish_reason,
            finish_reason_raw: self.finish_reason_raw,
        }
    }
}

fn non_empty(s: String) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Provider-specific fields carried on a tool-call element that have to
/// be echoed back verbatim on the assistant turn. Gemini's
/// OpenAI-compatible port signs every call with
/// `extra_content.google.thought_signature` and answers the next request
/// with HTTP 400 (`Function call is missing a thought_signature`) when
/// the field is dropped.
fn extra_fields(call: &serde_json::Value) -> Option<serde_json::Value> {
    let mut out = serde_json::Map::new();
    for key in ["extra_content", "thought_signature"] {
        if !call[key].is_null() {
            out.insert(key.to_string(), call[key].clone());
        }
    }
    // Some ports nest the signature under `function` instead.
    if !out.contains_key("extra_content") && !call["function"]["extra_content"].is_null() {
        out.insert(
            "extra_content".to_string(),
            call["function"]["extra_content"].clone(),
        );
    }
    if out.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(out))
    }
}

/// Merge a fragment's extra fields into the accumulated set. Later
/// fragments win key by key, so a signature arriving whole in one
/// fragment after a partial one still ends up complete.
fn merge_extra(slot: &mut Option<serde_json::Value>, extra: serde_json::Value) {
    let serde_json::Value::Object(incoming) = extra else {
        return;
    };
    match slot {
        Some(serde_json::Value::Object(existing)) => {
            for (key, value) in incoming {
                existing.insert(key, value);
            }
        }
        _ => *slot = Some(serde_json::Value::Object(incoming)),
    }
}

/// Delta text arrives as a plain string on most endpoints and as
/// an array of typed parts on some. Accept both.
fn extract_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                if let Some(s) = part["text"].as_str() {
                    out.push_str(s);
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn usage_u64(u: &serde_json::Value, paths: &[&[&str]]) -> u64 {
    // First non-zero spelling wins: some endpoints send both
    // spellings with one zeroed (`prompt_tokens: 0` alongside a
    // real `input_tokens`), and the zero must not shadow the
    // real count. All-zero/absent still yields 0.
    for path in paths {
        let mut cur = u;
        for key in *path {
            cur = &cur[*key];
        }
        if let Some(n) = cur.as_u64() {
            if n > 0 {
                return n;
            }
        }
    }
    0
}

fn parse_usage(u: &serde_json::Value) -> Usage {
    let input_tokens = usage_u64(u, &[&["prompt_tokens"], &["input_tokens"]]);
    let output_tokens = usage_u64(u, &[&["completion_tokens"], &["output_tokens"]]);
    let cached_tokens = usage_u64(
        u,
        &[
            &["prompt_tokens_details", "cached_tokens"],
            &["input_tokens_details", "cached_tokens"],
            &["prompt_cache_hit_tokens"],
            &["cache_read_input_tokens"],
        ],
    );
    let reasoning_tokens = usage_u64(
        u,
        &[
            &["completion_tokens_details", "reasoning_tokens"],
            &["output_tokens_details", "reasoning_tokens"],
            &["reasoning_tokens"],
        ],
    );
    let reported_total = usage_u64(u, &[&["total_tokens"]]);
    Usage {
        input_tokens,
        output_tokens,
        cached_tokens,
        reasoning_tokens,
        total_tokens: if reported_total > 0 {
            reported_total
        } else {
            input_tokens + output_tokens
        },
    }
}
