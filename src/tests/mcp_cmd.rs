use super::*;
use aivora_config::McpServerConfig;
use aivora_mcp::ServerState;

/// The table the panel was just sent, skipping whatever else came first.
fn servers_sent(
    event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>,
) -> Vec<aivora_tui::mcp_panel::Server> {
    loop {
        match event_rx.try_recv().expect("the panel is sent its rows") {
            aivora_tui::UiEvent::Mcp { servers } => return servers,
            _ => continue,
        }
    }
}

/// The one line the binary says back, after the table that goes with it.
fn note_sent(event_rx: &std::sync::mpsc::Receiver<aivora_tui::UiEvent>) -> Option<String> {
    loop {
        match event_rx.try_recv().expect("the panel is sent its note") {
            aivora_tui::UiEvent::McpApplied { note } => return note,
            _ => continue,
        }
    }
}

/// A config naming the servers a test wants, in the id order the panel draws.
fn config_with(servers: &[(&str, McpServerConfig)]) -> AivoraConfig {
    let mut cfg = AivoraConfig::default();
    for (id, table) in servers {
        cfg.mcp.servers.insert((*id).to_string(), table.clone());
    }
    cfg
}

/// A table that runs a program, which is what a stdio server looks like.
fn stdio(command: &str, args: &[&str]) -> McpServerConfig {
    McpServerConfig {
        command: Some(command.to_string()),
        args: args.iter().map(|arg| (*arg).to_string()).collect(),
        ..McpServerConfig::default()
    }
}

/// A table that reaches an endpoint, which is what an HTTP server looks like.
fn http(url: &str) -> McpServerConfig {
    McpServerConfig {
        url: Some(url.to_string()),
        ..McpServerConfig::default()
    }
}

/// A config on disk with two servers in it, and the setup that reads it: the
/// directory is the process's own, so the write a save makes lands there and nowhere
/// else.
fn written_setup(dir: &Path) -> SessionSetup {
    std::fs::write(
        dir.join("aivora.toml"),
        "model = \"m1\"\n\n\
         [mcp.servers.docs]\n\
         url = \"https://example.test/mcp\"\n\n\
         [mcp.servers.local]\n\
         command = \"node\"\n\
         args = [\"server.js\"]\n",
    )
    .expect("a config");
    let mut setup = page_setup(dir);
    setup.cfg = AivoraConfig::load_from(dir).expect("the config parses");
    setup
}

/// One `[mcp.servers.<id>]` table as the file holds it: the only key these tests
/// read is the switch, and its absence means on.
fn enabled_in_file(dir: &Path, id: &str) -> bool {
    let cfg = AivoraConfig::load_from(dir).expect("the config still parses");
    cfg.mcp_server(id)
        .unwrap_or_else(|| panic!("{id} is still in the file"))
        .is_enabled()
}

/// Every configured server becomes one row: the id, how it is reached in the word and
/// the line the preview shows, the state the manager last saw, and the tools it
/// offers — and a server the runtime never started reads the file's own word.
#[test]
fn a_configured_server_becomes_the_row_the_panel_draws() {
    let cfg = config_with(&[
        ("docs", http("https://example.test/mcp")),
        ("local", stdio("node", &["server.js", "--stdio"])),
        (
            "off",
            McpServerConfig {
                enabled: Some(false),
                ..stdio("node", &["other.js"])
            },
        ),
    ]);
    let statuses = vec![
        McpStatus {
            id: "docs".to_string(),
            state: ServerState::Connected,
            tools: vec!["search".to_string(), "read".to_string()],
        },
        McpStatus {
            id: "local".to_string(),
            state: ServerState::Error {
                message: "initialize failed: no such program".to_string(),
            },
            tools: Vec::new(),
        },
        McpStatus {
            id: "off".to_string(),
            state: ServerState::Disabled,
            tools: Vec::new(),
        },
    ];

    let rows = server_rows(&cfg, &statuses);
    assert_eq!(rows.len(), 3, "one row per table");
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        ["docs", "local", "off"],
        "the BTreeMap's order, which is how the panel lists them"
    );
    assert_eq!(rows[0].transport, "http");
    assert_eq!(rows[0].target, "https://example.test/mcp");
    assert_eq!(rows[0].state, aivora_tui::mcp_panel::State::Connected);
    assert_eq!(rows[0].tools, ["search", "read"], "the tools it offers");
    assert_eq!(rows[1].transport, "stdio");
    assert_eq!(
        rows[1].target, "node server.js --stdio",
        "how a stdio server is reached is its command and its arguments"
    );
    assert_eq!(
        rows[1].state,
        aivora_tui::mcp_panel::State::Error("initialize failed: no such program".to_string()),
        "the transport's own reason reaches the row"
    );
    assert!(
        rows[1].state.is_on(),
        "a server that failed is still switched on"
    );
    assert_eq!(rows[2].state, aivora_tui::mcp_panel::State::Disabled);
    assert!(!rows[2].state.is_on());

    // A process that built no manager — one whose config was read but no server
    // started — reads the file's own switch rather than inventing a state.
    let rows = server_rows(&cfg, &[]);
    assert_eq!(rows[0].state, aivora_tui::mcp_panel::State::Idle);
    assert_eq!(rows[2].state, aivora_tui::mcp_panel::State::Disabled);
}

/// `/mcp` on a surface that prints: one row per server, the mark, the transport and
/// the state — and the one line a config with no server answers with.
#[test]
fn the_listing_carries_the_mark_the_name_and_the_state() {
    let cfg = config_with(&[
        ("docs", http("https://example.test/mcp")),
        (
            "off",
            McpServerConfig {
                enabled: Some(false),
                ..stdio("node", &[])
            },
        ),
    ]);
    let statuses = vec![McpStatus {
        id: "docs".to_string(),
        state: ServerState::Connected,
        tools: vec!["search".to_string(), "read".to_string(), "list".to_string()],
    }];

    let listing = mcp_listing(&cfg, &statuses);
    let lines: Vec<&str> = listing.lines().collect();
    assert_eq!(lines.len(), 2, "{listing}");
    assert_eq!(
        lines[0], "● docs  http  connected · 3 tools",
        "the mark, the id, the transport and the state"
    );
    assert_eq!(lines[1], "○ off  stdio  disabled");
    assert_eq!(
        mcp_listing(&AivoraConfig::default(), &[]),
        "no MCP server configured"
    );
}

/// `/mcp` reaches a handler on both surfaces, and the REPL's answer is a listing of
/// the servers this process configured.
#[test]
fn the_mcp_command_has_a_handler_on_both_surfaces() {
    let command = aivora_tui::commands::COMMANDS
        .iter()
        .find(|command| command.name == "mcp")
        .expect("/mcp is advertised");
    assert_eq!(command.usage(), "/mcp", "it takes no argument");
    assert!(REPL_COMMANDS.contains(&"mcp"), "the REPL has no arm");
    assert!(TUI_COMMANDS.contains(&"mcp"), "the TUI has no arm");
    assert!(aivora_tui::commands::help(Lang::En).contains("/mcp"));

    // The listing is the REPL's whole answer, so it has to carry every server.
    let cfg = config_with(&[("docs", http("https://example.test/mcp"))]);
    assert!(mcp_listing(&cfg, &[]).contains("docs"));
}

/// `Enter` with no turn running writes the whole table down: each row through the
/// atomic edit the config crate offers, the file read back afterwards, and a second
/// save of the same table leaves the bytes of the file alone.
#[tokio::test]
async fn a_save_writes_the_file_and_a_second_save_rewrites_nothing() {
    let dir = TempDir::new("mcp-save");
    let mut setup = written_setup(&dir.0);
    let path = dir.0.join("aivora.toml");
    let backend = prompt_backend(&dir.0, "no server yet");
    let (tx, rx) = std::sync::mpsc::channel();
    let switches = vec![("docs".to_string(), false), ("local".to_string(), true)];

    answer_mcp(
        &tx,
        &mut setup,
        &backend,
        false,
        aivora_tui::UiRequest::SaveMcp {
            switches: switches.clone(),
        },
    )
    .await;

    assert!(!enabled_in_file(&dir.0, "docs"), "docs: tắt was written");
    assert!(enabled_in_file(&dir.0, "local"), "local: bật");
    assert!(
        setup
            .cfg
            .mcp_server("docs")
            .is_some_and(|row| !row.is_enabled()),
        "the config in memory is the file's own again"
    );
    let rows = servers_sent(&rx);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, "docs");
    assert!(
        !rows[0].state.is_on(),
        "the row the panel draws follows the file: {rows:?}"
    );
    let note = note_sent(&rx).expect("a save says where it went");
    assert!(note.starts_with("saved into "), "{note}");
    assert!(note.contains("aivora.toml"), "{note}");
    assert!(
        setup.pending_mcp.is_empty(),
        "nothing was left queued behind an idle session"
    );

    // The same table again: every key is already the value asked for, so the crate
    // leaves the file alone and its bytes do not move.
    let before = std::fs::read_to_string(&path).expect("read");
    answer_mcp(
        &tx,
        &mut setup,
        &backend,
        false,
        aivora_tui::UiRequest::SaveMcp { switches },
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a second save of the same table rewrote the file"
    );
    assert!(
        note_sent(&rx).is_some_and(|note| note.starts_with("saved into ")),
        "and it still says what it did"
    );
}

/// `Enter` while a turn runs queues the write instead of making it: the file does not
/// move, the switches wait on the setup, and the moment the turn ends the same
/// function the loop calls writes them.
#[tokio::test]
async fn a_save_while_a_turn_runs_waits_and_lands_when_the_turn_ends() {
    let dir = TempDir::new("mcp-queued");
    let mut setup = written_setup(&dir.0);
    let path = dir.0.join("aivora.toml");
    let before = std::fs::read_to_string(&path).expect("read");
    let backend = prompt_backend(&dir.0, "a turn is running");
    let (tx, rx) = std::sync::mpsc::channel();

    answer_mcp(
        &tx,
        &mut setup,
        &backend,
        true,
        aivora_tui::UiRequest::SaveMcp {
            switches: vec![("docs".to_string(), false)],
        },
    )
    .await;

    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a save under a running turn wrote the file anyway"
    );
    assert_eq!(
        setup.pending_mcp,
        vec![("docs".to_string(), false)],
        "the switch waits where the prompt waits"
    );
    // The panel is still sent the table, so the dock redraws with the row as the
    // reader left it — switched off, and not yet written.
    assert_eq!(servers_sent(&rx).len(), 2);
    let note = note_sent(&rx).expect("a queued save says so");
    assert!(note.contains("servers queued"), "{note}");
    assert!(note.contains("when the turn is done"), "{note}");

    // The turn ends, and the loop calls this before the queue's next line opens a
    // turn: the file is written now, and nothing is left waiting.
    flush_pending_mcp(&tx, &mut setup, &backend).await;
    assert!(
        !enabled_in_file(&dir.0, "docs"),
        "the queued switch never reached the file"
    );
    assert!(setup.pending_mcp.is_empty(), "and it is not kept twice");
    assert!(
        note_sent(&rx).is_some_and(|note| note.starts_with("saved into ")),
        "the turn's end is answered in one line"
    );

    // Nothing queued is nothing to do: a flush on an idle setup says nothing at all.
    flush_pending_mcp(&tx, &mut setup, &backend).await;
    assert!(
        rx.try_recv().is_err(),
        "a flush with nothing waiting invented an answer"
    );
}

/// A switch is the session's: the server is connected or stopped at once, the config
/// file is not touched, and the agent is handed the surface that follows — which is
/// what keeps a model from seeing a tool whose server was just switched off.
#[tokio::test]
async fn a_switch_moves_the_session_and_hands_the_agent_its_tools() {
    let dir = TempDir::new("mcp-switch");
    let mut setup = written_setup(&dir.0);
    let path = dir.0.join("aivora.toml");
    let before = std::fs::read_to_string(&path).expect("read");
    let backend = prompt_backend(&dir.0, "no server yet");
    let (tx, rx) = std::sync::mpsc::channel();
    assert!(!backend.has_extra_tools(), "a fresh session has none");

    // A process with no manager has nothing to switch, and says so rather than
    // pretending the row moved.
    answer_mcp(
        &tx,
        &mut setup,
        &backend,
        false,
        aivora_tui::UiRequest::SetMcp {
            id: "docs".to_string(),
            on: true,
        },
    )
    .await;
    assert_eq!(servers_sent(&rx).len(), 2, "the table still goes back");
    let note = note_sent(&rx).expect("a refused switch says why");
    assert!(note.contains("docs"), "{note}");
    assert!(note.contains("could not turn docs on"), "{note}");

    // With a manager — one that names a server, so it is built — the switch is
    // carried out on the runtime and the surface is registered with the agent. The
    // program is not installed, so the connect fails and the row says why.
    let runtime = McpRuntime::new();
    let running = config_with(&[
        ("docs", http("https://example.test/mcp")),
        ("local", stdio("node", &["server.js"])),
    ]);
    // Starting it attempts both connections; neither endpoint answers, which is the
    // point: the states are real, and the tools are none.
    assert_eq!(runtime.start(&running).await, 0);
    setup.mcp = runtime;
    assert!(
        backend.set_extra_tools(setup.mcp.extra()),
        "nothing is running, so the agent takes the surface"
    );
    assert!(backend.has_extra_tools());

    answer_mcp(
        &tx,
        &mut setup,
        &backend,
        false,
        aivora_tui::UiRequest::SetMcp {
            id: "local".to_string(),
            on: false,
        },
    )
    .await;
    let rows = servers_sent(&rx);
    let note = note_sent(&rx).expect("a switch says what it did");
    assert!(note.contains("local"), "{note}");
    assert!(note.contains("off"), "{note}");
    assert!(
        note.contains("this session only"),
        "the file was not part of it: {note}"
    );
    assert!(
        !setup.pending_extra_tools,
        "the surface was taken at once, not queued"
    );
    let local = rows
        .iter()
        .find(|row| row.id == "local")
        .expect("the row is still listed");
    assert_eq!(local.state, aivora_tui::mcp_panel::State::Disabled);
    assert!(local.tools.is_empty(), "a stopped server offers no tool");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        before,
        "a session switch wrote the config file"
    );
    // The surface the agent holds is the table after the switch, and nothing from
    // the server that was just stopped is on it.
    let tools = setup.mcp.extra().expect("the surface is still there");
    assert!(
        tools.names().iter().all(|name| !name.contains("local")),
        "a stopped server's tools stayed on the surface: {:?}",
        tools.names()
    );

    // A reload of a stopped server is refused with the reason the dock prints.
    answer_mcp(
        &tx,
        &mut setup,
        &backend,
        false,
        aivora_tui::UiRequest::ReloadMcp {
            id: "local".to_string(),
        },
    )
    .await;
    let note = note_sent(&rx).expect("`r` answers either way");
    assert!(note.contains("could not reload local"), "{note}");
    assert!(note.contains("switched off"), "{note}");
}

/// The surface a turn could not take goes in when the turn ends: the flag the panel's
/// answer left behind is what `flush_pending_mcp` reads, before the next turn opens.
#[tokio::test]
async fn the_surface_a_turn_refused_is_handed_over_when_it_ends() {
    let dir = TempDir::new("mcp-surface");
    let setup_dir = dir.0.clone();
    let mut setup = written_setup(&setup_dir);
    let backend = prompt_backend(&setup_dir, "a turn is running");
    // The runtime the real run builds: the config this directory holds, so the rows
    // the panel draws and the states the runtime reports are about the same servers.
    let runtime = McpRuntime::new();
    assert_eq!(runtime.start(&setup.cfg).await, 0);
    setup.mcp = runtime;
    let (tx, rx) = std::sync::mpsc::channel();

    // What `with_surface` leaves behind when `set_extra_tools` refuses: a turn owns
    // the agent, so the surface waits for the turn to end.
    setup.pending_extra_tools = true;
    assert!(!backend.has_extra_tools());

    flush_pending_mcp(&tx, &mut setup, &backend).await;
    assert!(
        backend.has_extra_tools(),
        "the surface never reached the agent"
    );
    assert!(
        !setup.pending_extra_tools,
        "a surface that landed must not be queued again"
    );
    // The panel is told, with no line to print: nothing was written, and a note
    // about a switch nobody made would be noise.
    assert_eq!(servers_sent(&rx).len(), 2, "the two the file names");
    assert_eq!(note_sent(&rx), None);

    flush_pending_mcp(&tx, &mut setup, &backend).await;
    assert!(rx.try_recv().is_err(), "a second flush invented an answer");
}
