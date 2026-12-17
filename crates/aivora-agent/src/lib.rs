//! The turn loop. Owns context and tool dispatch; knows nothing
//! about terminals or windows. Every tool call goes through the
//! gate, and everything that happens is emitted as a protocol event.

use anyhow::Result;
use aivora_gate::{Decision, Gate};
use aivora_protocol::{Event, Usage};
use aivora_provider::{Message, OpenAiCompatibleProvider};
use aivora_tools as tools;

pub struct Agent {
    pub provider: OpenAiCompatibleProvider,
    pub gate: Gate,
    pub max_rounds: usize,
    turn: u64,
}

impl Agent {
    pub fn new(provider: OpenAiCompatibleProvider, max_rounds: usize) -> Self {
        Self { provider, gate: Gate::default(), max_rounds, turn: 0 }
    }

    /// Run one user turn against `history` (mutated in place so the
    /// caller can persist it). `emit` receives protocol events;
    /// `approve` is asked when the gate says Ask.
    pub async fn run_turn(
        &mut self,
        history: &mut Vec<Message>,
        user_input: &str,
        emit: &mut dyn FnMut(Event),
        approve: &mut dyn FnMut(&str, &serde_json::Value) -> bool,
    ) -> Result<String> {
        self.turn += 1;
        let turn = self.turn;
        emit(Event::TurnStarted { turn });
        emit(Event::UserMessage { text: user_input.to_string() });
        history.push(Message::user(user_input));

        let tool_defs = tools::definitions();
        for _ in 0..self.max_rounds {
            let resp = self.provider.chat(history, &tool_defs).await?;
            if let Some(u) = &resp.usage {
                emit(Event::Usage {
                    usage: Usage {
                        input_tokens: u.input_tokens,
                        output_tokens: u.output_tokens,
                        cached_tokens: u.cached_tokens,
                    },
                });
            }
            if resp.tool_calls.is_empty() {
                let text = resp.content.clone().unwrap_or_default();
                history.push(Message::assistant(&text));
                emit(Event::AssistantMessage { text: text.clone() });
                emit(Event::TurnEnded { turn, stop: "end_turn".to_string() });
                return Ok(text);
            }

            // Echo the assistant turn with its raw tool_calls first,
            // then answer every call by id, in order. Strict providers
            // (DeepSeek included) 400 if this pairing is broken.
            if let Some(raw) = resp.raw_tool_calls.clone() {
                history.push(Message::assistant_tool_calls(resp.content.clone(), raw));
            }
            for call in &resp.tool_calls {
                emit(Event::ToolCall {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                });
                let decision = self.gate.check(&call.name);
                emit(Event::ToolGate {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    decision: decision.as_str().to_string(),
                });
                let approved = match decision {
                    Decision::Allow => Some(true),
                    Decision::Deny => Some(false),
                    Decision::Ask => Some(approve(&call.name, &call.arguments)),
                };
                self.gate.record(&call.name, decision, approved);

                let (ok, result) = if approved == Some(true) {
                    match tools::execute(&call.name, &call.arguments) {
                        Ok(out) => (true, out),
                        Err(e) => (false, format!("tool error: {}", e)),
                    }
                } else {
                    (false, "denied by permission gate".to_string())
                };
                emit(Event::ToolResult {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    ok,
                    output: result.clone(),
                });
                history.push(Message::tool_result(&call.id, &result));
            }
        }

        // Round cap hit: one last call without tools.
        let resp = self.provider.chat(history, &[]).await?;
        let text = resp.content.unwrap_or_default();
        history.push(Message::assistant(&text));
        emit(Event::AssistantMessage { text: text.clone() });
        emit(Event::TurnEnded { turn, stop: "max_rounds".to_string() });
        Ok(text)
    }
}
