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
use aivora_mcp::{McpManager, McpTool};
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
}
