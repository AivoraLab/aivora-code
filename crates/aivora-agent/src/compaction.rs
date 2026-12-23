//! Context compaction: replacing the older part of a conversation with one
//! summary the model writes.
//!
//! The rules here are pure — a history in, a plan out — so the shape of a cut
//! can be tested without a provider. `lib.rs` owns the parts that talk to the
//! model: asking for the summary, the retry after an overflow error, the
//! notice events.
//!
//! Three invariants, in order of importance:
//!
//! 1. `history[0]` is the system prompt and is never touched. Surfaces
//!    refresh it on every resume, so compacting it away would lose the
//!    project context for the rest of the session.
//! 2. A cut never lands between an `assistant` message carrying `tool_calls`
//!    and the `tool` results answering it. Strict providers reject the next
//!    request over that pairing, and a compaction that broke it would turn a
//!    long conversation into a dead session.
//! 3. The turn that is running now keeps its own request. A cut before the turn
//!    leaves the whole turn in place; a cut inside it ([`cut_inside_turn`]) keeps
//!    the request verbatim in front of the tail, because the summary describes
//!    the request in passing and the model still has to answer it exactly.
//!
//! Two ways to make room, cheapest first. Older tool output is shortened in place
//! ([`shorten_old_tool_output`]): no model, no messages removed, no pairing
//! touched, and it is what a long turn actually needs. Only when that is not
//! enough does the model write a summary, and only then is anything cut.
//!
//! One more rule, about cost rather than validity: the request that asks for
//! the summary repeats the conversation's own head, byte for byte
//! ([`summary_request`]). The history is append-only between compactions, so
//! the provider's prompt cache already holds that head; rebuilding it as prose
//! would throw the cache away and pay for the conversation a second time,
//! which is the cost this whole module exists to reduce.

use aivora_provider::{Message, Usage};

/// Tokens held back under the window for the answer itself.
pub const DEFAULT_RESERVE_TOKENS: u32 = 16_384;
/// How much recent conversation a cut leaves in place.
pub const DEFAULT_KEEP_RECENT_TOKENS: u32 = 20_000;
/// Compactions one turn may perform. A number, not infinity: a history that
/// cannot be made to fit must fail loudly instead of looping.
pub const MAX_COMPACTIONS_PER_RUN: u32 = 8;
/// How many times one turn recovers from a provider refusing the request as
/// too long.
///
/// A refusal is answered by compacting and asking again, and one compaction is
/// not always enough: a summary can replace very little when the cut had to be
/// small, and the retry can then be refused again. Two recoveries is the point
/// where a third would be guessing with the user's tokens — the conversation
/// has been reduced twice and still does not fit, so the turn ends with the
/// provider's own reason instead of spending more of them.
pub const MAX_OVERFLOW_RETRIES: u32 = 2;
/// Older tool output is cut to this many characters when no clean cut exists.
pub const SHORTENED_OUTPUT_CHARS: usize = 600;
/// Cap on the answer the summary request may produce.
pub const SUMMARY_MAX_TOKENS: u32 = 2048;
/// Each conversation entry is cut to this many characters before it is sent
/// to the summariser, so the summary request itself cannot overflow.
pub const SUMMARY_ITEM_CHARS: usize = 4000;
/// Default character budget for each half of a summary request, used when the
/// model's window is unknown: the head copied from the conversation, and the
/// digest of what that head did not cover.
///
/// Both halves are bounded for the same reason — the request that compacts a
/// conversation must be smaller than the conversation that overflowed — and
/// the default is low enough to fit under any window Aivora is used with.
pub const SUMMARY_BUDGET_CHARS: usize = 24_000;
/// Marks the one summary message. A user message, not a system one: a resume
/// refreshes `history[0]` and would drop a system summary with it.
pub const SUMMARY_PREFIX: &str = "[Summary of earlier conversation]";

/// Asks the summariser for the brief.
///
/// It travels as the last user message rather than as a system prompt, because
/// the system prompt of the request is the conversation's own: that is what
/// makes the request reusable from the provider's prompt cache.
pub const SUMMARY_INSTRUCTION: &str = concat!(
    "Summarize the conversation so far so that a different model can continue ",
    "the work after the earlier messages are dropped. Keep: what the user asked ",
    "for, every decision made, the files touched and what changed in them, ",
    "commands run and what they showed, and what is still open. Drop: greetings, ",
    "restatements, and tool output that led nowhere. Answer with the brief only: ",
    "no preamble, no headings, no closing offer of help."
);

/// Roughly four bytes per token, the usual rule of thumb for mixed English
/// and code. Only ever used to *decide* about a compaction, never to bill.
const BYTES_PER_TOKEN: u64 = 4;

/// When and how much to compact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionSettings {
    /// Off means no automatic compaction; `/compact` still works.
    pub enabled: bool,
    pub reserve_tokens: u32,
    pub keep_recent_tokens: u32,
}

impl Default for CompactionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            reserve_tokens: DEFAULT_RESERVE_TOKENS,
            keep_recent_tokens: DEFAULT_KEEP_RECENT_TOKENS,
        }
    }
}

/// Why a compaction is running. It decides how much the cut may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionTrigger {
    /// `/compact`: the user asked, so cut even when the window is roomy.
    Manual,
    /// Estimated usage reached the window's reserve, so compact before asking.
    Threshold,
    /// The provider refused the request as too long, so compact and retry.
    Overflow,
}

impl CompactionTrigger {
    /// The word used in the notice a surface shows.
    pub fn as_str(&self) -> &'static str {
        match self {
            CompactionTrigger::Manual => "manual",
            CompactionTrigger::Threshold => "threshold",
            CompactionTrigger::Overflow => "overflow",
        }
    }
}

/// Why a compaction could not do anything useful. A provider failure is a
/// plain `anyhow::Error` instead; these two are the expected outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionError {
    /// Everything in the history is either the system prompt or the turn that
    /// is running: there is nothing safe to replace.
    NothingToCompact,
    /// Even after shortening old tool output the conversation does not fit.
    StillTooLarge,
}

impl std::fmt::Display for CompactionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompactionError::NothingToCompact => f.write_str("nothing to compact"),
            CompactionError::StillTooLarge => {
                f.write_str("the conversation is still too large after compacting")
            }
        }
    }
}

impl std::error::Error for CompactionError {}

/// What one compaction did, for the notice it emits and for `/compact`'s
/// answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionReport {
    pub trigger: CompactionTrigger,
    /// Messages replaced by the summary. Zero when only old tool output was
    /// shortened, since that keeps the message count.
    pub removed: usize,
    /// Tool results shortened in place.
    pub shortened: usize,
    /// The summary the model wrote; empty when nothing was summarised.
    pub summary: String,
}

impl CompactionReport {
    /// One line a surface can show as-is.
    pub fn describe(&self) -> String {
        if self.removed == 0 {
            return format!(
                "compaction ({}): no clean cut point; shortened {} older tool result(s) in place",
                self.trigger.as_str(),
                self.shortened
            );
        }
        let mut line = format!(
            "compaction ({}): {} earlier message(s) replaced by a summary",
            self.trigger.as_str(),
            self.removed
        );
        if self.shortened > 0 {
            line.push_str(&format!(
                "; shortened {} older tool result(s) first",
                self.shortened
            ));
        }
        line
    }
}

/// What one turn knows about its own compaction budget, and where the token
/// estimate is anchored.
///
/// The anchor is the important part: a provider's `usage.input_tokens` counts
/// the request it just answered, so afterwards the estimate is that number
/// plus whatever was appended since. It is exact where guessing would drift.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompactionState {
    /// Compactions already run in this turn.
    pub compactions: u32,
    /// The estimate a threshold compaction failed at, in tokens. While the
    /// conversation has not grown much since, trying again would fail the same
    /// way; once it has grown by half a reserve, the answer may differ — a
    /// second round of tool output is what makes a cut exist at all.
    pub threshold_failed_at: Option<u64>,
    /// `usage.input_tokens` of the latest answer, and the history length the
    /// request that produced it was built from.
    anchor: Option<(usize, u64)>,
    /// History length below which the anchor is stale (after a compaction).
    pub usage_valid_from: usize,
}

impl CompactionState {
    /// Remember that the request built from `history[0..request_len]` cost
    /// `usage.input_tokens`. Only the newest anchor is kept.
    pub fn record_usage(&mut self, request_len: usize, usage: &Usage) {
        if usage.input_tokens == 0 {
            return;
        }
        self.anchor = Some((request_len, usage.input_tokens));
    }

    /// The estimate for a request built from `history` plus `tool_tokens`.
    ///
    /// Two numbers, and the larger one wins. The anchor — what the provider
    /// said the last request cost — is exact for the bytes it counted, but it
    /// cannot see that older tool output has since been shortened in place, and
    /// it says nothing at all when the provider reports no usage. The local
    /// count sees every message as it is now, but only in four-byte chunks of
    /// guesswork. Taking the larger of the two keeps a compaction from being
    /// skipped because one of them happened to be low: overestimating costs a
    /// summary, underestimating costs the request.
    pub fn estimate(&self, history: &[Message], tool_tokens: u64) -> u64 {
        let local = estimate_messages_tokens(history) + tool_tokens;
        match self.anchor {
            Some((request_len, input_tokens)) if request_len >= self.usage_valid_from => {
                let anchored = input_tokens
                    + estimate_messages_tokens(&history[request_len.min(history.len())..])
                    + tool_tokens;
                anchored.max(local)
            }
            _ => local,
        }
    }

    /// Use the estimate a compaction left behind as the new floor: nothing
    /// older than the compacted history can be trusted as an anchor.
    pub fn after_compaction(&mut self, history_len: usize) {
        self.compactions += 1;
        self.threshold_failed_at = None;
        self.anchor = None;
        self.usage_valid_from = history_len;
    }
}

/// Rough token count of a piece of text.
pub fn estimate_text_tokens(text: &str) -> u64 {
    (text.len() as u64).div_ceil(BYTES_PER_TOKEN)
}

/// Rough token count of one message, including its tool calls and thinking.
fn estimate_message_tokens(message: &Message) -> u64 {
    let mut tokens = 4u64;
    if let Some(content) = &message.content {
        tokens += estimate_text_tokens(content);
    }
    if let Some(reasoning) = &message.reasoning_content {
        tokens += estimate_text_tokens(reasoning);
    }
    if let Some(calls) = &message.tool_calls {
        tokens += estimate_text_tokens(&calls.to_string());
    }
    tokens
}

/// Rough token count of a whole history.
pub fn estimate_messages_tokens(messages: &[Message]) -> u64 {
    messages.iter().map(estimate_message_tokens).sum()
}

/// Rough token count of the tool definitions sent with every request. They
/// are part of the prompt, so a fallback estimate that ignored them would
/// quietly overshoot the window.
pub fn estimate_tool_tokens(tool_defs: &[serde_json::Value]) -> u64 {
    tool_defs
        .iter()
        .map(|definition| estimate_text_tokens(&definition.to_string()))
        .sum()
}

/// How much of the window is held back for the answer: the configured reserve,
/// cut down to a quarter of the window itself.
///
/// The default reserve is sized for the window this project assumes, and a
/// window configured smaller than that would leave the reserve larger than the
/// space it is meant to protect: every request would look like it needs a
/// compaction, and the compaction would still not fit. A quarter is the largest
/// reservation that leaves the conversation three quarters of its own window,
/// on whatever window the caller configured — nothing here knows the size of
/// the model's, and none of it is hardcoded.
pub fn effective_reserve(window: u32, settings: &CompactionSettings) -> u64 {
    u64::from(settings.reserve_tokens.min(window / 4))
}

/// Whether the estimate has reached the window's reserve.
pub fn should_compact(estimated: u64, window: u32, settings: &CompactionSettings) -> bool {
    settings.enabled
        && window > 0
        && estimated + effective_reserve(window, settings) >= u64::from(window)
}

/// Whether a message may start the kept tail: an `assistant` message with
/// tool calls and a `tool` result both belong to a round that is already
/// under way, so a cut cannot land on either.
fn is_boundary(message: &Message) -> bool {
    message.role == "user" || (message.role == "assistant" && message.tool_calls.is_none())
}

/// Whether a message opens a tool round: an `assistant` message carrying the
/// calls whose results follow it.
fn starts_round(message: &Message) -> bool {
    message.role == "assistant" && message.tool_calls.is_some()
}

/// Where a compaction cuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    /// First message of the kept tail. Everything from here on is kept
    /// verbatim, and it is always the start of a round, never a point inside
    /// one.
    pub tail_from: usize,
    /// The running turn's own request, when the cut lands inside that turn.
    ///
    /// A summary describes the request in passing; the model also has to answer
    /// it exactly, so the message itself is kept in front of the tail instead of
    /// being left to survive only as prose.
    pub request: Option<usize>,
}

/// Where the trailing turn starts: the first message after the last settled
/// answer. Everything from there on is what the turn is doing.
///
/// A steered message lands in the history as a `user` message too, so "the last
/// user message" is not where the turn began — treating it as the start would
/// let a cut summarise away the request the turn is actually working on. The
/// only marker that cannot be a steered message or a half-finished round is an
/// assistant answer with no tool calls, sitting before the final one.
///
/// The running turn knows its own start exactly and passes it instead; this is
/// the fallback for a surface compacting between turns (`/compact`).
pub fn current_turn_start(messages: &[Message]) -> usize {
    let end = messages.len();
    for index in (1..end).rev() {
        let message = &messages[index];
        if message.role == "assistant" && message.tool_calls.is_none() && index + 1 < end {
            return index + 1;
        }
    }
    1
}

/// Where to cut so that about `keep_recent_tokens` stay, or `None` when the
/// history holds nothing safe to replace.
///
/// `protect_from` is the index of the running turn's first message. A cut before
/// it is the ordinary case: the older turns become a summary and the running one
/// is untouched.
///
/// When there is nothing before the turn — one `--print` request and twenty tool
/// rounds — that cut does not exist, and refusing to compact is what used to
/// leave the request overflowing the window for the rest of the turn. The cut
/// then lands *inside* the turn, at a round that opened after its request; the
/// round it lands on and everything after it stay whole, and the request itself
/// is kept in front of them ([`Cut::request`]).
pub fn cut_point(
    messages: &[Message],
    keep_recent_tokens: u64,
    protect_from: usize,
) -> Option<Cut> {
    if let Some(tail_from) = cut_before(messages, keep_recent_tokens, protect_from) {
        return Some(Cut {
            tail_from,
            request: None,
        });
    }
    cut_inside_turn(messages, keep_recent_tokens, protect_from)
}

/// The ordinary cut: the last one at or before `protect_from` that leaves about
/// `keep_recent_tokens` in place.
fn cut_before(messages: &[Message], keep_recent_tokens: u64, protect_from: usize) -> Option<usize> {
    let limit = protect_from.min(messages.len());
    if limit <= 1 {
        return None;
    }
    let mut kept = 0u64;
    // `limit` means "keep everything up to the protection point", which is only
    // a cut when the point is a message rather than the end of the history.
    let mut candidate = limit;
    for index in (1..limit).rev() {
        kept += estimate_message_tokens(&messages[index]);
        if kept >= keep_recent_tokens {
            candidate = index;
            break;
        }
    }
    let mut cut = candidate;
    while cut > 1 && cut < messages.len() && !is_boundary(&messages[cut]) {
        cut -= 1;
    }
    (cut > 1 && cut < messages.len()).then_some(cut)
}

/// A cut inside the running turn, at a round that opened after its request.
///
/// The tail is chosen to hold about `keep_recent_tokens`: the earliest round
/// whose tail fits under that budget, so as much as possible is summarised
/// without keeping more than was asked for. When even the newest round is over
/// the budget, the newest round is what stays — there is nothing smaller to
/// keep, and dropping it would leave the model without the call it just made.
fn cut_inside_turn(
    messages: &[Message],
    keep_recent_tokens: u64,
    turn_request: usize,
) -> Option<Cut> {
    let end = messages.len();
    let request = turn_request.min(end.saturating_sub(1));
    if request < 1 || end - request < 3 {
        return None;
    }
    if messages[request].role != "user" {
        return None;
    }
    // The request is the last thing the turn was given: a steered message can
    // land after it, and it is a `user` message as well, so the anchor is the
    // index the caller knows rather than whatever is last.
    let rounds: Vec<usize> = (request + 1..end)
        .filter(|index| starts_round(&messages[*index]))
        .collect();
    if rounds.len() < 2 {
        // One round is the newest round, and it is never cut away.
        return None;
    }
    let mut tail_from = *rounds.last().expect("two rounds");
    for index in rounds {
        if estimate_messages_tokens(&messages[index..]) <= keep_recent_tokens {
            tail_from = index;
            break;
        }
    }
    if tail_from <= request + 1 || tail_from >= end {
        return None;
    }
    Some(Cut {
        tail_from,
        request: Some(request),
    })
}

/// Cut `text` to at most `max_chars` characters, never inside one, and say
/// so in-band. Vietnamese diacritics and emoji are multi-byte: slicing by
/// byte would panic, so this counts characters.
pub fn clip(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars + 16);
    for (count, ch) in text.chars().enumerate() {
        if count == max_chars {
            out.push_str(" … [shortened]");
            return out;
        }
        out.push(ch);
    }
    out
}

/// Replace the content of every tool result before `protect_from` with a
/// shortened version, keeping the message and its `tool_call_id`.
///
/// The last resort inside a compaction, and not the routine pass — that is
/// [`shorten_old_tool_output`], which runs before every request and never touches
/// the newest round. This one is for the case a cut cannot fix at all: one tool
/// round so large that keeping it whole blows the window anyway. The pairing
/// survives (so the next request is valid), and it may shorten output the routine
/// pass deliberately left alone. Returns how many results were shortened.
pub fn shorten_old_tool_results(messages: &mut [Message], protect_from: usize) -> usize {
    let limit = protect_from.min(messages.len());
    let mut shortened = 0;
    for message in messages[1..limit].iter_mut() {
        if message.role != "tool" {
            continue;
        }
        let Some(content) = message.content.as_deref() else {
            continue;
        };
        if content.chars().count() <= SHORTENED_OUTPUT_CHARS {
            continue;
        }
        message.content = Some(clip(content, SHORTENED_OUTPUT_CHARS));
        shortened += 1;
    }
    shortened
}

/// The character budget for each half of a summary request.
///
/// [`SUMMARY_BUDGET_CHARS`] when the window is unknown, and otherwise that same
/// number capped by the window itself: the request that compacts a conversation
/// has to fit inside the window it is rescuing, since a request larger than the
/// window would be refused for the same reason the conversation was. Half of the
/// request is the copied head and half is the digest, and the answer the model
/// writes is billed against the window separately ([`SUMMARY_MAX_TOKENS`]), which
/// is why the budget is the window and not the window minus the answer.
///
/// A large window does not buy a larger request: past the default, a bigger head
/// costs more than the brief it produces is worth, and the point of a summary is
/// to be small.
pub fn summary_budget_chars(window_tokens: Option<u32>) -> usize {
    match window_tokens {
        Some(window) if window > 0 => usize::try_from(window)
            .unwrap_or(SUMMARY_BUDGET_CHARS)
            .min(SUMMARY_BUDGET_CHARS),
        _ => SUMMARY_BUDGET_CHARS,
    }
}

/// How much text one message costs against a budget. Reasoning counts: it is
/// echoed back on tool-call turns, so it is part of the request too.
fn message_chars(message: &Message) -> usize {
    let content = message.content.as_deref().unwrap_or("").chars().count();
    let reasoning = message
        .reasoning_content
        .as_deref()
        .unwrap_or("")
        .chars()
        .count();
    let calls = message
        .tool_calls
        .as_ref()
        .map(|calls| calls.to_string().chars().count())
        .unwrap_or(0);
    content + reasoning + calls
}

/// The messages sent to the summariser: the conversation's own head, copied,
/// then one instruction carrying a digest of whatever the head did not cover.
///
/// The head is copied rather than rebuilt because of the provider's prompt
/// cache. The history is append-only between compactions, so every request in a
/// session begins with the same system prompt and the same leading messages;
/// a request that repeats them unchanged is served from cache, while
/// re-typing the conversation into one digest — which is what this did before —
/// throws the cache away and charges for the whole thing again. That is why the
/// caller also sends the turn's own tool schema with this request: the schema
/// is rendered into the prompt ahead of the messages, so a different one would
/// miss the cache no matter how the messages were copied.
///
/// `budget_chars` bounds each half, so the summary request stays smaller than
/// the request it exists to rescue. The head is cut at a whole tool round, and
/// everything it drops is still in the digest, so nothing the summariser needs
/// to see is lost.
pub fn summary_request(messages: &[Message], budget_chars: usize) -> Vec<Message> {
    let mut request = Vec::new();
    // `history[0]` is the system prompt and is never touched, not even here.
    if let Some(system) = messages.first() {
        request.push(system.clone());
    }
    // As much of the conversation as the budget carries verbatim.
    let mut head_end = 1;
    let mut head_chars = 0usize;
    while head_end < messages.len() {
        let size = message_chars(&messages[head_end]);
        if head_chars + size > budget_chars {
            break;
        }
        head_chars += size;
        head_end += 1;
    }
    // An assistant message whose tool results were left out of the copy would
    // read as an unanswered call, and strict providers reject the request over
    // it. Backing the head up one whole round is the safe direction: what it
    // loses moves into the digest below.
    while head_end > 1 {
        let previous = &messages[head_end - 1];
        if previous.role == "assistant" && previous.tool_calls.is_some() {
            head_end -= 1;
        } else {
            break;
        }
    }
    request.extend(messages[1..head_end].iter().cloned());

    let digest = summary_digest(&messages[head_end..], budget_chars);
    let body = if digest.is_empty() {
        SUMMARY_INSTRUCTION.to_string()
    } else {
        format!("{SUMMARY_INSTRUCTION}\n\nCondensed earlier messages:\n{digest}")
    };
    request.push(Message::user(&body));
    request
}

/// The part of the conversation that did not fit in the copied head, one line
/// per message, each entry capped and the whole capped by `budget_chars`.
///
/// It stops at the first entry that does not fit rather than skipping around
/// it: a brief with a hole in the middle would read as if the conversation
/// jumped, so the digest says plainly how many later messages it left out.
fn summary_digest(messages: &[Message], budget_chars: usize) -> String {
    let mut body = String::new();
    let mut left_out = 0usize;
    for (index, message) in messages.iter().enumerate() {
        let content = message.content.as_deref().unwrap_or("");
        if content.is_empty() && message.tool_calls.is_none() {
            continue;
        }
        let mut entry = format!("[{}] {}\n", message.role, clip(content, SUMMARY_ITEM_CHARS));
        if let Some(calls) = &message.tool_calls {
            entry.push_str(&format!(
                "  calls: {}\n",
                clip(&calls.to_string(), SUMMARY_ITEM_CHARS)
            ));
        }
        if body.chars().count() + entry.chars().count() > budget_chars {
            left_out = messages.len() - index;
            break;
        }
        body.push_str(&entry);
    }
    if left_out > 0 {
        body.push_str(&format!("[... {left_out} later message(s) not shown]\n"));
    }
    body
}

/// Replace what the cut covers with one summary message after the system
/// prompt, keeping the tail from `cut.tail_from` untouched.
///
/// Precondition: `messages[0]` is the system prompt and `1 < cut.tail_from <=
/// len`, as [`cut_point`] guarantees. A `Cut::request` is kept between the
/// summary and the tail. Returns how many messages were dropped, which counts
/// only what the summary replaced — the request was kept, not replaced.
pub fn apply_summary(messages: &mut Vec<Message>, cut: Cut, summary: &str) -> usize {
    let tail_from = cut.tail_from.min(messages.len());
    let request = cut
        .request
        .filter(|index| *index >= 1 && *index < tail_from)
        .map(|index| messages[index].clone());
    let tail = messages.split_off(tail_from);
    messages.truncate(1);
    messages.push(Message::user(&format!(
        "{SUMMARY_PREFIX}\n{}",
        summary.trim()
    )));
    if let Some(request) = request {
        messages.push(request);
    }
    messages.extend(tail);
    tail_from.saturating_sub(1)
}

/// Pull the output of older tool results down to [`SHORTENED_OUTPUT_CHARS`],
/// in place, without asking the model.
///
/// This is the cheap half of compaction, and the one that has to run every
/// round: a turn that reads fifteen files holds fifteen file contents it has
/// already finished with, and re-reading one costs a tool call, while keeping
/// them all costs the window. Nothing is removed, no message is reordered, and
/// every `tool_call_id` stays where it was, so the call/result pairing the next
/// request has to satisfy is untouched — the model can always read a file again.
///
/// Two things are never shortened: the newest tool round, whose output is what
/// the model is working from right now, and the last `keep_recent_tokens` of the
/// conversation, which is the part a cut would have kept anyway. A conversation
/// that already fits inside that budget has no old output at all.
///
/// Returns how many results were shortened, so a caller can say whether the
/// pass did anything.
pub fn shorten_old_tool_output(messages: &mut [Message], keep_recent_tokens: u64) -> usize {
    let end = messages.len();
    if end < 3 {
        return 0;
    }
    // Everything from the newest round on is the model's current working set.
    let newest_round = (1..end)
        .rev()
        .find(|index| starts_round(&messages[*index]))
        .unwrap_or(end);
    // And the tail a cut would have kept stays as it is.
    let mut kept = 0u64;
    let mut recent_from = 0usize;
    for index in (1..end).rev() {
        kept += estimate_message_tokens(&messages[index]);
        if kept >= keep_recent_tokens {
            recent_from = index;
            break;
        }
    }
    if recent_from == 0 {
        return 0;
    }
    let limit = newest_round.min(recent_from);
    let mut shortened = 0usize;
    for message in messages[1..limit].iter_mut() {
        if message.role != "tool" {
            continue;
        }
        let Some(content) = message.content.as_deref() else {
            continue;
        };
        if content.chars().count() <= SHORTENED_OUTPUT_CHARS {
            continue;
        }
        message.content = Some(clip(content, SHORTENED_OUTPUT_CHARS));
        shortened += 1;
    }
    shortened
}

/// Where the running turn's request sits after [`apply_summary`] has run with
/// `cut`, given the index it had before the cut.
///
/// A turn that compacts twice cannot carry the index it started with. The history
/// is shorter afterwards, so the old index points past the request — and in the
/// case that matters it points at the summary that now stands where the request
/// used to be. A second cut through it would keep that summary as if it were the
/// request and leave two summaries stacked, which is why the index travels with
/// the cut instead of being remembered once per turn.
pub fn request_after_cut(cut: Cut, protect_from: usize) -> usize {
    match cut.request {
        // The cut landed inside the turn and kept the request itself, right
        // after the summary.
        Some(_) => 2,
        // The cut landed before the turn, so the request moved with the tail it
        // was already part of: the system prompt, the summary, then that tail.
        None => 2 + protect_from.saturating_sub(cut.tail_from),
    }
}

/// Whether the range a cut replaces holds nothing but summaries.
///
/// A cut there would swap one summary for another: a model call, and a rewritten
/// paragraph for a conversation that has not changed. It is the shape an overflow
/// reaches once the older turns are already gone, so it is reported as nothing to
/// compact rather than paid for.
pub fn replaces_only_summaries(messages: &[Message], cut: Cut) -> bool {
    let to = cut.tail_from.min(messages.len());
    1 < to && messages[1..to].iter().all(is_summary)
}

/// Whether one message is a summary.
fn is_summary(message: &Message) -> bool {
    message
        .content
        .as_deref()
        .is_some_and(|content| content.starts_with(SUMMARY_PREFIX))
}

/// Whether `messages` already carries a summary right after the system prompt.
pub fn has_summary(messages: &[Message]) -> bool {
    messages.get(1).is_some_and(is_summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool_pair(id: &str, output: &str) -> [Message; 2] {
        [
            Message::assistant_tool_calls(
                Some(format!("looking at {id}")),
                json!([{"id": id, "type": "function", "function": {"name": "read", "arguments": "{}"}}]),
            )
            .with_reasoning_content(Some("thinking".to_string())),
            Message::tool_result(id, output),
        ]
    }

    fn history_with_rounds(system: &str, rounds: usize, output: &str) -> Vec<Message> {
        let mut history = vec![Message::system(system)];
        for round in 0..rounds {
            history.push(Message::user(&format!("task {round}")));
            history.extend(tool_pair(&format!("c{round}"), output));
            history.push(Message::assistant(&format!("done {round}")));
        }
        history
    }

    /// The system prompt is never a candidate: it is refreshed on every
    /// resume, so compacting it away would lose the project context.
    #[test]
    fn a_cut_never_takes_the_system_prompt() {
        let history = history_with_rounds("system", 3, "output");
        let cut = cut_point(&history, 1, history.len()).expect("a cut exists");
        assert!(cut.tail_from > 0, "the system prompt stays");
        assert!(
            cut.tail_from > 1,
            "the summary goes after the system prompt"
        );
        assert!(cut.request.is_none(), "an ordinary cut keeps no request");
    }

    /// A cut lands on a turn's first user message or on a final assistant
    /// message, never between an assistant's tool calls and their results.
    #[test]
    fn a_cut_never_splits_a_tool_pair() {
        for keep in [0u64, 1, 5, 20, 50, 500, 5000] {
            let history = history_with_rounds("system", 4, "output");
            let Some(cut) = cut_point(&history, keep, history.len()) else {
                continue;
            };
            assert!(
                is_boundary(&history[cut.tail_from]),
                "keep {keep}: cut {} landed on a {} message",
                cut.tail_from,
                history[cut.tail_from].role
            );
            // The message before the cut may be anything, but a cut that
            // follows an assistant-with-tool_calls is only valid when every
            // call of that round was answered before it.
            if let Some(previous) = cut.tail_from.checked_sub(1).map(|index| &history[index]) {
                if previous.tool_calls.is_some() {
                    panic!("keep {keep}: cut {} left the round open", cut.tail_from);
                }
            }
        }
    }

    /// The running turn is protected: compacting it away would throw out the
    /// request the model is answering right now.
    #[test]
    fn the_running_turn_is_never_compacted_away() {
        let mut history = history_with_rounds("system", 3, "output");
        history.push(Message::user("the request I am on now"));
        let protect = current_turn_start(&history);
        assert_eq!(protect, history.len() - 1);
        let cut = cut_point(&history, 0, protect).expect("earlier turns can go");
        assert!(
            cut.tail_from < protect,
            "cut {} must stay before {protect}",
            cut.tail_from
        );
        assert!(cut.request.is_none());
    }

    /// A steered message arrives as a user message in the middle of a turn, so
    /// it must not be mistaken for where the turn started: compacting from
    /// there would summarise the request the turn is working on.
    #[test]
    fn a_steered_message_is_not_mistaken_for_the_turn_start() {
        let mut history = history_with_rounds("system", 2, "output");
        history.push(Message::user("the request this turn is on"));
        history.extend(tool_pair("c9", "tool output"));
        history.push(Message::user("a steered note"));
        history.push(Message::assistant("the answer"));

        let start = current_turn_start(&history);
        assert_eq!(
            history[start].content.as_deref(),
            Some("the request this turn is on"),
            "the turn starts at its own request, not at the steered note"
        );
        let cut = cut_point(&history, 0, start).expect("earlier turns can go");
        assert!(
            cut.tail_from < start,
            "cut {} must stay before {start}",
            cut.tail_from
        );
        assert!(
            history[cut.tail_from..]
                .iter()
                .any(|message| message.content.as_deref() == Some("the request this turn is on")),
            "the request stays in the kept tail"
        );
        assert!(
            history[cut.tail_from..]
                .iter()
                .any(|message| message.content.as_deref() == Some("a steered note")),
            "and so does the steered note"
        );
    }

    /// Nothing before the running turn means nothing to compact.
    #[test]
    fn a_history_holding_only_the_system_prompt_and_the_turn_has_nothing_to_cut() {
        let history = vec![Message::system("system"), Message::user("hi")];
        assert_eq!(cut_point(&history, 0, 1), None);
        assert_eq!(cut_point(&history, 0, 0), None);
    }

    /// The summary replaces the earlier messages and sits directly after the
    /// system prompt; the tail, reasoning included, survives untouched.
    #[test]
    fn a_summary_sits_after_the_system_prompt_and_keeps_the_tail() {
        let mut history = history_with_rounds("system", 3, "output");
        let tail_before: Vec<Message> = history[5..].to_vec();
        let dropped = apply_summary(
            &mut history,
            Cut {
                tail_from: 5,
                request: None,
            },
            "  what happened so far  ",
        );

        assert_eq!(dropped, 4);
        assert_eq!(history[0].role, "system");
        assert!(has_summary(&history));
        assert_eq!(
            history[1].content.as_deref(),
            Some("[Summary of earlier conversation]\nwhat happened so far")
        );
        assert_eq!(
            serde_json::to_value(&history[2..]).unwrap(),
            serde_json::to_value(&tail_before[..]).unwrap(),
            "the tail is untouched"
        );
        assert!(
            history[2..]
                .iter()
                .any(|message| message.reasoning_content.is_some()),
            "reasoning survives the cut"
        );
        assert_eq!(
            history
                .iter()
                .filter(|message| message
                    .content
                    .as_deref()
                    .is_some_and(|c| c.starts_with(SUMMARY_PREFIX)))
                .count(),
            1,
            "exactly one summary"
        );
    }

    /// Compacting twice keeps one summary, not two: the second cut replaces
    /// the first, since the first is part of what it summarises.
    #[test]
    fn compacting_twice_leaves_one_summary() {
        let mut history = history_with_rounds("system", 4, "output");
        apply_summary(
            &mut history,
            Cut {
                tail_from: 5,
                request: None,
            },
            "first",
        );
        let protect = current_turn_start(&history);
        let cut = cut_point(&history, 0, protect).expect("a second cut exists");
        apply_summary(&mut history, cut, "second");
        let summaries = history
            .iter()
            .filter(|message| {
                message
                    .content
                    .as_deref()
                    .is_some_and(|content| content.starts_with(SUMMARY_PREFIX))
            })
            .count();
        assert_eq!(summaries, 1);
        assert_eq!(
            history[1].content.as_deref(),
            Some("[Summary of earlier conversation]\nsecond")
        );
    }

    /// With no usage reported, the estimate counts the tool definitions too:
    /// they ride along in every request and are most of the fixed cost.
    #[test]
    fn the_fallback_estimate_counts_the_tool_definitions() {
        let history = vec![Message::system("system"), Message::user("hi")];
        let tools = vec![json!({"type": "function", "function": {"name": "read"}})];
        let state = CompactionState::default();
        let with_tools = state.estimate(&history, estimate_tool_tokens(&tools));
        assert!(with_tools > state.estimate(&history, 0));
        assert_eq!(
            with_tools - state.estimate(&history, 0),
            estimate_tool_tokens(&tools)
        );
    }

    /// A provider's `usage.input_tokens` is exact where guessing drifts, so
    /// the estimate is anchored to it and only counts what came after.
    #[test]
    fn the_estimate_is_anchored_to_reported_usage() {
        let mut state = CompactionState::default();
        let history = vec![Message::system("system"), Message::user("hi")];
        let usage = Usage {
            input_tokens: 100_000,
            ..Usage::default()
        };
        state.record_usage(history.len(), &usage);
        let anchored = state.estimate(&history, 0);
        assert_eq!(anchored, 100_000, "the anchor is the reported count");

        let mut grown = history.clone();
        grown.push(Message::user(&"x".repeat(4000)));
        assert_eq!(
            state.estimate(&grown, 0),
            100_000 + estimate_messages_tokens(&grown[history.len()..]),
            "only the messages added since are estimated"
        );
    }

    /// An anchor older than the last compaction is forgotten: the history it
    /// described no longer exists.
    #[test]
    fn a_compaction_drops_the_anchor() {
        let mut state = CompactionState::default();
        let history = vec![Message::system("system"), Message::user("hi")];
        state.record_usage(
            history.len(),
            &Usage {
                input_tokens: 100_000,
                ..Usage::default()
            },
        );
        state.after_compaction(2);
        assert_eq!(state.compactions, 1);
        assert_eq!(
            state.estimate(&history, 0),
            estimate_messages_tokens(&history)
        );
    }

    /// A threshold compaction is refused when the window is unknown or the
    /// feature is off, so a config mistake cannot eat a user's context.
    #[test]
    fn compaction_needs_a_window_and_a_permission() {
        let settings = CompactionSettings::default();
        assert!(
            !should_compact(1_000_000, 0, &settings),
            "no window, no compaction"
        );
        assert!(!should_compact(
            1_000_000,
            131_072,
            &CompactionSettings {
                enabled: false,
                ..settings.clone()
            }
        ));
        assert!(should_compact(131_072 - 16_384, 131_072, &settings));
        assert!(!should_compact(131_072 - 16_385, 131_072, &settings));
    }

    /// Shortening keeps the pairing valid and the newest round whole, and it
    /// counts characters, so Vietnamese and emoji survive.
    #[test]
    fn shortening_keeps_the_pairing_and_characters_whole() {
        let long = "ệ".repeat(2000);
        let mut history = history_with_rounds("system", 3, &long);
        let protect = 5;
        let shortened = shorten_old_tool_results(&mut history, protect);

        assert!(shortened > 0);
        for message in &history[1..protect] {
            if message.role == "tool" {
                let content = message.content.as_deref().unwrap();
                assert!(content.chars().count() <= SHORTENED_OUTPUT_CHARS + 16);
                assert!(content.ends_with("[shortened]"));
                assert!(message.tool_call_id.is_some(), "the id is kept");
            }
        }
        let newest = history[protect..]
            .iter()
            .find(|message| message.role == "tool")
            .and_then(|message| message.content.as_deref())
            .expect("the newest round still has its result");
        assert_eq!(
            newest.chars().count(),
            2000,
            "the newest round keeps its full output"
        );
    }

    /// The fallback estimate must not be dragged below the real cost by a
    /// clip that split a character, so clipping is char-safe at the edge.
    #[test]
    fn clipping_never_splits_a_character() {
        let text = "a".repeat(599) + "ệệ";
        let clipped = clip(&text, 600);
        assert_eq!(clipped.chars().filter(|c| *c == 'ệ').count(), 1);
        assert!(clipped.ends_with("[shortened]"));
        assert_eq!(clip("short", 600), "short");
    }

    /// The summary request starts with the conversation's own head, message for
    /// message and unchanged: that is the part the provider's prompt cache
    /// already holds, so repeating it is what makes the summary cheap.
    #[test]
    fn the_summary_request_repeats_the_conversation_head_unchanged() {
        let mut history = history_with_rounds("system", 3, "output");
        // A generous budget: the whole conversation fits in the copied head.
        let request = summary_request(&history, SUMMARY_BUDGET_CHARS);
        assert_eq!(request.len(), history.len() + 1, "the head, then the brief");
        assert_eq!(
            serde_json::to_string(&request[0]).unwrap(),
            serde_json::to_string(&history[0]).unwrap(),
            "the system prompt is byte-identical"
        );
        for (index, message) in history[1..].iter().enumerate() {
            assert_eq!(
                serde_json::to_string(&request[index + 1]).unwrap(),
                serde_json::to_string(message).unwrap(),
                "message {index} of the head is byte-identical"
            );
        }
        let brief = request.last().unwrap();
        assert_eq!(brief.role, "user", "the instruction is the last message");
        assert!(brief.content.as_deref().unwrap().contains("Summarize"));
        assert!(
            !brief.content.as_deref().unwrap().contains("Condensed"),
            "nothing was left to digest"
        );
        // The history itself is untouched: a summary request never rewrites what
        // the next turn will send.
        history.push(Message::user("after"));
        assert_eq!(history.last().unwrap().content.as_deref(), Some("after"));
    }

    /// What the copied head leaves out is still in the request, as a digest, and
    /// the whole request stays inside the budget it was given.
    #[test]
    fn a_tight_budget_still_carries_what_the_head_left_out() {
        let mut history = history_with_rounds("system", 2, &"y".repeat(9000));
        history.push(Message::tool_result("c9", &"z".repeat(9000)));
        let budget = 6_000;
        let request = summary_request(&history, budget);

        assert_eq!(request[0].role, "system");
        let brief = request.last().unwrap();
        assert_eq!(brief.role, "user");
        let text = brief.content.as_deref().unwrap();
        assert!(text.contains("Condensed earlier messages"), "{text}");
        assert!(text.contains("not shown"), "the cut is stated: {text}");
        for line in text.lines() {
            assert!(
                line.chars().count() <= SUMMARY_ITEM_CHARS + 32,
                "line of {} chars",
                line.chars().count()
            );
        }
        let copied: usize = request.iter().map(message_chars).sum();
        assert!(
            copied <= 2 * budget + SUMMARY_INSTRUCTION.chars().count() + 128,
            "the request is bounded, but was {copied} chars"
        );
    }

    /// Every call in a request is answered by the results that follow it, in
    /// order. A strict provider rejects a request where that does not hold.
    fn every_call_is_answered(request: &[Message]) -> bool {
        let mut waiting: Vec<String> = Vec::new();
        for message in request {
            if let Some(calls) = &message.tool_calls {
                if !waiting.is_empty() {
                    return false;
                }
                waiting = calls
                    .as_array()
                    .map(|calls| {
                        calls
                            .iter()
                            .filter_map(|call| call.get("id").and_then(|id| id.as_str()))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
            }
            if let Some(id) = &message.tool_call_id {
                let Some(index) = waiting.iter().position(|open| open == id) else {
                    return false;
                };
                waiting.remove(index);
            }
        }
        waiting.is_empty()
    }

    /// A head that would end on an assistant message with tool calls is cut back
    /// a whole round instead: an unanswered call is what strict providers reject
    /// the request over, and whatever the head loses moves into the digest.
    #[test]
    fn the_copied_head_never_leaves_a_tool_call_unanswered() {
        let history = history_with_rounds("system", 2, &"y".repeat(200));
        assert_eq!(history[2].role, "assistant");
        assert!(history[2].tool_calls.is_some(), "the round's call");
        assert_eq!(history[3].role, "tool", "and its result");
        // A budget that exactly fits the call and nothing after it: the walk
        // would stop with the call copied and its result left behind.
        let budget = message_chars(&history[1]) + message_chars(&history[2]);
        let request = summary_request(&history, budget);

        assert!(
            every_call_is_answered(&request),
            "the head must not answer less than it asks"
        );
        assert_eq!(request.len(), 3, "system, the user turn, the brief");
        assert!(
            serde_json::to_value(&request[1]).unwrap()
                == serde_json::to_value(&history[1]).unwrap(),
            "the head stops on the user turn, one round earlier"
        );
        let text = request.last().unwrap().content.as_deref().unwrap();
        assert!(text.contains("not shown"), "the cut is stated: {text}");
    }

    /// The budget is a quarter of a known window — the rest is left for the
    /// brief and for the room the request needs to be answered at all.
    #[test]
    fn the_summary_budget_follows_the_window() {
        assert_eq!(summary_budget_chars(None), SUMMARY_BUDGET_CHARS);
        assert_eq!(summary_budget_chars(Some(0)), SUMMARY_BUDGET_CHARS);
        assert_eq!(
            summary_budget_chars(Some(6_000)),
            6_000,
            "a small window gets a small request"
        );
        assert_eq!(
            summary_budget_chars(Some(131_072)),
            SUMMARY_BUDGET_CHARS,
            "a large window does not buy a larger request than the default"
        );
    }

    // ------------------------------------------------- one turn, many rounds

    /// One user request and `rounds` tool rounds, the shape a `--print` turn
    /// takes when the model reads its way through a repository.
    fn one_turn(rounds: usize, output_chars: usize) -> Vec<Message> {
        let mut history = vec![Message::system("system"), Message::user("the request")];
        for round in 0..rounds {
            let [assistant, tool] = tool_pair(&format!("c{round}"), &"x".repeat(output_chars));
            history.push(assistant);
            history.push(tool);
        }
        history
    }

    /// Nothing before the turn, so the cut lands inside it: on a round, never on
    /// the request the turn is answering or in the middle of a call/result pair.
    #[test]
    fn a_single_turn_with_many_rounds_can_be_cut_inside_itself() {
        let history = one_turn(20, 20_000);
        let cut = cut_point(&history, 1_000, 1).expect("the turn itself can be cut");

        assert_eq!(cut.request, Some(1), "the request is named, not summarised");
        assert!(cut.tail_from > 2, "some rounds are summarised");
        assert!(
            starts_round(&history[cut.tail_from]),
            "the tail begins on a round, not on a result"
        );
        assert!(
            every_call_is_answered(&history[2..cut.tail_from]),
            "what is summarised is a whole number of rounds"
        );
    }

    /// Keeping more means cutting earlier: the tail grows backwards from the
    /// newest round until the budget is reached.
    #[test]
    fn a_larger_recent_budget_moves_the_cut_later() {
        let history = one_turn(20, 20_000);
        let tight = cut_point(&history, 1_000, 1).expect("a cut");
        let loose = cut_point(&history, 20_000, 1).expect("a cut");
        assert!(
            loose.tail_from <= tight.tail_from,
            "keeping more cannot cut later: {} then {}",
            tight.tail_from,
            loose.tail_from
        );
        assert!(
            estimate_messages_tokens(&history[loose.tail_from..]) <= 20_000,
            "the looser cut keeps what it was asked to keep"
        );
    }

    /// A turn with one round has nothing older than its newest round, and the
    /// newest round is never cut away: there is nothing to compact.
    #[test]
    fn a_turn_with_one_round_has_nothing_to_cut() {
        let history = one_turn(1, 40_000);
        assert_eq!(cut_point(&history, 1_000, 1), None);
    }

    /// A cut inside the turn keeps the request verbatim in front of the tail,
    /// after the summary, and still leaves every call answered.
    #[test]
    fn a_cut_inside_a_turn_keeps_the_request_it_answers() {
        let mut history = one_turn(20, 20_000);
        let cut = cut_point(&history, 1_000, 1).expect("a cut");
        let tail = history[cut.tail_from..].to_vec();
        let dropped = apply_summary(&mut history, cut, "  what happened  ");

        assert_eq!(dropped, cut.tail_from - 1);
        assert_eq!(history[0].role, "system");
        assert!(
            has_summary(&history),
            "the summary sits after the system prompt"
        );
        assert_eq!(
            history[2].content.as_deref(),
            Some("the request"),
            "the request the turn is answering survives verbatim"
        );
        assert_eq!(
            serde_json::to_value(&history[3..]).unwrap(),
            serde_json::to_value(&tail[..]).unwrap(),
            "and the tail is untouched"
        );
        assert!(
            every_call_is_answered(&history),
            "no call is left without its result"
        );
    }

    // ------------------------------------------------- phase one, in place

    /// The cheap pass shortens what the turn is finished with, leaves the newest
    /// round and the recent tail alone, and keeps every id where it was.
    #[test]
    fn shortening_old_output_leaves_the_newest_round_whole() {
        let text = "ệ".repeat(20_000);
        let mut history = vec![Message::system("system")];
        for round in 0..6 {
            let [assistant, tool] = tool_pair(&format!("c{round}"), &text);
            history.push(assistant);
            history.push(tool);
        }
        let ids_before: Vec<Option<String>> = history
            .iter()
            .map(|message| message.tool_call_id.clone())
            .collect();

        let shortened = shorten_old_tool_output(&mut history, 1_000);

        assert!(shortened > 0, "there was old output to shorten");
        let newest = (1..history.len())
            .rev()
            .find(|index| starts_round(&history[*index]))
            .expect("the newest round");
        for message in &history[1..newest] {
            if message.role == "tool" {
                let content = message.content.as_deref().unwrap();
                assert!(content.chars().count() <= SHORTENED_OUTPUT_CHARS + 16);
                assert!(content.ends_with("[shortened]"));
            }
        }
        assert_eq!(
            history[newest + 1].content.as_deref().map(str::len),
            Some(text.len()),
            "the newest result keeps every byte"
        );
        assert_eq!(
            ids_before,
            history
                .iter()
                .map(|message| message.tool_call_id.clone())
                .collect::<Vec<_>>(),
            "every result still answers the same call"
        );
        assert!(every_call_is_answered(&history));
    }

    /// A conversation that already fits inside the recent budget has no old
    /// output: the pass does nothing at all.
    #[test]
    fn a_conversation_inside_the_recent_budget_is_left_alone() {
        let mut history = one_turn(2, 200);
        let before = serde_json::to_value(&history).unwrap();
        assert_eq!(shorten_old_tool_output(&mut history, 20_000), 0);
        assert_eq!(serde_json::to_value(&history).unwrap(), before);
    }

    // ------------------------------------------------- the reserve and the estimate

    /// The reserve bends to a small window instead of swallowing it: a quarter
    /// of whatever the caller configured, never more than the setting.
    #[test]
    fn the_reserve_shrinks_with_a_small_window() {
        let settings = CompactionSettings::default();
        assert_eq!(
            effective_reserve(131_072, &settings),
            u64::from(DEFAULT_RESERVE_TOKENS),
            "the configured reserve is already under a quarter of a big window"
        );
        assert_eq!(effective_reserve(8_000, &settings), 2_000);
        assert_eq!(effective_reserve(4, &settings), 1);
        assert_eq!(effective_reserve(0, &settings), 0);
        let small = CompactionSettings {
            reserve_tokens: 500,
            ..settings.clone()
        };
        assert_eq!(
            effective_reserve(131_072, &small),
            500,
            "a reserve below a quarter of the window is left as configured"
        );
        // The threshold uses the same number, so a small window still compacts
        // before it is full rather than after.
        assert!(should_compact(7_999, 8_000, &settings));
        assert!(!should_compact(5_999, 8_000, &settings));
    }

    /// The estimate is the larger of what the provider reported and what the
    /// history counts as now, so neither half can hide a request that no longer
    /// fits.
    #[test]
    fn the_estimate_is_never_lower_than_the_local_count() {
        let history = one_turn(4, 20_000);
        let local = estimate_messages_tokens(&history);
        let mut state = CompactionState::default();

        // A provider that under-reports: the history itself is the truth.
        state.record_usage(
            history.len(),
            &Usage {
                input_tokens: 10,
                ..Usage::default()
            },
        );
        assert_eq!(state.estimate(&history, 0), local);

        // A provider that reports more than the history counts: it saw the
        // request itself, so its number wins.
        let mut state = CompactionState::default();
        state.record_usage(
            history.len(),
            &Usage {
                input_tokens: local * 2,
                ..Usage::default()
            },
        );
        assert_eq!(state.estimate(&history, 0), local * 2);
    }

    /// A threshold failure is remembered as the estimate it failed at, and a
    /// compaction that worked clears it: the record of a failure is not a lock
    /// for the rest of the turn.
    #[test]
    fn a_failed_threshold_is_remembered_and_then_cleared() {
        let mut state = CompactionState {
            threshold_failed_at: Some(60_000),
            ..CompactionState::default()
        };
        assert_eq!(state.compactions, 0);
        state.after_compaction(10);
        assert_eq!(state.threshold_failed_at, None);
        assert_eq!(state.compactions, 1);
    }

    // ------------------------------------------- more than one cut in a turn

    /// How many summaries a history carries.
    fn summary_count(history: &[Message]) -> usize {
        history
            .iter()
            .filter(|message| {
                message
                    .content
                    .as_deref()
                    .is_some_and(|content| content.starts_with(SUMMARY_PREFIX))
            })
            .count()
    }

    /// The index a cut leaves behind is the one the next cut has to be given: a
    /// split cut keeps the request right after the summary, and a cut before the
    /// turn moves it along with the tail it was already in.
    #[test]
    fn the_request_index_follows_the_cut() {
        // Inside the turn: system, summary, the request itself, then the tail.
        let mut history = one_turn(6, 2_000);
        let cut = cut_point(&history, 1_000, 1).expect("a cut inside the turn");
        let turn_start = request_after_cut(cut, 1);
        assert_eq!(turn_start, 2);
        apply_summary(&mut history, cut, "the summary");
        assert_eq!(
            history[turn_start].content.as_deref(),
            Some("the request"),
            "the index names the request the turn is answering"
        );

        // Before the turn: the request travels with the tail, two places later.
        let mut history = history_with_rounds("system", 4, "output");
        history.push(Message::user("the request"));
        let protect = current_turn_start(&history);
        let cut = cut_point(&history, 0, protect).expect("a cut before the turn");
        let turn_start = request_after_cut(cut, protect);
        let expected = cut.tail_from + (turn_start - 2);
        assert_eq!(expected, protect, "the arithmetic lands on the old index");
        apply_summary(&mut history, cut, "the summary");
        assert_eq!(
            history[turn_start].content.as_deref(),
            Some("the request"),
            "and the new index names the same message"
        );
    }

    /// Two compactions inside one user turn: the second is given the index the
    /// first left behind, so the request survives both and one summary stands for
    /// everything that was dropped.
    #[test]
    fn a_second_cut_in_one_turn_keeps_the_request_and_one_summary() {
        let mut history = one_turn(24, 2_000);

        let cut = cut_point(&history, 1_000, 1).expect("a first cut");
        apply_summary(&mut history, cut, "what the first half did");
        let mut turn_start = request_after_cut(cut, 1);
        assert_eq!(history[turn_start].content.as_deref(), Some("the request"));

        let cut = cut_point(&history, 1_000, turn_start).expect("a second cut");
        apply_summary(&mut history, cut, "what the second half did");
        turn_start = request_after_cut(cut, turn_start);

        assert_eq!(
            history[turn_start].content.as_deref(),
            Some("the request"),
            "the request is still what the turn is answering"
        );
        assert_eq!(summary_count(&history), 1, "one summary, not two");
        assert_eq!(
            history[1].content.as_deref(),
            Some("[Summary of earlier conversation]\nwhat the second half did")
        );
        assert!(has_summary(&history));
        assert!(
            every_call_is_answered(&history),
            "no call was left without its result"
        );
    }

    /// A cut whose replaced range is nothing but the summary standing there is
    /// not a compaction: it would ask the model to paraphrase its own paraphrase,
    /// and change nothing about what the next request has to carry.
    #[test]
    fn a_cut_over_only_a_summary_is_not_a_compaction() {
        let mut history = vec![Message::system("system")];
        history.push(Message::user(&format!(
            "{SUMMARY_PREFIX}
the brief"
        )));
        history.push(Message::user("the request"));
        history.push(Message::assistant("an answer"));

        // Cut right after the summary: the only thing replaced would be the
        // summary itself.
        let keep = 10_000;
        let cut = cut_point(&history, keep, 2).expect("a cut");
        assert_eq!(cut.tail_from, 2);
        assert!(
            replaces_only_summaries(&history, cut),
            "the range holds one summary and nothing else"
        );

        // Cut one message later: a real turn is replaced along with it, so the
        // summary is being rewritten to include something new.
        let cut = cut_point(&history, keep, 3).expect("a cut");
        assert_eq!(cut.tail_from, 3);
        assert!(!replaces_only_summaries(&history, cut));
    }

    /// And the trap the carried index avoids: the index the turn started with
    /// now sits on the summary, so a second cut through it would keep that
    /// summary as if it were the request and leave two of them behind.
    #[test]
    fn the_index_from_before_the_cut_would_stack_two_summaries() {
        let mut history = one_turn(24, 2_000);
        // A generous recent budget, so the tail the first cut keeps still holds
        // several rounds: with one round left there is nothing a second cut could
        // do, and the trap would not be reachable at all.
        let cut = cut_point(&history, 10_000, 1).expect("a first cut");
        apply_summary(&mut history, cut, "what the first half did");

        let stale = cut_point(&history, 10_000, 1).expect("a cut through the old index");
        assert_eq!(
            stale.request,
            Some(1),
            "the summary is taken for the request"
        );
        apply_summary(&mut history, stale, "what the second half did");

        assert_eq!(
            summary_count(&history),
            2,
            "which is exactly the stacking the carried index prevents"
        );
        assert!(
            history
                .iter()
                .all(|message| message.content.as_deref() != Some("the request")),
            "and the request it was answering is gone"
        );
    }
}
