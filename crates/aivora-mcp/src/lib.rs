//! An MCP client: one handshake, two transports, and the tools a server
//! advertises once it is connected.
//!
//! A server is reached one of two ways and nothing above this crate has to care
//! which: [`McpManager`] opens the transport the config describes, runs
//! `initialize` → `notifications/initialized` → `tools/list`, and afterwards
//! answers [`McpManager::tools`] and [`McpManager::call`] for whichever servers
//! are connected. A transport's own details — a child's pipes, a session header,
//! a stream of events — stop at this crate's boundary.
//!
//! Nothing here is wired into the tool set, the gate or the panel: this crate only
//! answers. A caller hands [`McpManager::tools`] to whatever advertises tools and
//! routes a call back through [`McpManager::call`], which is why the qualified name
//! [`qualify_tool_name`] builds round-trips through [`parse_tool_name`] back to the
//! server and the tool it came from.
//!
//! Rules this crate keeps, because the alternative is a leak or a hang:
//!
//! - A bearer token is read from the environment when a connection is opened and
//!   is never written anywhere: not into a log line, not into an error, not into
//!   whatever the caller records. Text that could carry it is scrubbed first.
//! - A tool result is capped at [`MAX_TOOL_OUTPUT_BYTES`], the same sixteen
//!   kibibytes every tool in this workspace shares, and the cut is announced.
//! - One server's failure is one entry in [`ServerState::Error`] with a short
//!   message. Its neighbours keep working, and start-up keeps going: nothing here
//!   returns an error that means "the whole MCP surface is gone".

mod http;
mod job;
mod manager;
mod naming;
mod protocol;
mod stdio;

pub use manager::{McpManager, McpTool, ServerState, Shutdown, MAX_TOOL_OUTPUT_BYTES};
pub use naming::{
    is_mcp_tool_name, parse_tool_name, qualify_tool_name, QualifiedToolName, TOOL_NAME_PREFIX,
};
pub use protocol::PROTOCOL_VERSION;
