//! `/mcp`: the servers this process started, as the dock draws them and as both
//! surfaces answer the command.
//!
//! The panel draws and asks; the config file, the servers and the tool surface the
//! agent is offered are all here. Three verbs, one per question the dock can put:
//!
//! - a switch (`Space`, a click on a mark) is the session's, and it happens at
//!   once — the server is connected, or stopped and its tools taken off the
//!   surface. The file is not touched, so a reader can try a server off for one
//!   session and leave the config they reviewed alone;
//! - `Enter` writes the whole table down through the atomic edit the config crate
//!   offers, and applies whatever the session had not taken yet. While a turn runs
//!   it waits instead: that turn already sent its request with the tool surface it
//!   started with, and the prompt a skill switch could not deliver waits in the same
//!   place for the same reason;
//! - `r` lists one server's tools again, connecting it first if it was not there.
//!
//! Every answer ends the same way — the table goes back, then the one line about
//! what happened — because a keypress that changes nothing visible reads as a bug.
//! The surface the agent is handed is re-registered on every change, and a refusal
//! is remembered rather than dropped: a model must never be shown a tool whose
//! server was just switched off.

use super::*;
use aivora_mcp::ServerState;

/// The rows the `/mcp` panel draws and the `/mcp` listing prints.
///
/// The config is the list and the manager is the state: every `[mcp.servers.<id>]`
/// table gets a row, in the id order the `BTreeMap` gives, and the row's state comes
/// from whatever the runtime reports for that id. A server the runtime has no state
/// for was never started — a process whose config lists servers but built no manager,
/// which is what a surface other than a run sees — and the row then says what the
/// file says: on, with no connection.
pub(crate) fn server_rows(
    cfg: &AivoraConfig,
    statuses: &[McpStatus],
) -> Vec<aivora_tui::mcp_panel::Server> {
    cfg.mcp_servers()
        .into_iter()
        .map(|entry| {
            let (transport, target) = match entry.transport() {
                Ok(aivora_config::McpTransport::Stdio { command, args, .. }) => {
                    ("stdio".to_string(), stdio_target(&command, &args))
                }
                Ok(aivora_config::McpTransport::Http { url, .. }) => ("http".to_string(), url),
                // A table the loader refuses never reaches a panel — the config would
                // not have loaded — but a row that says why is better than a row that
                // invented a command for it.
                Err(error) => ("?".to_string(), format!("{error:#}")),
            };
            let found = statuses.iter().find(|row| row.id == entry.id);
            let state = match found.map(|row| &row.state) {
                Some(ServerState::Connected) => aivora_tui::mcp_panel::State::Connected,
                Some(ServerState::Disabled) => aivora_tui::mcp_panel::State::Disabled,
                Some(ServerState::Error { message }) => {
                    aivora_tui::mcp_panel::State::Error(message.clone())
                }
                Some(ServerState::Idle) => aivora_tui::mcp_panel::State::Idle,
                None if entry.is_enabled() => aivora_tui::mcp_panel::State::Idle,
                None => aivora_tui::mcp_panel::State::Disabled,
            };
            aivora_tui::mcp_panel::Server {
                id: entry.id,
                transport,
                target,
                state,
                tools: found.map(|row| row.tools.clone()).unwrap_or_default(),
            }
        })
        .collect()
}

/// How a stdio server is reached, in the one line the panel's preview has room for:
/// the program and the arguments that say which server it runs.
fn stdio_target(command: &str, args: &[String]) -> String {
    let mut line = command.to_string();
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line
}

/// Answer one of the `/mcp` panel's questions.
///
/// `busy` is whether a turn holds the agent right now. It is the loop's own answer
/// rather than something guessed here: `Enter` is the one verb that cannot land under
/// a running turn, and the loop is the only place that knows whether one is running.
pub(crate) async fn answer_mcp(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    busy: bool,
    request: aivora_tui::UiRequest,
) {
    let mut note: Option<String> = None;
    // The language the dock was drawn in, read from the config this setup carries:
    // `/lang` writes the file and updates this copy, so a note cannot arrive in the
    // language the dock is no longer speaking.
    let lang = lang_of(&setup.cfg);
    match request {
        // The table itself, asked for when the dock opens.
        aivora_tui::UiRequest::Mcp => {}
        aivora_tui::UiRequest::SetMcp { id, on } => {
            let spoken = lang::mcp_cmd::word(lang, on);
            let line = match setup.mcp.set_enabled(&id, on, lang).await {
                Ok(()) => lang::mcp_cmd::switched(lang)
                    .replace("{id}", &id)
                    .replace("{word}", spoken),
                Err(error) => lang::mcp_cmd::switch_refused(lang)
                    .replace("{id}", &id)
                    .replace("{word}", spoken)
                    .replace("{error}", &format!("{error:#}")),
            };
            // The surface moved, so the agent is told — now, or when the turn that
            // owns it ends.
            note = Some(with_surface(setup, backend, line));
        }
        aivora_tui::UiRequest::SaveMcp { switches } => {
            if busy {
                // A turn holds the agent: the write waits with it. Claiming a save
                // that has not happened would be worse than saying nothing, so the
                // note names the wait.
                let waiting = switches.len();
                setup.pending_mcp = switches;
                note = Some(lang::mcp_cmd::queued(lang).replace("{waiting}", &waiting.to_string()));
            } else {
                note = save_mcp(setup, backend, &switches).await;
            }
        }
        aivora_tui::UiRequest::ReloadMcp { id } => {
            let line = match setup.mcp.reload(&id, lang).await {
                Ok(()) => lang::mcp_cmd::reloaded(lang).replace("{id}", &id),
                Err(error) => lang::mcp_cmd::reload_refused(lang)
                    .replace("{id}", &id)
                    .replace("{error}", &format!("{error:#}")),
            };
            note = Some(with_surface(setup, backend, line));
        }
        // Every other question belongs to another dock, and the loop routes it there:
        // this arm is the type system's, not the caller's.
        _ => return,
    }
    send_mcp(event_tx, setup).await;
    let _ = event_tx.send(aivora_tui::UiEvent::McpApplied { note });
}

/// Write every switch down and make it so: what `Enter` asks for while no turn runs.
///
/// One call per server, through the atomic edit the config crate offers. A file that
/// fails on one row keeps the rows already written, which is the order a reader works
/// in, and a value the file already holds costs no rewrite: the crate leaves a key
/// that is already the state asked for alone, comments and all.
async fn save_mcp(
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
    switches: &[(String, bool)],
) -> Option<String> {
    let path = panel_config_path(&setup.cfg);
    let lang = lang_of(&setup.cfg);
    let mut refused: Option<String> = None;
    for (id, on) in switches {
        if let Err(error) = aivora_config::set_mcp_server_enabled(&path, id, *on) {
            refused = Some(
                lang::mcp_cmd::write_refused(lang)
                    .replace("{id}", id)
                    .replace("{error}", &format!("{error:#}")),
            );
        }
    }
    // The file has the last word now, so this process reads it back: the rows the
    // panel draws next are the file's own, and a `save` that only wrote its own copy
    // would leave the two disagreeing until the next start.
    if let Some(why) = reload_config(setup) {
        return Some(why);
    }
    let applied = apply_switches(setup, switches).await;
    // A row that could not be written is the news the reader needs, even when the
    // session took the switch: the file and the session now disagree, and only this
    // line can say so.
    let line = match (refused, applied) {
        (Some(why), _) => why,
        (None, Some(why)) => why,
        (None, None) => lang::mcp_cmd::saved(lang).replace("{path}", &path.display().to_string()),
    };
    Some(with_surface(setup, backend, line))
}

/// Make the session match `switches`, connecting or stopping only the servers that
/// are not already where the switch says.
///
/// The panel's rows are the session's own states, so a save normally applies nothing:
/// this is what makes `Enter` mean the same thing after something outside the dock
/// moved a server — a reload, a handshake that failed while the reader was looking at
/// another row — and what keeps it idempotent, so going round again never costs a
/// second handshake.
async fn apply_switches(setup: &SessionSetup, switches: &[(String, bool)]) -> Option<String> {
    let statuses = setup.mcp.statuses().await;
    let mut refused: Option<String> = None;
    for (id, on) in switches {
        let now = statuses
            .iter()
            .find(|row| &row.id == id)
            .map(|row| &row.state);
        let Some(now) = now else {
            // A server the runtime does not know is one it never started: there is
            // nothing to connect, and the file is already written.
            continue;
        };
        let is_on = !matches!(now, ServerState::Disabled);
        if is_on == *on {
            continue;
        }
        if let Err(error) = setup.mcp.set_enabled(id, *on, lang_of(&setup.cfg)).await {
            let spoken = lang::mcp_cmd::word(lang_of(&setup.cfg), *on);
            refused = Some(
                lang::mcp_cmd::switch_write_refused(lang_of(&setup.cfg))
                    .replace("{id}", id)
                    .replace("{word}", spoken)
                    .replace("{error}", &format!("{error:#}")),
            );
        }
    }
    refused
}

/// Hand the agent the surface the servers now offer, and say in one breath whether it
/// had to wait.
///
/// `set_extra_tools` refuses while a turn owns the agent, exactly as
/// `set_system_prompt` does: the turn already sent its request advertising the tools
/// it started with. The wait is remembered on the setup and made good when that turn
/// ends, which is the turn before the request the reader's switch was meant to reach.
fn with_surface(setup: &mut SessionSetup, backend: &InProcessBackend, line: String) -> String {
    if apply_surface(setup, backend) {
        return line;
    }
    lang::mcp_cmd::tools_applied(lang_of(&setup.cfg)).replace("{line}", &line)
}

/// Re-register the tool surface, and answer whether the session took it.
fn apply_surface(setup: &mut SessionSetup, backend: &InProcessBackend) -> bool {
    let took = backend.set_extra_tools(setup.mcp.extra());
    // A surface the turn refused is remembered here, which is what the flush at the
    // end of that turn reads.
    setup.pending_extra_tools = !took;
    took
}

/// Hand the session the table it could not take while a turn was running.
///
/// The same moment `flush_pending_prompt` waits for, and for the same reason: the
/// turn that owns the agent is the one the switch has to wait out, and the turn that
/// comes after it is the one the switch was meant to reach. A save still refused here
/// is kept for the turn after, not dropped — the answer to the panel already said the
/// switches were taken.
pub(crate) async fn flush_pending_mcp(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    setup: &mut SessionSetup,
    backend: &InProcessBackend,
) {
    let switches = std::mem::take(&mut setup.pending_mcp);
    let surface = std::mem::take(&mut setup.pending_extra_tools);
    if switches.is_empty() && !surface {
        return;
    }
    let mut note = None;
    if !switches.is_empty() {
        note = save_mcp(setup, backend, &switches).await;
    }
    if surface && !apply_surface(setup, backend) {
        // Still refused, so it waits for the turn after this one.
        setup.pending_extra_tools = true;
    }
    send_mcp(event_tx, setup).await;
    let _ = event_tx.send(aivora_tui::UiEvent::McpApplied { note });
}

/// Send the panel the table it draws: the config's rows, with the state each server
/// is really in and the tools each one offers.
async fn send_mcp(event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>, setup: &SessionSetup) {
    let statuses = setup.mcp.statuses().await;
    let _ = event_tx.send(aivora_tui::UiEvent::Mcp {
        servers: server_rows(&setup.cfg, &statuses),
    });
}

/// `/mcp` on a surface that prints rather than draws: one row per configured server,
/// the `●`/`○` this listing shares with the skills one, how the server is reached and
/// what it is doing.
///
/// The panel draws a table; a listing is read by scripts as much as by people, so its
/// words do not change here — the id, the transport and the state, in that order.
pub(crate) fn mcp_listing(cfg: &AivoraConfig, statuses: &[McpStatus]) -> String {
    let rows = server_rows(cfg, statuses);
    if rows.is_empty() {
        return "no MCP server configured".to_string();
    }
    rows.iter()
        .map(|row| {
            format!(
                "{} {}  {}  {}",
                if row.state.is_on() { "●" } else { "○" },
                row.id,
                row.transport,
                row.state.label(row.tools.len())
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
