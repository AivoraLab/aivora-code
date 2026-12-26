//! The MCP servers of one process, and the tools they advertise.
//!
//! A server is a child process or an endpoint this workspace did not write, so
//! two things are true of it that are not true of the built-in tools: it has to
//! be started before a run can use it, and it has to be stopped when the process
//! ends or its children outlive the session that started them. Both moments
//! belong to the process rather than to a turn, which is why this lives here and
//! not in the turn loop: [`McpRuntime`] is built in `main`, started once the
//! config is read, handed to every backend the process drives, and asked to stop
//! on the way out.
//!
//! Nothing here decides anything about a call: the tools are offered to the
//! agent through `aivora_tools::ExtraTools`, and every call they receive has
//! already been through the permission gate like any other. A server's failure
//! is a warning line and a server that is not connected — never a failed
//! start-up, because a run with no MCP tools is a run, and a run that refused to
//! begin because one server was misconfigured is not.

use super::*;
use aivora_mcp::{McpManager, McpTool, ServerState};
use aivora_tools::ExtraTools;
use std::pin::Pin;

/// The servers of this process.
///
/// Cheap to clone — one `Arc` — because both ends need it: the run, which starts
/// the servers and plugs their tools into every backend it opens, and `main`,
/// which stops them once the run is over. Ownership is shared rather than passed
/// so neither of them has to hand the manager back.
#[derive(Clone)]
pub(crate) struct McpRuntime {
    servers: Arc<Servers>,
}

/// The manager, once a config with at least one server has started it.
///
/// A process whose config lists no server never builds one, so the common case
/// pays for an `Arc` and a lock over `None` and nothing else.
struct Servers {
    started: std::sync::RwLock<Option<Arc<McpTools>>>,
}

impl McpRuntime {
    /// A process with no MCP server yet. Starting it is [`McpRuntime::start`].
    pub(crate) fn new() -> Self {
        Self {
            servers: Arc::new(Servers {
                started: std::sync::RwLock::new(None),
            }),
        }
    }

    /// Start every server the config lists, and answer how many connected.
    ///
    /// Nothing happens at all when the config names no server: no manager, no
    /// table, no start-up time. A server that fails is a warning of one line —
    /// its own scrubbed message, which carries no token — and the servers beside
    /// it keep their place, so one misconfigured table costs the run that table
    /// rather than the run.
    pub(crate) async fn start(&self, cfg: &AivoraConfig) -> usize {
        if cfg.mcp_servers().is_empty() {
            return 0;
        }
        let mut manager = McpManager::from_config(cfg);
        let connected = manager.connect_all().await;
        for id in manager.server_ids() {
            if let Some(reason) = manager.state(id).and_then(|state| state.error()) {
                eprintln!("warning: mcp server {id}: {reason}");
            }
        }
        let tools = Arc::new(McpTools::new(manager));
        // The guard is taken for the store and nothing else: the connection above
        // is awaited with no lock held, so a reader is never queued behind a
        // handshake.
        *self.servers.started.write().unwrap() = Some(tools);
        connected
    }

    /// The tools to offer a session, or `None` when this process has no servers.
    ///
    /// The value is the tool surface, not the servers: a backend holds it for as
    /// long as the session lives, and everything that needs the manager itself
    /// stays here.
    pub(crate) fn extra(&self) -> Option<Arc<dyn ExtraTools>> {
        let started = self.servers.started.read().unwrap();
        started
            .as_ref()
            .map(|tools| tools.clone() as Arc<dyn ExtraTools>)
    }

    /// The state of every configured server, for the `/mcp` panel and the `/mcp`
    /// listing.
    ///
    /// A process with no manager answers an empty list rather than failing: a config
    /// that names no server has no state to report, and the caller draws the config's
    /// own rows instead of pretending a server is there.
    pub(crate) async fn statuses(&self) -> Vec<McpStatus> {
        // The guard is taken for the read and dropped before the await: a reader is
        // never queued behind a handshake.
        let started = { self.servers.started.read().unwrap().clone() };
        match started {
            Some(tools) => tools.statuses().await,
            None => Vec::new(),
        }
    }

    /// Connect `id`, or stop it and forget the tools it offered: what one row's
    /// `Space` asks for.
    ///
    /// Both halves are awaited here rather than in the surface, which is what keeps
    /// the dock painting while a server is spawned or killed — a handshake is a
    /// process start and several round trips, and none of it belongs on the thread
    /// that draws.
    pub(crate) async fn set_enabled(&self, id: &str, on: bool, lang: Lang) -> anyhow::Result<()> {
        let started = { self.servers.started.read().unwrap().clone() };
        let Some(tools) = started else {
            anyhow::bail!(lang::mcp::no_servers_declared(lang))
        };
        tools.switch(id, on).await
    }

    /// List `id`'s tools again, connecting it first if it is not connected: the
    /// dock's `r`.
    ///
    /// A refresh and a connection are the same request to a server that is not
    /// there, which is why the answer is one `Result`: either the server now reports
    /// its tools, or its state is `error` with the reason the caller prints.
    pub(crate) async fn reload(&self, id: &str, lang: Lang) -> anyhow::Result<()> {
        let started = { self.servers.started.read().unwrap().clone() };
        let Some(tools) = started else {
            anyhow::bail!(lang::mcp::no_servers_declared(lang))
        };
        tools.reload(id).await
    }

    /// Stop every server. Called once, on the way out of the process.
    ///
    /// This is what keeps a server that was started from being a child nobody
    /// stops: a stdio server reads end-of-file and exits, and one that does not
    /// is killed, so nothing this process started is left running behind it.
    pub(crate) async fn shutdown(&self) {
        let started = self.servers.started.read().unwrap().clone();
        if let Some(tools) = started {
            tools.shutdown().await;
        }
    }
}

/// One server as the panel and the listing describe it: the id its table is keyed
/// under, the state the manager last saw, and the tools it offers right now.
///
/// The tools travel as the names a call has to use, because the two readers of this
/// value both want names: the panel lists them on its second row, and the listing
/// counts them. The schemas stay with the manager, where the request that sends them
/// reads them.
pub(crate) struct McpStatus {
    pub(crate) id: String,
    pub(crate) state: ServerState,
    pub(crate) tools: Vec<String>,
}

/// The tools the connected servers offer, as a tool surface.
///
/// One manager behind a lock, and one table in front of it. The table is what
/// every request reads — the definitions offered to the model and the names the
/// agent checks before accepting a call — and it is read without an await, which
/// is why it is not the manager itself: an MCP call holds the manager's lock for
/// as long as the server takes to answer, and a request for the schema must not
/// wait for that.
///
/// The table is written in the two places that change the servers and nowhere
/// else: it is taken when they are started, and emptied when they are stopped.
/// Anything that connects, refreshes or disables a server later has to replace it
/// in the same breath, or a request would advertise a tool the manager no longer
/// offers.
pub(crate) struct McpTools {
    manager: tokio::sync::Mutex<McpManager>,
    /// The table as the manager last reported it: taken when the servers start,
    /// emptied when they stop, read on every request.
    table: std::sync::RwLock<Vec<McpTool>>,
}

impl McpTools {
    fn new(manager: McpManager) -> Self {
        Self {
            table: std::sync::RwLock::new(manager.tools()),
            manager: tokio::sync::Mutex::new(manager),
        }
    }

    /// Stop every server, and forget the tools: a stopped server offers nothing,
    /// and a definition a request still advertised would be a call to a process
    /// that is gone.
    async fn shutdown(&self) {
        self.manager.lock().await.shutdown_all().await;
        self.table.write().unwrap().clear();
    }
}

impl McpTools {
    /// What every configured server is doing, in the manager's own order.
    async fn statuses(&self) -> Vec<McpStatus> {
        let manager = self.manager.lock().await;
        manager
            .server_ids()
            .into_iter()
            .map(|id| McpStatus {
                id: id.to_string(),
                state: manager.state(id).cloned().unwrap_or(ServerState::Idle),
                tools: manager
                    .tools_of(id)
                    .iter()
                    .map(|tool| tool.tool.clone())
                    .collect(),
            })
            .collect()
    }

    /// Copy the manager's table into the one every request reads.
    ///
    /// Called in the same breath as anything that can move a server's tools: a
    /// request that advertised a tool the manager no longer offers would be a call to
    /// a process that is not there, and one that kept quiet about a tool it does
    /// offer is a model that cannot reach it.
    fn sync_table(&self, manager: &McpManager) {
        *self.table.write().unwrap() = manager.tools();
    }

    /// One server's switch, carried out on the manager and reported to the table.
    ///
    /// The manager is locked for the length of the change, which is what a connect
    /// takes anyway; the table is written under that lock rather than after it, so no
    /// request can read a half-switched surface.
    async fn switch(&self, id: &str, on: bool) -> anyhow::Result<()> {
        let mut manager = self.manager.lock().await;
        let outcome = if on {
            manager.enable(id).await
        } else {
            // A stop has nothing to refuse: the server is stopped or it was not
            // running, and either way the row is now off.
            manager.disable(id).await;
            Ok(())
        };
        self.sync_table(&manager);
        outcome
    }

    /// One server's tools listed again, and the table told.
    async fn reload(&self, id: &str) -> anyhow::Result<()> {
        let mut manager = self.manager.lock().await;
        let outcome = manager.refresh(id).await;
        self.sync_table(&manager);
        outcome
    }
}

impl ExtraTools for McpTools {
    /// What the servers listed, in the shape the built-in tools use.
    fn definitions(&self) -> Vec<serde_json::Value> {
        self.table
            .read()
            .unwrap()
            .iter()
            .map(McpTool::definition)
            .collect()
    }

    fn names(&self) -> Vec<String> {
        self.table
            .read()
            .unwrap()
            .iter()
            .map(|tool| tool.qualified_name.clone())
            .collect()
    }

    /// One call, by the qualified name it was offered under.
    ///
    /// The manager is locked for the length of the call: a batch of MCP calls
    /// runs one at a time, which is what a server takes anyway — two calls would
    /// interleave on one pipe or one session — and the lock is what keeps a
    /// request for the schema from waiting behind it, because that reads the
    /// table instead.
    fn call<'a>(
        &'a self,
        name: &'a str,
        args: &'a serde_json::Value,
    ) -> Pin<Box<dyn std::future::Future<Output = anyhow::Result<String>> + Send + 'a>> {
        Box::pin(async move {
            let manager = self.manager.lock().await;
            manager.call(name, args).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aivora_config::McpServerConfig;

    /// One config with the servers a test wants, by id.
    fn config_with(servers: &[(&str, McpServerConfig)]) -> AivoraConfig {
        let mut cfg = AivoraConfig::default();
        for (id, table) in servers {
            cfg.mcp.servers.insert((*id).to_string(), table.clone());
        }
        cfg
    }

    /// A config that names no server pays nothing and offers nothing: no manager
    /// is built, and the session keeps exactly the built-in surface.
    #[tokio::test]
    async fn a_config_with_no_server_offers_nothing() {
        let runtime = McpRuntime::new();
        assert!(runtime.extra().is_none());
        assert_eq!(runtime.start(&AivoraConfig::default()).await, 0);
        assert!(runtime.extra().is_none(), "nothing was built");
        runtime.shutdown().await;
    }

    /// A server that fails is a warning and a server that is not connected. The
    /// process still has a manager, the other servers still have their states,
    /// and nothing here panics or refuses to start.
    #[tokio::test]
    async fn a_server_that_fails_does_not_stop_the_start_up() {
        let runtime = McpRuntime::new();
        let cfg = config_with(&[
            // A table that names neither a program nor an endpoint: refused by
            // the config's own shape, before anything is spawned.
            ("broken-table", McpServerConfig::default()),
            // A program that is not installed: the spawn itself fails.
            (
                "no-such-program",
                McpServerConfig {
                    command: Some("aivora-mcp-stand-in-that-is-not-installed".to_string()),
                    ..McpServerConfig::default()
                },
            ),
            // Switched off in the file: never started at all.
            (
                "off",
                McpServerConfig {
                    enabled: Some(false),
                    command: Some("aivora-mcp-stand-in-that-is-not-installed".to_string()),
                    ..McpServerConfig::default()
                },
            ),
        ]);

        assert_eq!(runtime.start(&cfg).await, 0, "none of them connected");
        let tools = runtime
            .extra()
            .expect("a config that names a server has a surface");
        assert!(tools.names().is_empty(), "a failed server offers no tool");
        assert!(
            tools.definitions().is_empty(),
            "and advertises no definition"
        );
        // Stopping a process that never started is a no-op, not an error.
        runtime.shutdown().await;
        let after = runtime.extra().expect("the surface is still there");
        assert!(after.names().is_empty());
    }

    /// Starting twice keeps one manager per process, which is the shape the run
    /// relies on: the handle the backend holds and the handle `main` stops are
    /// the same servers.
    #[tokio::test]
    async fn the_handle_the_backend_holds_is_the_one_that_is_stopped() {
        let runtime = McpRuntime::new();
        let cfg = config_with(&[("broken-table", McpServerConfig::default())]);
        let started = runtime.clone();
        assert_eq!(runtime.start(&cfg).await, 0);
        let from_backend = started.extra();
        assert!(from_backend.is_some(), "the clone sees the same servers");
        runtime.shutdown().await;
        let after = from_backend.expect("the surface outlives the stop");
        assert!(
            after.names().is_empty(),
            "a stopped server offers no tool to the session that still holds it"
        );
    }

    /// A switch moves one server and nothing else: the state the panel lists is the
    /// manager's own, and the table every request reads is the one the manager
    /// reports after the change.
    #[tokio::test]
    async fn a_switch_moves_one_server_and_the_table_follows() {
        let runtime = McpRuntime::new();
        // A program that is not installed, and a table that says nothing about its
        // switch: on, so the start-up attempts it and fails.
        let cfg = config_with(&[(
            "broken",
            McpServerConfig {
                command: Some("aivora-mcp-stand-in-that-is-not-installed".to_string()),
                ..McpServerConfig::default()
            },
        )]);
        assert_eq!(runtime.start(&cfg).await, 0);
        let statuses = runtime.statuses().await;
        assert_eq!(statuses.len(), 1, "one server, one row");
        assert_eq!(statuses[0].id, "broken");
        assert!(
            matches!(statuses[0].state, ServerState::Error { .. }),
            "{:?}",
            statuses[0].state
        );
        assert!(statuses[0].tools.is_empty(), "a failed server offers none");

        let tools = runtime
            .extra()
            .expect("a config with a server has a surface");

        // Switched off: the state is the switch's, and the table every request reads
        // offers nothing the server had.
        assert!(runtime.set_enabled("broken", false, Lang::En).await.is_ok());
        let statuses = runtime.statuses().await;
        assert!(
            matches!(statuses[0].state, ServerState::Disabled),
            "{:?}",
            statuses[0].state
        );
        assert!(tools.names().is_empty(), "a stopped server offers no tool");
        assert!(tools.definitions().is_empty());

        // A reload of a server that is switched off is refused with the reason, not
        // silenced: the dock prints it.
        let error = runtime
            .reload("broken", Lang::En)
            .await
            .expect_err("switched off");
        assert!(format!("{error:#}").contains("switched off"), "{error:#}");

        // Switched on again: the connection is attempted, and what it says becomes
        // the state a reader sees. The program is still not installed, so it fails —
        // with a message, and still with nothing offered to the model.
        assert!(runtime.set_enabled("broken", true, Lang::En).await.is_err());
        let statuses = runtime.statuses().await;
        assert!(
            matches!(statuses[0].state, ServerState::Error { .. }),
            "{:?}",
            statuses[0].state
        );
        assert!(tools.names().is_empty());

        // An id no config names is refused by the manager's own word rather than
        // silently ignored.
        assert!(runtime.set_enabled("nope", true, Lang::En).await.is_err());
        runtime.shutdown().await;
    }
}
