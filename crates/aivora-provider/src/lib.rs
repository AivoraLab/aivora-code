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
//! returned future drops the HTTP connection with it. Waiting for
//! response headers is bounded by a configurable timeout
//! (default [`DEFAULT_HEADER_TIMEOUT`]); a stream that has
//! started is bounded only by the caller dropping the future.
//!
//! The API key and base URL come from the caller (config or
//! environment) only. They are never hardcoded and never logged;
//! `Debug` output redacts the key.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod dsml;

use dsml::DsmlFilter;
use std::fmt;
use std::time::Duration;

/// Default bound on waiting for response headers.
pub const DEFAULT_HEADER_TIMEOUT: Duration = Duration::from_secs(120);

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
}

impl ProviderConfig {
    pub fn new(base_url: &str, api_key: &str, model: &str) -> Self {
        Self {
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
            model: model.to_string(),
            header_timeout: DEFAULT_HEADER_TIMEOUT,
        }
    }

    pub fn with_header_timeout(mut self, header_timeout: Duration) -> Self {
        self.header_timeout = header_timeout;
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
    client: reqwest::Client,
}

impl fmt::Debug for OpenAiCompatibleProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleProvider")
            .field("base_url", &self.base_url)
            .field("api_key", &"***")
            .field("model", &self.model)
            .field("header_timeout", &self.header_timeout)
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
        let mut body = serde_json::json!({
            "model": self.model,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if !tools.is_empty() {
            body["tools"] = serde_json::json!(tools);
        }
        if let Some(max_tokens) = options.max_tokens {
            body["max_tokens"] = serde_json::json!(max_tokens);
        }
        if let Some(temperature) = options.temperature {
            body["temperature"] = serde_json::json!(temperature);
        }

        let mut request = self
            .client
            .post(&url)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .json(&body);
        // Local endpoints often need no key; an empty bearer token
        // makes some of them reject the request.
        if !self.api_key.is_empty() {
            request = request.bearer_auth(&self.api_key);
        }

        // Header timeout only: once headers arrive, the stream is
        // bounded by the caller dropping this future.
        let mut resp = tokio::time::timeout(self.header_timeout, request.send())
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "provider response headers timed out after {:?}",
                    self.header_timeout
                )
            })?
            .context("provider request failed")?;

        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!(
                "provider {}: {}",
                status,
                self.redact(&truncate(&text, 2000))
            );
        }

        // A few endpoints ignore `stream: true` and answer with a
        // plain JSON body. Parse that shape too instead of
        // reporting an empty stream.
        let is_json = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.contains("application/json"))
            .unwrap_or(false);
        if is_json {
            let text = resp.text().await.context("read provider body failed")?;
            let v: serde_json::Value =
                serde_json::from_str(&text).context("provider JSON parse failed")?;
            let mut acc = StreamAccumulator::default();
            acc.apply_non_streaming(&v, on_event)?;
            return Ok(acc.finish(on_event));
        }

        let mut decoder = SseDecoder::default();
        let mut acc = StreamAccumulator::default();
        while let Some(chunk) = resp.chunk().await.context("read provider stream failed")? {
            for payload in decoder.push(&chunk) {
                acc.apply_payload(&payload, on_event)?;
            }
            if acc.saw_done {
                break;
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

    /// Strip the API key out of provider-supplied text before it
    /// can reach an error message or a log.
    fn redact(&self, text: &str) -> String {
        if self.api_key.is_empty() {
            text.to_string()
        } else {
            text.replace(&self.api_key, "***")
        }
    }
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let cut: String = text.chars().take(max_chars).collect();
        format!("{cut}...")
    }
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
            raw.push(serde_json::json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": builder.name,
                    "arguments": builder.arguments,
                },
            }));
            tool_calls.push(ToolCall {
                id,
                name: builder.name.clone(),
                arguments,
                arguments_raw: builder.arguments.clone(),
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
