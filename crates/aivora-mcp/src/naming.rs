//! The names MCP tools are offered under.
//!
//! Every tool a server advertises is offered as `mcp__<server>__<tool>`. Two
//! properties make that safe to put in front of a model beside the built-in tools:
//!
//! - the prefix `mcp__` appears in no built-in name, so an MCP tool can never shadow
//!   one, whatever a server calls its tools;
//! - neither half of the name holds two underscores once [`qualify_tool_name`] has
//!   normalised it, so the name splits back into the two parts it came from — which
//!   the gate needs, to decide about a server and a tool rather than about a string,
//!   and the panel needs, to show whose tool it is.
//!
//! Normalising is a rewrite, not a lookup: `"my srv!"` and `"my_srv!"` both become
//! `my_srv`, so two such servers would offer colliding tool names. The manager
//! refuses the second one rather than letting it shadow the first, which is the one
//! place that has both names to compare.

use anyhow::{bail, Result};

/// The prefix every MCP tool is offered under.
pub const TOOL_NAME_PREFIX: &str = "mcp__";

/// What separates the server from the tool in a qualified name. Two underscores,
/// because one is a character a normalised name may hold.
const SEPARATOR: &str = "__";

/// The longest a half of a qualified name may be. MCP's own limit for a tool name is
/// 64 characters; a server id is a word a person types. A part longer than this is
/// refused rather than cut, because a cut name is a name that no longer says which
/// tool it is.
const MAX_PART_CHARS: usize = 64;

/// A qualified name, split back into what it was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualifiedToolName {
    /// The server id as the qualified name spells it — normalised, which is the
    /// same spelling unless the id held a character that could not be kept.
    pub server: String,
    /// The tool name as the qualified name spells it.
    pub tool: String,
}

/// The name a server's tool is offered under.
///
/// Each half is normalised first: letters, digits, `_`, `-` and `.` are kept, any
/// other character becomes `_`, a run of underscores becomes one, and leading or
/// trailing underscores are dropped. A half that normalises to nothing, or that is
/// longer than [`MAX_PART_CHARS`], is refused with a message naming the server and
/// the part — a tool cannot be offered under a name that says nothing.
pub fn qualify_tool_name(server: &str, tool: &str) -> Result<String> {
    let server_part = checked_part(server, "server id")?;
    let tool_part = checked_part(tool, "tool name")?;
    Ok(format!(
        "{TOOL_NAME_PREFIX}{server_part}{SEPARATOR}{tool_part}"
    ))
}

fn checked_part(text: &str, what: &str) -> Result<String> {
    if text.chars().count() > MAX_PART_CHARS {
        bail!(
            "{what} {text:?} is longer than {MAX_PART_CHARS} characters, so it cannot be part of \
             a tool name; shorten it in the config, or name the tool something shorter"
        );
    }
    let part = normalise(text);
    if part.is_empty() {
        bail!(
            "{what} {text:?} has nothing left of it once it is part of a tool name: letters, \
             digits, `_`, `-` and `.` are kept and everything else becomes `_`, which leaves an \
             empty name here"
        );
    }
    Ok(part)
}

/// The normalised spelling of one half of a name.
fn normalise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut underscore = false;
    for ch in text.chars() {
        let kept = if ch.is_ascii_alphanumeric() || ch == '-' || ch == '.' {
            ch
        } else {
            '_'
        };
        if kept == '_' {
            if underscore {
                continue;
            }
            underscore = true;
        } else {
            underscore = false;
        }
        out.push(kept);
    }
    out.trim_matches('_').to_string()
}

/// Whether `name` is a qualified MCP tool name.
pub fn is_mcp_tool_name(name: &str) -> bool {
    parse_tool_name(name).is_some()
}

/// Split a qualified name back into the server and the tool.
///
/// `None` for anything that is not one: a built-in tool's name, a name with no tool
/// in it, a name with no server in it. The caller decides what to say about that; a
/// gate reading the name of a call it already routed knows it is looking at a
/// built-in, and an error there would be noise.
///
/// The two halves come back normalised. That is the spelling the qualified name
/// carries, which is what a caller can compare against what [`qualify_tool_name`]
/// produced for a server it holds; the original spelling, when it differed, is on
/// the [`crate::McpTool`] the tool was listed as.
pub fn parse_tool_name(name: &str) -> Option<QualifiedToolName> {
    let rest = name.strip_prefix(TOOL_NAME_PREFIX)?;
    let (server, tool) = rest.split_once(SEPARATOR)?;
    if server.is_empty() || tool.is_empty() {
        return None;
    }
    Some(QualifiedToolName {
        server: server.to_string(),
        tool: tool.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example the gate and the panel are written against splits back into the
    /// two parts it was built from.
    #[test]
    fn a_qualified_name_splits_back_into_server_and_tool() {
        let name = qualify_tool_name("srv", "do_thing").unwrap();
        assert_eq!(name, "mcp__srv__do_thing");
        let parsed = parse_tool_name(&name).expect("a qualified name parses");
        assert_eq!(parsed.server, "srv");
        assert_eq!(parsed.tool, "do_thing");
        assert!(is_mcp_tool_name(&name));
    }

    /// A tool name with a character a tool name may not hold is rewritten, and the
    /// rewrite is what parses back — one spelling per name, not two.
    #[test]
    fn a_name_that_needs_normalising_round_trips_through_its_normal_form() {
        let name = qualify_tool_name("my srv!", "do:thing").unwrap();
        assert_eq!(name, "mcp__my_srv__do_thing");
        let parsed = parse_tool_name(&name).unwrap();
        assert_eq!(parsed.server, "my_srv");
        assert_eq!(parsed.tool, "do_thing");
    }

    /// A run of underscores collapses to one, which is what keeps the separator
    /// unambiguous: a half can never hold two of them.
    #[test]
    fn a_run_of_underscores_becomes_one() {
        assert_eq!(qualify_tool_name("a__b", "c___d").unwrap(), "mcp__a_b__c_d");
        assert_eq!(
            parse_tool_name("mcp__a_b__c_d").unwrap(),
            QualifiedToolName {
                server: "a_b".to_string(),
                tool: "c_d".to_string(),
            }
        );
    }

    /// Names that are not qualified MCP names are not parsed: a built-in tool's name,
    /// a prefix with nothing after it, and a prefix with no separator in it.
    #[test]
    fn what_is_not_a_qualified_name_is_not_parsed() {
        assert!(parse_tool_name("read_file").is_none());
        assert!(parse_tool_name("mcp__").is_none());
        assert!(parse_tool_name("mcp__srv").is_none());
        assert!(parse_tool_name("mcp__srv__").is_none());
        assert!(parse_tool_name("mcp____tool").is_none());
        assert!(!is_mcp_tool_name("shell"));
    }

    /// A half that says nothing, or too much, is refused with the part named.
    #[test]
    fn an_unusable_half_is_refused() {
        let empty = qualify_tool_name("srv", "  ").unwrap_err();
        assert!(format!("{empty}").contains("tool name"), "{empty}");
        let long = qualify_tool_name(&"s".repeat(MAX_PART_CHARS + 1), "tool").unwrap_err();
        assert!(format!("{long}").contains("server id"), "{long}");
    }

    /// The one promise the prefix makes to the built-in tool surface: whatever a
    /// server calls its tool, the name it is offered under is not one the workspace
    /// already answers to. The built-in list is read here, never changed.
    #[test]
    fn a_qualified_name_never_collides_with_a_builtin_tool() {
        for tool in aivora_tools::TOOL_NAMES {
            let qualified = qualify_tool_name("srv", tool).unwrap();
            assert_ne!(qualified, tool, "an MCP tool cannot take a built-in name");
            assert!(
                !aivora_tools::TOOL_NAMES.contains(&qualified.as_str()),
                "{qualified} is a built-in name"
            );
        }
    }
}
