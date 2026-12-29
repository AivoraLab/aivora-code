//! Versioned event model shared by every surface (CLI, print mode,
//! future TUI). Surfaces render events; they never invent their own
//! shapes. Additive changes keep PROTOCOL_VERSION; breaking ones bump it.
//!
//! Wire shape: one JSON object per event, wrapped in an envelope.
//! In stream-json print mode each line is one envelope:
//!
//! ```json
//! {"v":1,"session":"s123","seq":7,"turn":2,"origin":"live",
//!  "event":{"type":"message_chunk","message_id":"m1","role":"assistant","text":"hi"}}
//! ```
//!
//! - `v` is the protocol version (currently 1).
//! - `session` identifies the session, `seq` is a per-session
//!   monotonically increasing sequence number.
//! - `turn` is optional; omitted when the event is not tied to a turn.
//! - `origin` is `live` for events as they happen and `replay` for
//!   events re-emitted from a stored log. Old logs without `origin`
//!   or `turn` still parse (origin defaults to `live`).
//! - `event` is the payload, internally tagged by its `type` field.
//!
//! Forward compatibility: unknown event types deserialize into
//! [`Event::Unknown`] with the raw JSON preserved verbatim, and
//! unknown fields on known events (and on the envelope) are ignored.
//! A newer producer therefore never breaks an older consumer; it just
//! yields events the consumer can skip or pass through.
//!
//! Print mode ends with a single result object (see [`PrintResult`]):
//!
//! ```json
//! {"type":"result","session":"s123","stop":"end_turn","text":"done",
//!  "usage":{"input_tokens":120,"output_tokens":40,"total_tokens":160},
//!  "error":null,"exit_code":0}
//! ```

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum length, in chars, of the `output_preview` field emitted on
/// `tool_result` events. Longer output is truncated and an ellipsis
/// is appended so consumers can tell it was cut.
pub const OUTPUT_PREVIEW_MAX_CHARS: usize = 512;

/// Process exit code: the turn completed normally.
pub const EXIT_COMPLETED: i32 = 0;
/// Process exit code: the turn failed or ended incomplete
/// (error, refusal, token/turn caps, unknown stop).
pub const EXIT_FAILED: i32 = 1;
/// Process exit code: the invocation itself was wrong (bad flags,
/// missing config, unusable arguments). No turn ran.
pub const EXIT_USAGE: i32 = 2;
/// Process exit code: the user cancelled (128 + SIGINT).
pub const EXIT_CANCELLED: i32 = 130;

/// Where an envelope came from: emitted as it happened, or re-emitted
/// while replaying a stored session log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    #[default]
    Live,
    Replay,
    /// A value this build does not know yet. Kept so a newer
    /// producer's envelopes still parse; treat like `Live` unless
    /// the distinction matters.
    #[serde(other)]
    Other,
}

impl Origin {
    pub fn as_str(&self) -> &'static str {
        match self {
            Origin::Live => "live",
            Origin::Replay => "replay",
            Origin::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "live" => Origin::Live,
            "replay" => Origin::Replay,
            _ => Origin::Other,
        }
    }
}

/// Who a message belongs to, for `message_started` / `message_chunk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    System,
    Tool,
    #[default]
    #[serde(other)]
    Other,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::System => "system",
            Role::Tool => "tool",
            Role::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "user" => Role::User,
            "assistant" => Role::Assistant,
            "system" => Role::System,
            "tool" => Role::Tool,
            _ => Role::Other,
        }
    }
}

/// Why a turn stopped. Serialized snake_case: `end_turn`,
/// `max_tokens`, `max_turn_requests`, `refusal`, `cancelled`,
/// `error`, `repeat_loop`, `other`. Unknown values parse into
/// `Other` instead of failing, so newer stop reasons degrade
/// gracefully.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The model finished its reply normally.
    EndTurn,
    /// The reply hit the output-token cap and is incomplete.
    MaxTokens,
    /// The per-turn request/tool-round cap was hit.
    #[serde(alias = "max_rounds")]
    MaxTurnRequests,
    /// The model refused to continue.
    Refusal,
    /// The user interrupted the turn.
    #[serde(alias = "canceled")]
    Cancelled,
    /// The turn was ended because the model kept making one identical tool call:
    /// the same call, the same arguments, the same answer, past the point where
    /// another attempt could tell it anything new.
    RepeatLoop,
    /// The turn failed (provider, tool, or internal error).
    Error,
    #[default]
    #[serde(other)]
    Other,
}

impl StopReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            StopReason::EndTurn => "end_turn",
            StopReason::MaxTokens => "max_tokens",
            StopReason::MaxTurnRequests => "max_turn_requests",
            StopReason::Refusal => "refusal",
            StopReason::Cancelled => "cancelled",
            StopReason::RepeatLoop => "repeat_loop",
            StopReason::Error => "error",
            StopReason::Other => "other",
        }
    }

    /// Parse a wire stop string. Also accepts this codebase's older
    /// `max_rounds` spelling and the `canceled` variant.
    pub fn parse(s: &str) -> Self {
        match s {
            "end_turn" => StopReason::EndTurn,
            "max_tokens" => StopReason::MaxTokens,
            "max_turn_requests" | "max_rounds" => StopReason::MaxTurnRequests,
            "refusal" => StopReason::Refusal,
            "cancelled" | "canceled" => StopReason::Cancelled,
            "repeat_loop" => StopReason::RepeatLoop,
            "error" => StopReason::Error,
            _ => StopReason::Other,
        }
    }

    /// True only for a normal, complete finish.
    pub fn is_completed(&self) -> bool {
        matches!(self, StopReason::EndTurn)
    }

    /// Process exit code for a print-mode run ending with this stop:
    /// completed 0, cancelled 130, everything else (failed or
    /// incomplete) 1. A usage error (exit 2) is not a stop reason;
    /// see [`PrintResult::usage_error`].
    pub fn exit_code(&self) -> i32 {
        match self {
            StopReason::EndTurn => EXIT_COMPLETED,
            StopReason::Cancelled => EXIT_CANCELLED,
            _ => EXIT_FAILED,
        }
    }
}

impl std::str::FromStr for StopReason {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(StopReason::parse(s))
    }
}

/// Coarse category of a tool call, for grouping/iconography in
/// surfaces: `read`, `edit`, `delete`, `move`, `search`, `execute`,
/// `fetch`, `think`, `other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Fetch,
    Think,
    #[default]
    #[serde(other)]
    Other,
}

impl ToolKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ToolKind::Read => "read",
            ToolKind::Edit => "edit",
            ToolKind::Delete => "delete",
            ToolKind::Move => "move",
            ToolKind::Search => "search",
            ToolKind::Execute => "execute",
            ToolKind::Fetch => "fetch",
            ToolKind::Think => "think",
            ToolKind::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "read" => ToolKind::Read,
            "edit" => ToolKind::Edit,
            "delete" => ToolKind::Delete,
            "move" => ToolKind::Move,
            "search" => ToolKind::Search,
            "execute" => ToolKind::Execute,
            "fetch" => ToolKind::Fetch,
            "think" => ToolKind::Think,
            _ => ToolKind::Other,
        }
    }

    /// Best-effort kind from a tool name (`read_file` -> `Read`,
    /// `run_bash` -> `Execute`). Used when a legacy `tool_call` event
    /// carries no explicit kind; producers that know better should
    /// emit [`Event::ToolCallState`] with the real kind. Matching is
    /// per name token (split on non-alphanumerics), first recognized
    /// token wins, so `thread` does not read as `read`.
    pub fn from_tool_name(name: &str) -> Self {
        let name = name.to_ascii_lowercase();
        // The read-only readers aivora-tools ships are reads on the wire too,
        // not `other`: this crate cannot call the gate (the dependency points
        // the other way), so the names live here as well as in
        // `classify_tool`. They are matched as a WHOLE name, before the token
        // loop, because that loop returns on the first recognised token, which
        // would file a name like `read_lines_write` as a read. The names this
        // build renamed keep their token mapping (`read`, `write`, `bash`,
        // `grep`, `glob`, `ls`), because stored sessions still carry them.
        if matches!(
            name.as_str(),
            "read_lines"
                | "read_start"
                | "read_end"
                | "read_numbered"
                | "count_file"
                | "list_symbols"
                | "file_info"
                | "compare_files"
                | "sort_lines"
                | "unique_lines"
                | "select_columns"
                | "translate_chars"
                | "query_json"
                | "process_fields"
                | "convert_encoding"
                | "path_file_name"
                | "path_dir_name"
                | "resolve_path"
                | "dir_size"
                | "find_program"
                | "hash_file"
        ) {
            return ToolKind::Read;
        }
        // The tools that change the file system are matched the same way: a
        // whole name, before the token loop, to the kind the stream already has
        // for it.
        match name.as_str() {
            "make_dir" | "copy_path" | "stamp_path" | "write_many_files" => return ToolKind::Edit,
            "delete_path" => return ToolKind::Delete,
            "move_path" => return ToolKind::Move,
            // Job control runs no command but acts on one that is running, so it
            // is an execute on the wire. Whole names, because `job_list` would
            // otherwise land in `Read` on its `list` token.
            "job_output" | "job_list" | "job_stop" => return ToolKind::Execute,
            _ => {}
        }
        for token in name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| !t.is_empty())
        {
            let kind = match token {
                "read" | "view" | "cat" | "open" | "list" | "ls" => ToolKind::Read,
                "edit" | "write" | "patch" | "create" | "insert" | "replace" | "apply" => {
                    ToolKind::Edit
                }
                "delete" | "remove" | "rm" | "unlink" => ToolKind::Delete,
                "move" | "rename" | "mv" => ToolKind::Move,
                "search" | "grep" | "find" | "glob" | "lookup" => ToolKind::Search,
                "execute" | "exec" | "bash" | "shell" | "run" | "command" | "terminal"
                | "spawn" => ToolKind::Execute,
                "fetch" | "http" | "https" | "url" | "download" | "curl" | "web" => ToolKind::Fetch,
                "think" | "thought" | "reasoning" => ToolKind::Think,
                _ => continue,
            };
            return kind;
        }
        ToolKind::Other
    }
}

/// Lifecycle state of a tool call: `pending`, `in_progress`,
/// `completed`, `failed` (plus an `other` bucket for values this
/// build does not know yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    Failed,
    #[serde(other)]
    Other,
}

impl ToolStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ToolStatus::Pending => "pending",
            ToolStatus::InProgress => "in_progress",
            ToolStatus::Completed => "completed",
            ToolStatus::Failed => "failed",
            ToolStatus::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "pending" => ToolStatus::Pending,
            "in_progress" => ToolStatus::InProgress,
            "completed" => ToolStatus::Completed,
            "failed" => ToolStatus::Failed,
            _ => ToolStatus::Other,
        }
    }
}

/// Severity of a `notice` event: `debug`, `info`, `warning`, `error`
/// (plus an `other` bucket for unknown values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Debug,
    #[default]
    Info,
    Warning,
    Error,
    #[serde(other)]
    Other,
}

impl NoticeLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            NoticeLevel::Debug => "debug",
            NoticeLevel::Info => "info",
            NoticeLevel::Warning => "warning",
            NoticeLevel::Error => "error",
            NoticeLevel::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "debug" => NoticeLevel::Debug,
            "info" => NoticeLevel::Info,
            "warning" | "warn" => NoticeLevel::Warning,
            "error" => NoticeLevel::Error,
            _ => NoticeLevel::Other,
        }
    }
}

/// State of one plan entry: `pending`, `in_progress`, `completed`
/// (plus an `other` bucket for unknown values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    #[serde(other)]
    Other,
}

impl PlanStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlanStatus::Pending => "pending",
            PlanStatus::InProgress => "in_progress",
            PlanStatus::Completed => "completed",
            PlanStatus::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "pending" => PlanStatus::Pending,
            "in_progress" => PlanStatus::InProgress,
            "completed" => PlanStatus::Completed,
            _ => PlanStatus::Other,
        }
    }
}

/// Token counts for one provider response (or an accumulated total).
///
/// On the wire inside a `usage` event this is flattened:
/// `{"type":"usage","input_tokens":N,"output_tokens":N,
/// "cached_input_tokens":N,"total_tokens":N}`. Serialized on its own
/// it is `{"input_tokens":N,"output_tokens":N,"cached_input_tokens":N}`;
/// the older `cached_tokens` spelling is still accepted on read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    /// Input tokens served from the provider's prompt cache. The
    /// Rust field keeps its original name; the wire name is
    /// `cached_input_tokens` (old logs' `cached_tokens` still parse).
    #[serde(default, rename = "cached_input_tokens", alias = "cached_tokens")]
    pub cached_tokens: u64,
}

impl Usage {
    pub fn new(input_tokens: u64, output_tokens: u64, cached_tokens: u64) -> Self {
        Self {
            input_tokens,
            output_tokens,
            cached_tokens,
        }
    }

    /// Input + output tokens. Cached tokens are a subset of input
    /// tokens, so they are not added again.
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    pub fn is_zero(&self) -> bool {
        self.input_tokens == 0 && self.output_tokens == 0 && self.cached_tokens == 0
    }

    /// Add another response's counts into this running total.
    pub fn accumulate(&mut self, other: &Usage) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(other.cached_tokens);
    }
}

/// The `usage` object of a print-mode [`PrintResult`]:
/// `{"input_tokens":N,"output_tokens":N,"total_tokens":N}`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ResultUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
}

impl ResultUsage {
    /// Total is input + output.
    pub fn new(input_tokens: u64, output_tokens: u64) -> Self {
        Self {
            input_tokens,
            output_tokens,
            total_tokens: input_tokens.saturating_add(output_tokens),
        }
    }
}

impl From<Usage> for ResultUsage {
    fn from(u: Usage) -> Self {
        ResultUsage::new(u.input_tokens, u.output_tokens)
    }
}

impl From<&Usage> for ResultUsage {
    fn from(u: &Usage) -> Self {
        ResultUsage::new(u.input_tokens, u.output_tokens)
    }
}

/// One entry of a `plan` event: `{"content":"...","status":"pending"}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PlanEntry {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub status: PlanStatus,
}

impl PlanEntry {
    pub fn new(content: impl Into<String>, status: PlanStatus) -> Self {
        Self {
            content: content.into(),
            status,
        }
    }
}

/// One protocol event. Serialized as a JSON object tagged by `type`
/// (snake_case). The vocabulary:
///
/// | type | fields |
/// |---|---|
/// | `turn_started` | `turn` |
/// | `user_message` | `text` |
/// | `assistant_message` | `text` |
/// | `message_started` | `message_id`, `role` |
/// | `message_chunk` | `message_id`, `role`, `text` |
/// | `message_ended` | `message_id` |
/// | `thought_chunk` | `message_id`, `text` |
/// | `tool_call` | `id`, `name`, `kind`, `status`, plus `arguments` when announced by the agent crate |
/// | `tool_gate` | `id`, `name`, `decision` |
/// | `tool_result` | `id`, `name`, `is_error`, `ok`, `output`, `output_preview` |
/// | `usage` | `input_tokens`, `output_tokens`, `cached_input_tokens`, `total_tokens` |
/// | `notice` | `level`, `text` |
/// | `plan` | `entries`: [{`content`, `status`}] |
/// | `turn_ended` | `stop`, optional `error`, plus `turn` from the agent crate |
///
/// Two wire tags have two Rust variants each, because the agent crate
/// already emits the older shape and its call sites are kept
/// source-compatible:
///
/// - `tool_call`: [`Event::ToolCall`] is the agent crate's
///   announcement (carries `arguments`; `kind` is inferred from the
///   tool name and `status` is `pending` on the wire).
///   [`Event::ToolCallState`] is the explicit form for status
///   transitions (`pending` -> `in_progress` -> `completed`/`failed`)
///   with a producer-chosen `kind`. On read, a `tool_call` object
///   with an `arguments` field parses as `ToolCall`, otherwise as
///   `ToolCallState`.
/// - `turn_ended`: [`Event::TurnEnded`] is the agent crate's form
///   (`turn` + raw stop string, preserved verbatim, e.g. the older
///   `max_rounds`). [`Event::TurnFinished`] is the explicit form
///   (typed [`StopReason`] + optional `error`). On read, a
///   `turn_ended` object with a non-null `error`, or without a
///   `turn` field, parses as `TurnFinished`; otherwise `TurnEnded`.
///
/// Reading is lenient: missing fields default, unknown fields are
/// ignored, and an unrecognized `type` becomes [`Event::Unknown`]
/// with the raw object preserved. The one lossy corner: a foreign
/// `usage` event's `reasoning_tokens` (and a `total_tokens` that is
/// not input+output) are not stored, since [`Usage`] has no field
/// for them yet; re-serializing recomputes the total.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    TurnStarted {
        turn: u64,
    },
    UserMessage {
        text: String,
    },
    AssistantMessage {
        text: String,
    },
    /// A streamed message begins. `message_id` ties the following
    /// chunks and the matching `message_ended` together.
    MessageStarted {
        message_id: String,
        role: Role,
    },
    /// One streamed piece of a message's visible text.
    MessageChunk {
        message_id: String,
        role: Role,
        text: String,
    },
    MessageEnded {
        message_id: String,
    },
    /// One streamed piece of a message's reasoning/thought text,
    /// kept apart from the visible reply.
    ThoughtChunk {
        message_id: String,
        text: String,
    },
    /// Agent-crate tool announcement, before the gate runs. Wire
    /// form adds inferred `kind` and `status: "pending"`.
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
    },
    /// Explicit tool-call state, for status transitions and
    /// producer-chosen kinds. Same `tool_call` wire tag, no
    /// `arguments` field.
    ToolCallState {
        id: String,
        name: String,
        kind: ToolKind,
        status: ToolStatus,
    },
    /// The permission gate's decision for a tool call
    /// (`decision` is the gate's own vocabulary, passed through).
    ToolGate {
        id: String,
        name: String,
        decision: String,
    },
    /// The gate needs a human answer before this tool call may run.
    /// Surfaces render it; the answer returns as
    /// [`ClientCommand::ApprovalResponse`].
    InteractionRequested {
        id: String,
        tool: String,
        arguments: Value,
        options: Vec<String>,
    },
    InteractionResolved {
        id: String,
        outcome: String,
    },
    /// A finished tool call. Wire form carries both the original
    /// `ok`/`output` and the consumer-facing `is_error` (negated
    /// `ok`) and `output_preview` (truncated `output`).
    ToolResult {
        id: String,
        name: String,
        ok: bool,
        output: String,
    },
    /// Token counts for one provider response, flattened on the
    /// wire. The older nested form
    /// `{"type":"usage","usage":{...}}` is still accepted on read.
    Usage {
        usage: Usage,
    },
    Notice {
        level: NoticeLevel,
        text: String,
    },
    /// The agent's current plan, replacing any previous one.
    Plan {
        entries: Vec<PlanEntry>,
    },
    /// A plan the reader may approve, revise or cancel.
    ///
    /// Sent when a planning turn ends with a plan the agent wrote down, so the
    /// surface has both the words the model used and the steps it recorded. It is
    /// its own event rather than an approval interaction because the answer is
    /// three-valued: run it, revise it, or drop it — and an approval can only say
    /// yes, yes-always or no.
    PlanReady {
        /// The plan as the model stated it, in its own words.
        plan: String,
        todos: Vec<PlanEntry>,
    },
    /// The posture the agent is now running under, so the agent stays the one
    /// source of truth about it and a surface only draws the label.
    ///
    /// `mode` is one of the words the surfaces already name the five postures by:
    /// `ask`, `plan`, `accept-edits`, `full-access`, `read-only`.
    ModeChanged {
        mode: String,
    },
    /// Agent-crate turn end: turn number + raw stop string.
    TurnEnded {
        turn: u64,
        stop: String,
    },
    /// Explicit turn end: typed stop reason + optional error text.
    /// Same `turn_ended` wire tag; the turn number, when needed,
    /// rides on the envelope.
    TurnFinished {
        stop: StopReason,
        error: Option<String>,
    },
    /// An event type this build does not know. `raw` is the whole
    /// event object, preserved verbatim so it can be logged,
    /// forwarded, or re-serialized without loss.
    Unknown {
        raw: Value,
    },
}

impl Event {
    /// The wire `type` tag of this event. For [`Event::Unknown`]
    /// this is the raw object's own `type`, or `"unknown"` if it
    /// somehow has none.
    pub fn type_tag(&self) -> &str {
        match self {
            Event::TurnStarted { .. } => "turn_started",
            Event::UserMessage { .. } => "user_message",
            Event::AssistantMessage { .. } => "assistant_message",
            Event::MessageStarted { .. } => "message_started",
            Event::MessageChunk { .. } => "message_chunk",
            Event::MessageEnded { .. } => "message_ended",
            Event::ThoughtChunk { .. } => "thought_chunk",
            Event::ToolCall { .. } | Event::ToolCallState { .. } => "tool_call",
            Event::ToolGate { .. } => "tool_gate",
            Event::InteractionRequested { .. } => "interaction_requested",
            Event::InteractionResolved { .. } => "interaction_resolved",
            Event::ToolResult { .. } => "tool_result",
            Event::Usage { .. } => "usage",
            Event::Notice { .. } => "notice",
            Event::Plan { .. } => "plan",
            Event::PlanReady { .. } => "plan_ready",
            Event::ModeChanged { .. } => "mode_changed",
            Event::TurnEnded { .. } | Event::TurnFinished { .. } => "turn_ended",
            Event::Unknown { raw } => raw.get("type").and_then(Value::as_str).unwrap_or("unknown"),
        }
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, Event::Unknown { .. })
    }

    /// An info-level notice.
    pub fn notice(text: impl Into<String>) -> Self {
        Event::Notice {
            level: NoticeLevel::Info,
            text: text.into(),
        }
    }

    pub fn notice_with_level(level: NoticeLevel, text: impl Into<String>) -> Self {
        Event::Notice {
            level,
            text: text.into(),
        }
    }

    /// Wrap a raw event object this build does not model. `raw`
    /// should be a JSON object with a string `type` field; it is
    /// serialized back verbatim.
    pub fn unknown(raw: Value) -> Self {
        Event::Unknown { raw }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

/// Truncate tool output for the `output_preview` wire field.
fn output_preview(output: &str) -> String {
    if output.chars().count() <= OUTPUT_PREVIEW_MAX_CHARS {
        return output.to_string();
    }
    let mut preview: String = output.chars().take(OUTPUT_PREVIEW_MAX_CHARS).collect();
    preview.push('…');
    preview
}

impl Serialize for Event {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Event::Unknown { raw } = self {
            return raw.serialize(serializer);
        }
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", self.type_tag())?;
        match self {
            Event::TurnStarted { turn } => {
                map.serialize_entry("turn", turn)?;
            }
            Event::UserMessage { text } | Event::AssistantMessage { text } => {
                map.serialize_entry("text", text)?;
            }
            Event::MessageStarted { message_id, role } => {
                map.serialize_entry("message_id", message_id)?;
                map.serialize_entry("role", role)?;
            }
            Event::MessageChunk {
                message_id,
                role,
                text,
            } => {
                map.serialize_entry("message_id", message_id)?;
                map.serialize_entry("role", role)?;
                map.serialize_entry("text", text)?;
            }
            Event::MessageEnded { message_id } => {
                map.serialize_entry("message_id", message_id)?;
            }
            Event::ThoughtChunk { message_id, text } => {
                map.serialize_entry("message_id", message_id)?;
                map.serialize_entry("text", text)?;
            }
            Event::ToolCall {
                id,
                name,
                arguments,
            } => {
                map.serialize_entry("id", id)?;
                map.serialize_entry("name", name)?;
                map.serialize_entry("kind", &ToolKind::from_tool_name(name))?;
                map.serialize_entry("status", &ToolStatus::Pending)?;
                map.serialize_entry("arguments", arguments)?;
            }
            Event::ToolCallState {
                id,
                name,
                kind,
                status,
            } => {
                map.serialize_entry("id", id)?;
                map.serialize_entry("name", name)?;
                map.serialize_entry("kind", kind)?;
                map.serialize_entry("status", status)?;
            }
            Event::ToolGate { id, name, decision } => {
                map.serialize_entry("id", id)?;
                map.serialize_entry("name", name)?;
                map.serialize_entry("decision", decision)?;
            }
            Event::InteractionRequested {
                id,
                tool,
                arguments,
                options,
            } => {
                map.serialize_entry("id", id)?;
                map.serialize_entry("tool", tool)?;
                map.serialize_entry("arguments", arguments)?;
                map.serialize_entry("options", options)?;
            }
            Event::InteractionResolved { id, outcome } => {
                map.serialize_entry("id", id)?;
                map.serialize_entry("outcome", outcome)?;
            }
            Event::ToolResult {
                id,
                name,
                ok,
                output,
            } => {
                map.serialize_entry("id", id)?;
                map.serialize_entry("name", name)?;
                map.serialize_entry("is_error", &!ok)?;
                map.serialize_entry("ok", ok)?;
                map.serialize_entry("output", output)?;
                map.serialize_entry("output_preview", &output_preview(output))?;
            }
            Event::Usage { usage } => {
                map.serialize_entry("input_tokens", &usage.input_tokens)?;
                map.serialize_entry("output_tokens", &usage.output_tokens)?;
                map.serialize_entry("cached_input_tokens", &usage.cached_tokens)?;
                map.serialize_entry("total_tokens", &usage.total_tokens())?;
            }
            Event::Notice { level, text } => {
                map.serialize_entry("level", level)?;
                map.serialize_entry("text", text)?;
            }
            Event::Plan { entries } => {
                map.serialize_entry("entries", entries)?;
            }
            Event::PlanReady { plan, todos } => {
                map.serialize_entry("plan", plan)?;
                map.serialize_entry("todos", todos)?;
            }
            Event::ModeChanged { mode } => {
                map.serialize_entry("mode", mode)?;
            }
            Event::TurnEnded { turn, stop } => {
                map.serialize_entry("turn", turn)?;
                map.serialize_entry("stop", stop)?;
            }
            Event::TurnFinished { stop, error } => {
                map.serialize_entry("stop", stop)?;
                if let Some(error) = error {
                    map.serialize_entry("error", error)?;
                }
            }
            Event::Unknown { .. } => unreachable!("handled above"),
        }
        map.end()
    }
}

fn str_field(map: &Map<String, Value>, key: &str) -> String {
    map.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn opt_str_field(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key).and_then(Value::as_str).map(str::to_string)
}

fn u64_field(map: &Map<String, Value>, key: &str) -> u64 {
    match map.get(key) {
        Some(Value::Number(n)) => n
            .as_u64()
            .unwrap_or_else(|| n.as_i64().map(|i| i.max(0) as u64).unwrap_or(0)),
        _ => 0,
    }
}

fn bool_field(map: &Map<String, Value>, key: &str) -> Option<bool> {
    map.get(key).and_then(Value::as_bool)
}

fn usage_from_map(map: &Map<String, Value>) -> Usage {
    // Accept both cached spellings; reasoning/total are not stored
    // (see the lossy-corner note on Event).
    let cached = if map.contains_key("cached_input_tokens") {
        u64_field(map, "cached_input_tokens")
    } else {
        u64_field(map, "cached_tokens")
    };
    Usage {
        input_tokens: u64_field(map, "input_tokens"),
        output_tokens: u64_field(map, "output_tokens"),
        cached_tokens: cached,
    }
}

impl<'de> Deserialize<'de> for Event {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;

        let value = Value::deserialize(deserializer)?;
        let map = match value {
            Value::Object(map) => map,
            _ => return Err(D::Error::custom("event must be a JSON object")),
        };
        let tag = match map.get("type").and_then(Value::as_str) {
            Some(tag) => tag.to_string(),
            None => return Err(D::Error::custom("event missing string \"type\" field")),
        };

        let event = match tag.as_str() {
            "turn_started" => Event::TurnStarted {
                turn: u64_field(&map, "turn"),
            },
            "user_message" => Event::UserMessage {
                text: str_field(&map, "text"),
            },
            "assistant_message" => Event::AssistantMessage {
                text: str_field(&map, "text"),
            },
            "message_started" => Event::MessageStarted {
                message_id: str_field(&map, "message_id"),
                role: Role::parse(&str_field(&map, "role")),
            },
            "message_chunk" => Event::MessageChunk {
                message_id: str_field(&map, "message_id"),
                role: Role::parse(&str_field(&map, "role")),
                text: str_field(&map, "text"),
            },
            "message_ended" => Event::MessageEnded {
                message_id: str_field(&map, "message_id"),
            },
            "thought_chunk" => Event::ThoughtChunk {
                message_id: str_field(&map, "message_id"),
                text: str_field(&map, "text"),
            },
            "tool_call" => {
                let id = str_field(&map, "id");
                let name = str_field(&map, "name");
                if map.contains_key("arguments") {
                    Event::ToolCall {
                        id,
                        name,
                        arguments: map.get("arguments").cloned().unwrap_or(Value::Null),
                    }
                } else {
                    let kind = match opt_str_field(&map, "kind") {
                        Some(k) => ToolKind::parse(&k),
                        None => ToolKind::from_tool_name(&name),
                    };
                    let status = match opt_str_field(&map, "status") {
                        Some(s) => ToolStatus::parse(&s),
                        None => ToolStatus::Pending,
                    };
                    Event::ToolCallState {
                        id,
                        name,
                        kind,
                        status,
                    }
                }
            }
            "tool_gate" => Event::ToolGate {
                id: str_field(&map, "id"),
                name: str_field(&map, "name"),
                decision: str_field(&map, "decision"),
            },
            "interaction_requested" => Event::InteractionRequested {
                id: str_field(&map, "id"),
                tool: str_field(&map, "tool"),
                arguments: map.get("arguments").cloned().unwrap_or(Value::Null),
                options: map
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            "interaction_resolved" => Event::InteractionResolved {
                id: str_field(&map, "id"),
                outcome: str_field(&map, "outcome"),
            },
            "tool_result" => {
                let ok = match bool_field(&map, "ok") {
                    Some(ok) => ok,
                    None => !bool_field(&map, "is_error").unwrap_or(false),
                };
                let output = opt_str_field(&map, "output")
                    .or_else(|| opt_str_field(&map, "output_preview"))
                    .unwrap_or_default();
                Event::ToolResult {
                    id: str_field(&map, "id"),
                    name: str_field(&map, "name"),
                    ok,
                    output,
                }
            }
            "usage" => {
                let usage = match map.get("usage") {
                    Some(Value::Object(nested)) => usage_from_map(nested),
                    _ => usage_from_map(&map),
                };
                Event::Usage { usage }
            }
            "notice" => Event::Notice {
                level: match opt_str_field(&map, "level") {
                    Some(level) => NoticeLevel::parse(&level),
                    None => NoticeLevel::Info,
                },
                text: str_field(&map, "text"),
            },
            "plan" => {
                let entries = map
                    .get("entries")
                    .and_then(|v| serde_json::from_value::<Vec<PlanEntry>>(v.clone()).ok())
                    .unwrap_or_default();
                Event::Plan { entries }
            }
            "plan_ready" => {
                let todos = map
                    .get("todos")
                    .and_then(|v| serde_json::from_value::<Vec<PlanEntry>>(v.clone()).ok())
                    .unwrap_or_default();
                Event::PlanReady {
                    plan: str_field(&map, "plan"),
                    todos,
                }
            }
            "mode_changed" => Event::ModeChanged {
                mode: str_field(&map, "mode"),
            },
            "turn_ended" => {
                let error = opt_str_field(&map, "error");
                if error.is_some() || !map.contains_key("turn") {
                    Event::TurnFinished {
                        stop: StopReason::parse(&str_field(&map, "stop")),
                        error,
                    }
                } else {
                    Event::TurnEnded {
                        turn: u64_field(&map, "turn"),
                        stop: str_field(&map, "stop"),
                    }
                }
            }
            _ => Event::Unknown {
                raw: Value::Object(map),
            },
        };
        Ok(event)
    }
}

fn default_protocol_version() -> u32 {
    PROTOCOL_VERSION
}

/// One event on the wire / in the log, with its place in the session.
/// See the module docs for the wire shape. Unknown envelope fields
/// are ignored on read; `turn` is omitted from the wire when `None`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    #[serde(default = "default_protocol_version")]
    pub v: u32,
    pub session: String,
    pub seq: u64,
    /// Turn this event belongs to, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
    #[serde(default)]
    pub origin: Origin,
    pub event: Event,
}

impl Envelope {
    /// A live envelope with no turn attached. This is the original
    /// constructor; existing call sites keep working unchanged.
    pub fn new(session: &str, seq: u64, event: Event) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            session: session.to_string(),
            seq,
            turn: None,
            origin: Origin::Live,
            event,
        }
    }

    /// An envelope re-emitted from a stored log.
    pub fn replay(session: &str, seq: u64, event: Event) -> Self {
        Self {
            origin: Origin::Replay,
            ..Self::new(session, seq, event)
        }
    }

    pub fn with_turn(mut self, turn: u64) -> Self {
        self.turn = Some(turn);
        self
    }

    pub fn with_origin(mut self, origin: Origin) -> Self {
        self.origin = origin;
        self
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

fn default_result_type() -> String {
    "result".to_string()
}

/// The final object of a print-mode run, printed once after any
/// streamed envelopes:
///
/// ```json
/// {"type":"result","session":"s123","stop":"end_turn","text":"done",
///  "usage":{"input_tokens":120,"output_tokens":40,"total_tokens":160},
///  "error":null,"exit_code":0}
/// ```
///
/// `error` is `null` on success and a message string otherwise.
/// `exit_code` mirrors the process exit code the binary should use:
/// completed 0, failed/incomplete 1, usage error 2, cancelled 130.
/// Constructors compute it; [`PrintResult::new`] derives it from the
/// stop reason and error presence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrintResult {
    /// Always `"result"`; named `kind` in Rust because `type` is a
    /// keyword.
    #[serde(rename = "type", default = "default_result_type")]
    pub kind: String,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub stop: StopReason,
    /// The final assistant text (may be empty on failure).
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub usage: ResultUsage,
    #[serde(default)]
    pub error: Option<String>,
    /// Mirrors the process exit code. When a stored/legacy result
    /// omits it, deserialisation derives it from `stop`/`error`
    /// (same rule as [`PrintResult::new`]) instead of defaulting
    /// to 0 — a capped or failed run must not read as success.
    pub exit_code: i32,
}

impl<'de> Deserialize<'de> for PrintResult {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Wire {
            #[serde(rename = "type", default = "default_result_type")]
            kind: String,
            #[serde(default)]
            session: String,
            #[serde(default)]
            stop: StopReason,
            #[serde(default)]
            text: String,
            #[serde(default)]
            usage: ResultUsage,
            #[serde(default)]
            error: Option<String>,
            #[serde(default)]
            exit_code: Option<i32>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let exit_code = wire.exit_code.unwrap_or_else(|| {
            if wire.stop == StopReason::Cancelled {
                EXIT_CANCELLED
            } else if wire.error.is_some() {
                EXIT_FAILED
            } else {
                wire.stop.exit_code()
            }
        });
        Ok(Self {
            kind: wire.kind,
            session: wire.session,
            stop: wire.stop,
            text: wire.text,
            usage: wire.usage,
            error: wire.error,
            exit_code,
        })
    }
}

impl PrintResult {
    /// General constructor. Exit code: cancelled 130; any error
    /// present 1; otherwise from the stop reason (completed 0,
    /// incomplete 1).
    pub fn new(
        session: impl Into<String>,
        stop: StopReason,
        text: impl Into<String>,
        usage: ResultUsage,
        error: Option<String>,
    ) -> Self {
        let exit_code = if stop == StopReason::Cancelled {
            EXIT_CANCELLED
        } else if error.is_some() {
            EXIT_FAILED
        } else {
            stop.exit_code()
        };
        Self {
            kind: default_result_type(),
            session: session.into(),
            stop,
            text: text.into(),
            usage,
            error,
            exit_code,
        }
    }

    /// The turn finished normally. Exit 0.
    pub fn completed(
        session: impl Into<String>,
        text: impl Into<String>,
        usage: ResultUsage,
    ) -> Self {
        Self::new(session, StopReason::EndTurn, text, usage, None)
    }

    /// The turn failed with an error message. Exit 1.
    pub fn failed(
        session: impl Into<String>,
        text: impl Into<String>,
        usage: ResultUsage,
        error: impl Into<String>,
    ) -> Self {
        Self::new(session, StopReason::Error, text, usage, Some(error.into()))
    }

    /// The turn ended without completing (token/turn cap, refusal,
    /// unknown stop) but without a hard error. Exit 1, unless the
    /// stop is `Cancelled` (130) or `EndTurn` (0).
    pub fn incomplete(
        session: impl Into<String>,
        stop: StopReason,
        text: impl Into<String>,
        usage: ResultUsage,
    ) -> Self {
        Self::new(session, stop, text, usage, None)
    }

    /// The user cancelled the turn. Exit 130, `error` is null.
    pub fn cancelled(
        session: impl Into<String>,
        text: impl Into<String>,
        usage: ResultUsage,
    ) -> Self {
        Self::new(session, StopReason::Cancelled, text, usage, None)
    }

    /// The invocation itself was unusable (bad flags/config); no
    /// turn ran. Exit 2, empty text, zero usage, stop `error`.
    pub fn usage_error(session: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_USAGE,
            ..Self::failed(session, "", ResultUsage::default(), message)
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

// ---------------------------------------------------------------------
// M3.5 gate: client -> core contract. Every surface (REPL, TUI,
// print, future daemon clients) speaks these commands; the core
// answers with `Event`s. Nothing here knows about terminals.
// ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalOutcome {
    Once,
    Always,
    Deny,
}

impl ApprovalOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            ApprovalOutcome::Once => "once",
            ApprovalOutcome::Always => "always",
            ApprovalOutcome::Deny => "deny",
        }
    }
}

/// The payload of [`ClientCommand::Prompt`], kept as its own type so a
/// backend's `prompt()` takes exactly what the wire carries and an M4
/// dispatcher maps between them field for field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptRequest {
    pub session: String,
    pub content: String,
}

impl From<PromptRequest> for ClientCommand {
    fn from(request: PromptRequest) -> Self {
        ClientCommand::Prompt {
            session: request.session,
            content: request.content,
        }
    }
}

/// Commands a client sends to the core, serialized as internally
/// tagged JSON (`{"type":"prompt", …}`) so a wire client and an
/// in-process surface speak the same shapes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientCommand {
    Prompt {
        session: String,
        content: String,
    },
    Cancel {
        session: String,
    },
    ApprovalResponse {
        id: String,
        outcome: ApprovalOutcome,
    },
    /// Fold a message into the turn that is running. The core picks it up at
    /// its next tool round — a request already sent cannot be changed — and a
    /// session with no turn running refuses it with `Idle` rather than
    /// queueing it silently.
    Steer {
        session: String,
        content: String,
    },
    /// Start a new turn from `content` once the running turn has ended.
    ///
    /// The difference from [`ClientCommand::Steer`] is timing, not intent: a
    /// steered message is part of the turn in flight, a follow-up is the next
    /// one, with its own `turn_started`. A session with no turn running
    /// refuses it with `Idle`, because there is nothing to follow.
    FollowUp {
        session: String,
        content: String,
    },
    /// What the reader decided about a plan the agent offered in
    /// [`Event::PlanReady`].
    ///
    /// Its own command rather than an [`ClientCommand::ApprovalResponse`] because
    /// the three answers lead to three different turns, not to one tool call going
    /// ahead or not: running a plan changes the posture and starts executing,
    /// revising it keeps planning with the reader's words folded in, and canceling
    /// runs nothing at all.
    PlanDecision {
        session: String,
        decision: PlanDecision,
    },
}

/// The three answers to [`Event::PlanReady`].
///
/// `Revise` carries the reader's own words, because the next planning turn is
/// asked to fold them in rather than to guess what was wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanDecision {
    /// Change the posture to the one execution runs under and start doing the
    /// work, keeping the plan as the reader approved it.
    Run,
    /// Keep planning, with this feedback in front of the model.
    Revise { feedback: String },
    /// Stop here: the plan stands as a plan and nothing is executed.
    Cancel,
}
// The `AgentBackend` and `Host` traits, and the boxed future they
// return, live in `aivora-backend`: they need tokio's sync primitives,
// and this crate stays wire types only.
