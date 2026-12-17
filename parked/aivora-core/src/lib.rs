use anyhow::Result;
use aivora_provider::{Message, OpenAiCompatibleProvider};
use aivora_tools as tools;

/// The whole agent is this loop. Nothing else in M0.
/// prompt -> model -> tool calls -> tool results -> model again.
/// Hard cap: max 3 tool rounds per user turn. No infinite loop.
pub struct Agent {
    pub provider: OpenAiCompatibleProvider,
    pub max_rounds: usize,
}

impl Agent {
    pub fn new(provider: OpenAiCompatibleProvider) -> Self {
        Self { provider, max_rounds: 3 }
    }

    pub async fn run(&self, user_input: &str) -> Result<String> {
        let mut messages = vec![
            Message::system(
                "You are Aivora Code, a coding agent. Use tools to read and edit files. Answer in the user's language.",
            ),
            Message::user(user_input),
        ];
        let tool_defs = tools::definitions();

        for _ in 0..self.max_rounds {
            let resp = self.provider.chat(&messages, &tool_defs).await?;
            if resp.tool_calls.is_empty() {
                return Ok(resp.content.unwrap_or_default());
            }
            for call in &resp.tool_calls {
                let result = tools::execute(&call.name, &call.arguments)
                    .unwrap_or_else(|e| format!("tool error: {}", e));
                messages.push(Message::assistant(&format!(
                    "tool_call {} {}",
                    call.name, call.arguments
                )));
                messages.push(Message::tool(&result));
            }
        }

        // Last round: ask once more without tools, return whatever it says.
        let resp = self.provider.chat(&messages, &[]).await?;
        Ok(resp.content.unwrap_or_default())
    }
}
