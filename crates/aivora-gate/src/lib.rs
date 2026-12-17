//! The single permission gate. Every tool call passes through here
//! before it runs; there is no second path. Decisions are logged so
//! a session can be audited after the fact.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

impl Decision {
    pub fn as_str(&self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Ask => "ask",
            Decision::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    /// Tool name, or a prefix ending in `*` (e.g. `read*`), or `*`.
    pub tool: String,
    pub decision: Decision,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionRecord {
    pub tool: String,
    pub decision: Decision,
    pub approved: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct Gate {
    rules: Vec<Rule>,
    fallback: Decision,
    log: Vec<DecisionRecord>,
}

impl Default for Gate {
    fn default() -> Self {
        // Reads are free; anything that changes the machine asks first.
        Self {
            rules: vec![Rule { tool: "read".to_string(), decision: Decision::Allow }],
            fallback: Decision::Ask,
            log: Vec::new(),
        }
    }
}

impl Gate {
    pub fn new(rules: Vec<Rule>, fallback: Decision) -> Self {
        Self { rules, fallback, log: Vec::new() }
    }

    /// First matching rule wins; deny rules should be listed first.
    pub fn check(&self, tool: &str) -> Decision {
        for rule in &self.rules {
            if matches(&rule.tool, tool) {
                return rule.decision;
            }
        }
        self.fallback
    }

    pub fn record(&mut self, tool: &str, decision: Decision, approved: Option<bool>) {
        self.log.push(DecisionRecord { tool: tool.to_string(), decision, approved });
    }

    pub fn log(&self) -> &[DecisionRecord] {
        &self.log
    }
}

fn matches(pattern: &str, tool: &str) -> bool {
    if pattern == "*" || pattern == tool {
        return true;
    }
    match pattern.strip_suffix('*') {
        Some(prefix) => tool.starts_with(prefix),
        None => false,
    }
}
