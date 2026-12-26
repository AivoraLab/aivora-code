//! The manager: one entry per configured server, one link per connected one, and
//! the tool table a caller reads instead of a transport.
//!
//! Everything above this module works with ids, states and [`McpTool`] values; the
//! only place that knows a server was a child process or an endpoint is
//! [`Link`]. That is what lets a caller offer MCP tools beside the built-in ones
//! without knowing which is which, and route a call back by name.
//!
//! A failure belongs to the server it happened on. [`McpManager::connect_all`]
//! reports how many connected and never fails as a whole, a broken table is one
//! entry in [`ServerState::Error`] from the moment the manager is built, and a call
//! that fails reports its error to that caller alone. Nothing in this crate panics
//! over what a server did.

use crate::http::HttpTransport;
use crate::naming::qualify_tool_name;
use crate::protocol::{self, CALL_TIMEOUT, HANDSHAKE_TIMEOUT};
use crate::stdio::StdioTransport;
use aivora_config::{AivoraConfig, McpServerConfig, McpTransport};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::sync::Mutex;

/// The most one tool answer carries, in bytes.
///
/// The same sixteen kibibytes every tool in this workspace gives a model, for the
/// same reason: whatever a tool answers is sent again with every request that
/// follows it, so an answer the model did not need costs tokens for the rest of the
/// session. What does not fit is cut, and the cut is announced.
pub const MAX_TOOL_OUTPUT_BYTES: usize = 16 * 1024;

/// Room inside that budget for the notice that reports the cut.
const CUT_NOTICE_RESERVE: usize = 320;

/// The longest an error message kept in a state is. A panel shows it in one row,
/// and a caller writes it to a log: a page of server output belongs in neither.
const MAX_STATE_MESSAGE_CHARS: usize = 240;

/// How many `tools/list` pages are read before the pagination is called broken.
const MAX_TOOL_PAGES: usize = 100;

/// What a server is doing, as the manager last saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerState {
    /// Configured and switched on, with no connection yet: either nothing has
    /// asked for one, or the last one was closed by [`McpManager::disable`] and
    /// this is a server about to be connected again.
    Idle,
    /// The handshake is done and the tools listed. [`McpManager::tools`] carries
    /// what this server offers.
    Connected,
    /// Switched off, in the config or for this session: never started.
    Disabled,
    /// The last attempt failed.
    ///
    /// The message is short — one line, bounded — and carries no token, no header
    /// and no config value that could hold one: it is built from what a transport
    /// reported, and every transport scrubs its own text before it reports.
    Error { message: String },
}

impl ServerState {
    pub fn is_connected(&self) -> bool {
        matches!(self, ServerState::Connected)
    }

    pub fn is_disabled(&self) -> bool {
        matches!(self, ServerState::Disabled)
    }

    /// The reason the last attempt failed, when it did.
    pub fn error(&self) -> Option<&str> {
        match self {
            ServerState::Error { message } => Some(message),
            _ => None,
        }
    }
}

/// How a server's process ended when it was switched off.
///
/// Reported rather than assumed because the two halves of a clean stop are not the
/// same thing: a server that closed on its own stdin saw the end of the
/// conversation, and a server that had to be killed did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shutdown {
    /// Nothing was running: an endpoint reached over HTTP, a server that had
    /// already stopped, or an id the manager does not know.
    Nothing,
    /// The child read end-of-file on its stdin and exited by itself.
    ExitedOnEof,
    /// The child ignored end-of-file and was killed.
    Killed,
}

/// One tool a connected server advertises.
#[derive(Debug, Clone, PartialEq)]
pub struct McpTool {
    /// The id of the server it came from, as the config keys it.
    pub server: String,
    /// The name the server knows it by, which is the one a call has to use.
    pub tool: String,
    /// The name it is offered under: [`crate::qualify_tool_name`] of the two
    /// above. This is what a caller passes back to [`McpManager::call`].
    pub qualified_name: String,
    /// What the server says the tool does. Empty when it says nothing — a tool
    /// with no description is still a tool.
    pub description: String,
    /// The JSON Schema of the tool's arguments, as the server sent it.
    pub input_schema: Value,
}

impl McpTool {
    /// The definition a caller sends to the model, in the shape the built-in tools
    /// already use: `{"type": "function", "function": {name, description,
    /// parameters}}`.
    pub fn definition(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": self.qualified_name,
                "description": self.description,
                "parameters": self.input_schema,
            },
        })
    }
}

/// The clients of every configured server, and what each one is doing.
pub struct McpManager {
    slots: BTreeMap<String, Slot>,
}

struct Slot {
    config: McpServerConfig,
    state: ServerState,
    tools: Vec<McpTool>,
    /// The transport, behind its own lock so that [`McpManager::call`] can take
    /// `&self`: a batch of tool calls runs beside each other and one server takes
    /// one request at a time anyway, since two would interleave on one pipe or one
    /// session. The lock is per server, so one slow server does not hold up
    /// another.
    link: Mutex<Option<Link>>,
}

/// The two ways to reach a server, behind one face.
///
/// Each transport is boxed so that the enum is a tag and a pointer: a stdio
/// transport is a child, three pipes and a buffer, an HTTP one is a client, and the
/// two are different sizes — one of them would otherwise decide how large every
/// boxed slot in the manager is.
enum Link {
    Stdio(Box<StdioTransport>),
    Http(Box<HttpTransport>),
}

impl Link {
    async fn request(&mut self, method: &str, params: Value, budget: Duration) -> Result<Value> {
        match self {
            Link::Stdio(transport) => transport.request(method, params, budget).await,
            Link::Http(transport) => transport.request(method, params, budget).await,
        }
    }

    async fn notify(&mut self, method: &str, params: Value, budget: Duration) -> Result<()> {
        match self {
            Link::Stdio(transport) => transport.notify(method, params).await,
            Link::Http(transport) => transport.notify(method, params, budget).await,
        }
    }

    async fn shutdown(&mut self) -> Shutdown {
        match self {
            Link::Stdio(transport) => transport.shutdown().await,
            Link::Http(transport) => transport.shutdown().await,
        }
    }

    /// Whether this link is gone for good, so that only a new connection could
    /// answer again.
    ///
    /// Only a child process can be gone: an endpoint has no process behind it, and
    /// a request it refused, timed out on or answered with an error is the
    /// server's own answer, which a second session would ask again to no purpose.
    async fn is_gone(&mut self) -> bool {
        match self {
            Link::Stdio(transport) => transport.has_exited().await,
            Link::Http(_) => false,
        }
    }
}

impl McpManager {
    /// A manager over `servers`, keyed by the id each is known by.
    ///
    /// Building one never fails. A table that does not describe a way to reach its
    /// server — both `command` and `url`, neither, a `transport` that disagrees — is
    /// that server's [`ServerState::Error`], because one unreadable table must not
    /// cost a run the servers beside it, and a start-up that refused to begin would
    /// be exactly that.
    pub fn new(servers: BTreeMap<String, McpServerConfig>) -> Self {
        let mut slots = BTreeMap::new();
        for (id, config) in servers {
            let state = match config.transport(&id) {
                Ok(_) if config.is_enabled() => ServerState::Idle,
                Ok(_) => ServerState::Disabled,
                Err(error) => ServerState::Error {
                    message: short(&format!("{error:#}")),
                },
            };
            slots.insert(
                id,
                Slot {
                    config,
                    state,
                    tools: Vec::new(),
                    link: Mutex::new(None),
                },
            );
        }
        Self { slots }
    }

    /// A manager over the servers a config lists.
    pub fn from_config(config: &AivoraConfig) -> Self {
        Self::new(config.mcp.servers.clone())
    }

    /// Every server id, in the order the config lists them.
    pub fn server_ids(&self) -> Vec<&str> {
        self.slots.keys().map(String::as_str).collect()
    }

    /// What one server is doing, or `None` for an id the manager does not know.
    pub fn state(&self, id: &str) -> Option<&ServerState> {
        self.slots.get(id).map(|slot| &slot.state)
    }

    /// The tools one server advertised at its last `tools/list`.
    ///
    /// Empty for a server that is not connected: a disconnected server offers
    /// nothing, and stale tools would be calls to a process that is gone.
    pub fn tools_of(&self, id: &str) -> &[McpTool] {
        self.slots
            .get(id)
            .map(|slot| slot.tools.as_slice())
            .unwrap_or_default()
    }

    /// The tools of every connected server, in server-id order and then in the order
    /// each server listed them.
    pub fn tools(&self) -> Vec<McpTool> {
        self.slots
            .values()
            .filter(|slot| slot.state.is_connected())
            .flat_map(|slot| slot.tools.iter().cloned())
            .collect()
    }

    /// Connect every server that is configured switched on, one at a time, and
    /// answer how many connected.
    ///
    /// One at a time because each connection may start a process: a dozen launchers
    /// racing each other is a start-up that takes the same time and is much harder
    /// to read in a log. Whatever a server does — refuse, hang until its budget,
    /// print nonsense — is that server's state and nothing else's, which is why the
    /// answer is a count rather than a `Result`: a caller has no decision to make
    /// about a partial start-up, and the state of each server is the report.
    pub async fn connect_all(&mut self) -> usize {
        let ids: Vec<String> = self
            .slots
            .iter()
            .filter(|(_, slot)| !slot.state.is_disabled())
            .map(|(id, _)| id.clone())
            .collect();
        let mut connected = 0;
        for id in ids {
            if self.connect(&id).await.is_ok() {
                connected += 1;
            }
        }
        connected
    }

    /// Connect one server: handshake, `notifications/initialized`, then its tools.
    ///
    /// A failure leaves that server in [`ServerState::Error`] with a short message,
    /// closes whatever half-open link there was, and is returned to the caller so it
    /// can say what happened. Nothing else in the manager changes.
    pub async fn connect(&mut self, id: &str) -> Result<()> {
        match self.try_connect(id).await {
            Ok(()) => Ok(()),
            Err(error) => {
                if let Some(slot) = self.slots.get_mut(id) {
                    slot.tools.clear();
                    // A connection that was attempted is one somebody asked for:
                    // `enable` puts the slot live before it dials, and `connect_all`
                    // skips the slots that are off, so nothing reaches here for a
                    // server nobody switched on. That makes the failure this
                    // server's error whatever the file says — the alternative was
                    // reading the file's `enabled` back and reporting "switched
                    // off", which trades the reason for the state and leaves the
                    // reader with no idea why the switch they just threw did
                    // nothing.
                    slot.state = ServerState::Error {
                        message: short(&format!("{error:#}")),
                    };
                    if let Some(mut link) = slot.link.get_mut().take() {
                        link.shutdown().await;
                    }
                }
                Err(error)
            }
        }
    }

    async fn try_connect(&mut self, id: &str) -> Result<()> {
        let (transport, budget) = {
            let slot = self
                .slots
                .get(id)
                .ok_or_else(|| anyhow!("no mcp server {id:?} in the config"))?;
            if slot.state.is_disabled() {
                bail!("mcp server {id:?} is switched off; enable it before connecting");
            }
            (
                slot.config.transport(id)?,
                handshake_budget_of(&slot.config),
            )
        };

        // A reconnect replaces whatever was there: a second child on one name would
        // be a process nobody stops.
        {
            let slot = self.slots.get_mut(id).expect("the server was found above");
            if let Some(mut old) = slot.link.get_mut().take() {
                old.shutdown().await;
            }
            slot.tools.clear();
            slot.state = ServerState::Idle;
        }

        let (link, tools) = handshake(self, id, &transport, budget).await?;
        let slot = self.slots.get_mut(id).expect("the server was found above");
        slot.tools = tools;
        slot.state = ServerState::Connected;
        *slot.link.get_mut() = Some(link);
        Ok(())
    }

    /// List a connected server's tools again, and replace what it offered.
    ///
    /// A server that is not connected is connected first: the handshake is the only
    /// way to ask a server anything, so a refresh of a server that is not there is a
    /// connection with a different name.
    pub async fn refresh(&mut self, id: &str) -> Result<()> {
        if !self.state(id).is_some_and(ServerState::is_connected) {
            return self.connect(id).await;
        }
        let outcome = self.relist(id).await;
        if let Err(error) = &outcome {
            if let Some(slot) = self.slots.get_mut(id) {
                slot.tools.clear();
                slot.state = ServerState::Error {
                    message: short(&format!("{error:#}")),
                };
                if let Some(mut link) = slot.link.get_mut().take() {
                    link.shutdown().await;
                }
            }
        }
        outcome
    }

    async fn relist(&mut self, id: &str) -> Result<()> {
        let budget =
            handshake_budget_of(&self.slots.get(id).expect("checked by the caller").config);
        let tools = {
            let slot = self.slots.get_mut(id).expect("checked by the caller");
            let guard = slot.link.get_mut();
            let Some(link) = guard.as_mut() else {
                bail!("mcp server {id:?} is not connected");
            };
            list_tools(link, id, budget).await?
        };
        check_clashes(self, id, &tools)?;
        let slot = self.slots.get_mut(id).expect("checked by the caller");
        slot.tools = tools;
        slot.state = ServerState::Connected;
        Ok(())
    }

    /// Switch a server on for this session and connect it.
    ///
    /// The config file is not touched: [`aivora_config::set_mcp_server_enabled`] is
    /// what writes a switch down, so a session can turn a server on without changing
    /// the file the user reviewed.
    pub async fn enable(&mut self, id: &str) -> Result<()> {
        let Some(slot) = self.slots.get_mut(id) else {
            bail!("no mcp server {id:?} in the config");
        };
        slot.state = ServerState::Idle;
        self.connect(id).await
    }

    /// Switch a server off for this session: stop its process, forget its tools, and
    /// answer how the stop went.
    pub async fn disable(&mut self, id: &str) -> Shutdown {
        let Some(slot) = self.slots.get_mut(id) else {
            return Shutdown::Nothing;
        };
        slot.tools.clear();
        slot.state = ServerState::Disabled;
        match slot.link.get_mut().take() {
            Some(mut link) => link.shutdown().await,
            None => Shutdown::Nothing,
        }
    }

    /// Stop every server, as a session ending does.
    ///
    /// Sequential on purpose: each stop waits a short grace for one child, and the
    /// total is bounded by the number of servers rather than by the slowest one
    /// taken N times over.
    pub async fn shutdown_all(&mut self) {
        for slot in self.slots.values_mut() {
            slot.tools.clear();
            if let Some(mut link) = slot.link.get_mut().take() {
                link.shutdown().await;
            }
            if slot.config.is_enabled() {
                slot.state = ServerState::Idle;
            }
        }
    }

    /// Run one tool, named as [`McpManager::tools`] offered it.
    ///
    /// The answer is the text the tool produced, cut to
    /// [`MAX_TOOL_OUTPUT_BYTES`]. A tool that reported a failure — `isError` in its
    /// answer — is an error here, with its own text, so that a failed call reads as
    /// a failure rather than as a result that happens to be a sentence about one.
    ///
    /// The call goes through the transport of the server that offered the name, and
    /// a name no connected server offers is refused with the ones that exist: a
    /// model that guessed a name has to be able to pick a real one from the same
    /// answer.
    ///
    /// A failure here changes no state, with one exception: a stdio child that has
    /// ended is replaced, once, and the call is made again on the new child.
    ///
    /// The exception is the difference between a server that died and a server that
    /// said no. A child that exited leaves three pipes that nobody reads, so every
    /// call after it fails for the rest of the session while the manager goes on
    /// offering its tools; one reconnect is what a caller cannot do for itself,
    /// because it has no id and no config to connect with. A child that is still
    /// running is never replaced: its failure is the server's answer — a refused
    /// call, a budget that ran out — and a second child would kill the work in
    /// progress. The retry is one attempt and no more, so a server that dies on
    /// every call cannot become a loop here; a retry that fails too reports both
    /// failures, because the second one alone does not say what happened first.
    ///
    /// Two calls that failed on the same dead child may each open a connection
    /// before either takes the lock again. The later one keeps the link it opened and
    /// stops the one it replaced, so the cost of that race is a spare child that
    /// someone else's request would have used anyway — not two children left
    /// running.
    ///
    /// The advertised tool table is not rewritten by a repair: this method holds
    /// the manager by a shared reference, so a batch of calls can run beside other
    /// readers, and the table is what says which servers are available. A server
    /// that comes back offering a different set is [`Self::refresh`]'s problem, and
    /// a tool that the new connection no longer lists is refused here rather than
    /// sent to a server that would answer with its own confusion.
    pub async fn call(&self, qualified_name: &str, args: &Value) -> Result<String> {
        let Some((id, tool)) = self.lookup(qualified_name) else {
            bail!(
                "no connected MCP server offers {qualified_name:?}; the ones that do are: {}",
                self.offerable()
            );
        };
        let slot = self.slots.get(id).expect("the server was found by its id");
        let params = json!({"name": tool, "arguments": args});
        let budget = call_budget_of(&slot.config);

        // The first attempt, on the link the slot holds. What it failed with is
        // kept: the retry below has to be able to report both reasons.
        let first = {
            let mut guard = slot.link.lock().await;
            let Some(link) = guard.as_mut() else {
                bail!("mcp server {id:?} is not connected");
            };
            match link.request("tools/call", params.clone(), budget).await {
                Ok(answer) => return answer_text(id, tool, answer),
                Err(error) => {
                    // The context is added before the decision, so the failure this
                    // keeps can be quoted in full whichever way the call ends.
                    let error =
                        error.context(format!("mcp server {id:?}: tools/call {tool:?} failed"));
                    if !link.is_gone().await {
                        return Err(error);
                    }
                    error
                }
            }
        };

        let transport = slot
            .config
            .transport(id)
            .with_context(|| format!("mcp server {id:?}: cannot reconnect"))?;
        let (fresh, tools) =
            match handshake(self, id, &transport, handshake_budget_of(&slot.config)).await {
                Ok(opened) => opened,
                Err(rewire) => {
                    return Err(rewire.context(format!(
                        "mcp server {id:?}: could not reconnect after its process died; the \
                         call that failed reported: {first:#}"
                    )))
                }
            };
        if !tools
            .iter()
            .any(|offered| offered.qualified_name == qualified_name)
        {
            bail!(
                "mcp server {id:?} reconnected after its process died and no longer offers \
                 {qualified_name:?}; the call that failed reported: {first:#}"
            );
        }

        let mut guard = slot.link.lock().await;
        if let Some(mut dead) = guard.take() {
            dead.shutdown().await;
        }
        *guard = Some(fresh);
        let link = guard.as_mut().expect("the link was just put there");
        let answer = link
            .request("tools/call", params, budget)
            .await
            .with_context(|| {
                format!(
                    "mcp server {id:?}: tools/call {tool:?} failed again after one reconnect; \
                     the call that failed first reported: {first:#}"
                )
            })?;
        answer_text(id, tool, answer)
    }

    /// The server and the tool a qualified name belongs to.
    fn lookup(&self, qualified_name: &str) -> Option<(&str, &str)> {
        for (id, slot) in &self.slots {
            if !slot.state.is_connected() {
                continue;
            }
            if let Some(tool) = slot
                .tools
                .iter()
                .find(|tool| tool.qualified_name == qualified_name)
            {
                return Some((id.as_str(), tool.tool.as_str()));
            }
        }
        None
    }

    /// The qualified names a caller could have used, for a refusal that has to be
    /// actionable.
    fn offerable(&self) -> String {
        let tools = self.tools();
        let names: Vec<&str> = tools
            .iter()
            .map(|tool| tool.qualified_name.as_str())
            .collect();
        if names.is_empty() {
            "none (no server is connected)".to_string()
        } else {
            names.join(", ")
        }
    }
}

/// The budget one handshake request to this server gets.
///
/// `timeout_secs` wins over both built-in budgets: a user who states a number for
/// one server means it for the handshake and for a call, and two numbers in the file
/// where one would do is a config nobody should have to write.
fn handshake_budget_of(config: &McpServerConfig) -> Duration {
    config
        .timeout_secs
        .map(Duration::from_secs)
        .unwrap_or(HANDSHAKE_TIMEOUT)
}

/// The budget one `tools/call` to this server gets. See
/// [`handshake_budget_of`] for what `timeout_secs` does to it.
fn call_budget_of(config: &McpServerConfig) -> Duration {
    config
        .timeout_secs
        .map(Duration::from_secs)
        .unwrap_or(CALL_TIMEOUT)
}

/// Open the transport the shape of the table describes.
async fn open_link(id: &str, transport: &McpTransport) -> Result<Link> {
    match transport {
        McpTransport::Stdio { command, args, env } => Ok(Link::Stdio(Box::new(
            StdioTransport::spawn(id, command, args, env).await?,
        ))),
        McpTransport::Http {
            url,
            headers,
            bearer_token_env,
        } => Ok(Link::Http(Box::new(HttpTransport::new(
            id,
            url,
            headers,
            bearer_token_env,
        )?))),
    }
}

/// A fresh connection: open the transport, `initialize`,
/// `notifications/initialized`, then `tools/list`.
///
/// One function because there are two callers and one sequence between them —
/// [`McpManager::connect`], for a server being started, and [`McpManager::call`],
/// for a child process that died mid-session — and a reconnect that skipped a step
/// would be a server that answered the handshake and then refused every call. What
/// neither caller gets is a say in the order.
async fn handshake(
    manager: &McpManager,
    id: &str,
    transport: &McpTransport,
    budget: Duration,
) -> Result<(Link, Vec<McpTool>)> {
    let mut link = open_link(id, transport).await?;
    // The revision and the capabilities the server answers with are read and not
    // acted on: this client speaks the one revision it implements and calls tools,
    // and a server that has others simply never advertises the tools. Reading them
    // would only be to log a disagreement nobody can act on.
    link.request(
        "initialize",
        json!({
            "protocolVersion": protocol::PROTOCOL_VERSION,
            "capabilities": {"tools": {}},
            "clientInfo": {
                "name": protocol::CLIENT_NAME,
                "version": env!("CARGO_PKG_VERSION"),
            },
        }),
        budget,
    )
    .await
    .with_context(|| format!("mcp server {id:?}: initialize failed"))?;
    link.notify("notifications/initialized", json!({}), budget)
        .await
        .with_context(|| format!("mcp server {id:?}: notifications/initialized failed"))?;
    let tools = list_tools(&mut link, id, budget).await?;
    check_clashes(manager, id, &tools)?;
    Ok((link, tools))
}

/// `tools/list`, following `nextCursor` while the server hands one out.
async fn list_tools(link: &mut Link, id: &str, budget: Duration) -> Result<Vec<McpTool>> {
    let mut tools: Vec<McpTool> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_TOOL_PAGES {
        let params = match &cursor {
            Some(cursor) => json!({"cursor": cursor}),
            None => Value::Null,
        };
        let page = link
            .request("tools/list", params, budget)
            .await
            .with_context(|| format!("mcp server {id:?}: tools/list failed"))?;
        let listed = page
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for entry in listed {
            tools.push(tool_of(id, &entry)?);
        }
        cursor = page
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty())
            .map(str::to_string);
        if cursor.is_none() {
            return Ok(tools);
        }
    }
    bail!(
        "mcp server {id:?} was still handing out pages of tools after {MAX_TOOL_PAGES}, so \
         tools/list was stopped; a server that never stops paginating is a bug on its side"
    )
}

/// One entry of a `tools/list` answer.
///
/// A tool with no usable name is an error rather than a skip: it cannot be called,
/// so a server that sends one is broken, and quietly dropping it would leave the
/// model with a gap it cannot see.
fn tool_of(id: &str, entry: &Value) -> Result<McpTool> {
    let tool = entry
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("mcp server {id:?} advertised a tool with no name"))?;
    let qualified_name = qualify_tool_name(id, tool)
        .with_context(|| format!("mcp server {id:?} advertised the tool {tool:?}"))?;
    Ok(McpTool {
        server: id.to_string(),
        tool: tool.to_string(),
        qualified_name,
        description: entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        input_schema: entry
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object"})),
    })
}

/// Refuse a server whose tool names would shadow another's.
///
/// Two ids can normalise to one spelling — `"my srv"` and `"my_srv"` — and then two
/// servers offer the same qualified names, so a call would reach whichever was
/// listed first. The second server is refused and says so, which is the one answer
/// that does not silently lose a tool.
fn check_clashes(manager: &McpManager, id: &str, tools: &[McpTool]) -> Result<()> {
    for tool in tools {
        for (other_id, slot) in &manager.slots {
            if other_id == id || !slot.state.is_connected() {
                continue;
            }
            if slot
                .tools
                .iter()
                .any(|other| other.qualified_name == tool.qualified_name)
            {
                bail!(
                    "mcp server {id:?} offers {:?}, and server {other_id:?} already offers it: the \
                     two ids spell the same name once taken apart, so rename one of them",
                    tool.qualified_name
                );
            }
        }
    }
    Ok(())
}

/// The text of a `tools/call` answer, cut to the budget.
fn answer_text(id: &str, tool: &str, answer: Value) -> Result<String> {
    let failed = answer
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut parts: Vec<String> = Vec::new();
    let mut other = 0usize;
    for item in answer
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    parts.push(text.to_string());
                }
            }
            // An image, a recording, an embedded resource: the model cannot be shown
            // the bytes here, and saying how many there were is more use than
            // pretending the answer was empty.
            _ => other += 1,
        }
    }
    let mut text = parts.join("\n");
    if other > 0 {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!(
            "[{other} part(s) of the answer are not text and are not shown here]"
        ));
    }
    let text = bounded(&text);
    if failed {
        bail!("mcp tool {tool:?} on server {id:?} reported a failure: {text}");
    }
    if text.trim().is_empty() {
        return Ok(format!(
            "(mcp tool {tool:?} on server {id:?} answered with no text)"
        ));
    }
    Ok(text)
}

/// Cut `text` to [`MAX_TOOL_OUTPUT_BYTES`], and say that it was cut.
///
/// The head is kept: a tool's answer says what it found first and qualifies it
/// afterwards, and a model that reads the beginning can ask for the rest with a
/// narrower call. Whole lines are kept where they fit, so the cut does not land in
/// the middle of a record.
fn bounded(text: &str) -> String {
    if text.len() <= MAX_TOOL_OUTPUT_BYTES {
        return text.to_string();
    }
    let room = MAX_TOOL_OUTPUT_BYTES.saturating_sub(CUT_NOTICE_RESERVE);
    let mut kept = String::with_capacity(room);
    for line in text.split_inclusive('\n') {
        if kept.len() + line.len() > room {
            break;
        }
        kept.push_str(line);
    }
    if kept.is_empty() {
        // One line longer than the budget: cut it by characters, never inside one.
        kept = text
            .char_indices()
            .take_while(|(at, _)| *at <= room)
            .map(|(_, ch)| ch)
            .collect();
    }
    let notice = format!(
        "\n[truncated: the first {} of {} bytes of the answer are shown. Every tool here answers \
         in at most {MAX_TOOL_OUTPUT_BYTES} bytes; ask for less, or narrow the call.]",
        kept.len(),
        text.len()
    );
    kept.push_str(&notice);
    kept
}

/// One line of at most [`MAX_STATE_MESSAGE_CHARS`], for a state a panel shows in a
/// row and a caller writes to a log.
fn short(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= MAX_STATE_MESSAGE_CHARS {
        return one_line;
    }
    let cut: String = one_line.chars().take(MAX_STATE_MESSAGE_CHARS).collect();
    format!("{cut}...")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The budget is a ceiling, and what it drops is announced rather than lost
    /// silently: a model that cannot see the notice does not know to ask again.
    #[test]
    fn an_answer_longer_than_the_budget_is_cut_and_says_so() {
        let long = "x".repeat(40 * 1024);
        let cut = bounded(&long);
        assert!(cut.len() <= MAX_TOOL_OUTPUT_BYTES, "{}", cut.len());
        assert!(cut.contains("truncated"), "{cut}");
        assert!(cut.contains("40960"), "the whole size is named: {cut}");
        assert!(cut.starts_with("xxx"), "the head is kept");
    }

    /// An answer that fits is not touched, and no notice is added.
    #[test]
    fn an_answer_within_the_budget_is_left_alone() {
        let text = "a short answer\n";
        assert_eq!(bounded(text), text);
    }

    /// A single line longer than the whole budget is still cut inside one character,
    /// never between the bytes of one.
    #[test]
    fn one_line_longer_than_the_budget_is_cut_at_a_character_boundary() {
        let long = "ế".repeat(20 * 1024);
        let cut = bounded(&long);
        assert!(cut.len() <= MAX_TOOL_OUTPUT_BYTES, "{}", cut.len());
        assert!(cut.contains("truncated"), "the cut is announced");
        assert!(cut.starts_with('ế'), "the head is kept, whole");
    }

    /// A state message is one line and bounded, because it is shown in a row.
    #[test]
    fn a_state_message_is_one_short_line() {
        let message = short(&format!("{}\n\n{}", "a".repeat(400), "b".repeat(400)));
        assert!(!message.contains('\n'), "{message}");
        assert!(message.chars().count() <= MAX_STATE_MESSAGE_CHARS + 3);
        assert!(message.ends_with("..."));
    }

    /// A server switched on in this session and failing to connect is an error,
    /// even when the config file says it is off.
    ///
    /// The switch and the file are two different statements. Reading the file back
    /// after a failed connection reported "switched off" for a server the reader had
    /// just turned on, and threw away the one thing they can act on — why it did not
    /// connect. The program below does not exist, so the failure is immediate and
    /// the message is the same on every machine.
    #[tokio::test]
    async fn switching_on_a_server_that_cannot_connect_keeps_the_reason() {
        let mut servers = BTreeMap::new();
        servers.insert(
            "off".to_string(),
            McpServerConfig {
                enabled: Some(false),
                command: Some("aivora-mcp-no-such-program".to_string()),
                ..McpServerConfig::default()
            },
        );
        let mut manager = McpManager::new(servers);
        assert!(
            manager.state("off").is_some_and(ServerState::is_disabled),
            "the file says off, so the session starts with it off"
        );

        let outcome = manager.enable("off").await;

        assert!(outcome.is_err(), "the program is not there");
        let state = manager.state("off").expect("the slot is still there");
        assert!(
            state.error().is_some(),
            "the reason is kept, not replaced by the file: {state:?}"
        );
        assert!(!state.is_disabled(), "{state:?}");
        assert!(
            manager.tools_of("off").is_empty(),
            "a server that did not connect publishes nothing"
        );
    }
}
