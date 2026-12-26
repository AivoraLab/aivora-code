//! aivora binary: REPL by default, `--print` for scripts.
//! Surfaces only render protocol events; the turn engine lives in
//! aivora-agent. The CLI surface — flags and subcommands, print-mode output
//! contract, permission-mode mapping onto the gate, wiring context files /
//! skills / hooks into a turn — is one module per responsibility; this file
//! declares them and holds `main`.

use aivora_agent::{Agent, PreToolVerdict, ToolExecutionMode};
use aivora_backend::{AgentBackend, BackendError, TurnOutcome};
use aivora_config::{
    add_profile, agent_dir, config_candidates, config_path, discover_skills,
    format_skills_for_prompt_for, hook_dirs, legacy_events_path, load_context_files, load_hooks,
    load_prompt_files, parse_context_window, remove_profile, run_hooks_cancellable, sessions_path,
    set_context_window, set_model, set_reasoning_effort, set_skill_enabled, skill_dirs, skill_rows,
    update_profile, workspace_state_dir, AivoraConfig, Hook, HookEventKind, ModelEntry,
    ProviderProfile, Skill, SkillRow, DEFAULT_PROFILE_ID,
};
use aivora_gate::{Gate, GrantSet, Mode as GateMode};
use aivora_protocol::{
    ApprovalOutcome, Envelope, Event, PrintResult, PromptRequest, ResultUsage, StopReason,
};
use aivora_provider::{Message, OpenAiCompatibleProvider};
use aivora_runtime::{
    InProcessBackend, LeaseOutcome, Recorder, SessionInfo, SessionStore, TurnState, WindowFacts,
};
use aivora_telemetry::TelemetrySink;
use aivora_tui::{model_panel, skills_panel, Lang};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};

mod update;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use std::str::FromStr;

mod cli;
mod gate;
mod host;
mod lang;
mod mcp;
mod mcp_cmd;
mod model_cmd;
mod page;
mod prompt;
mod release;
mod repl;
mod report;
mod session;
mod settings_cmd;
mod setup;
mod skills_cmd;
mod slash;
mod subcommand;
mod turn;
mod uninstall;
mod wiring;

use cli::*;
use gate::*;
use host::*;
use lang::*;
use mcp::*;
use mcp_cmd::*;
use model_cmd::*;
use page::*;
use prompt::*;
use release::*;
use repl::*;
use report::*;
use session::*;
use settings_cmd::*;
use setup::*;
use skills_cmd::*;
use slash::*;
use subcommand::*;
use turn::*;
use uninstall::*;
use wiring::*;

#[cfg(test)]
mod tests;

#[tokio::main]
async fn main() -> ExitCode {
    // The console reads what the app writes in the page it was left in, and a
    // Windows console is born in a legacy one: every box-drawing glyph and every
    // Vietnamese letter would arrive as mojibake. Claimed before the first byte
    // goes out and held until the process ends — print mode and the line REPL
    // write the same characters the full screen does, so this is not the TUI's
    // business alone.
    let _utf8 = aivora_tui::Utf8Console::claim();
    // A binary this app replaced for itself is renamed aside as `<exe>.old`, and
    // the rename is the only way to write over something Windows is running.
    // This is the first moment the old image is not: the process that held it has
    // exited, so the file can go.
    if let Ok(exe) = std::env::current_exe() {
        update::cleanup_old(&exe);
    }
    // Started before the flags are parsed, because `--debug` is one of them.
    let mut trace = StartupTrace::new();
    let args = Args::parse();
    trace.enabled = args.debug;
    trace.lap("flags parsed");
    // Print-mode contract for usage-class failures (bad config,
    // missing endpoint/model/key, ...): json/stream-json still get
    // exactly one result object on stdout (stop `error`,
    // exit_code 2); text mode gets the message on stderr. Either
    // way the process exits 2.
    let print_format = if args.print.is_some() {
        Some(args.output_format.unwrap_or(OutputFormat::Text))
    } else {
        None
    };
    // The MCP servers this process starts are children of it, and the handle is
    // built here so they are stopped here too: a run can end on any of the
    // surfaces below, and a server left running after the exit code is a process
    // nobody owns. Nothing is created until the config names a server.
    let mcp = McpRuntime::new();
    let outcome = run(args, &mut trace, &mcp).await;
    // The run is over: nothing it started may outlive it. A command that
    // outlived its `shell` timeout is a whole process group, and the session
    // that started it is the only one who knows it is there. This runs on the
    // way out of every surface — print, repl, tui, a subcommand — and before the
    // exit code is reported, so a wedged job cannot hold the process open. The
    // MCP servers are the same kind of thing: stopped before the exit code, and
    // after the run that used them.
    mcp.shutdown().await;
    aivora_tools::stop_all_jobs();
    match outcome {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            if let Some(x) = e.downcast_ref::<ExitError>() {
                match print_format {
                    Some(OutputFormat::Json | OutputFormat::StreamJson) if x.code == 2 => {
                        let result = PrintResult::usage_error("", x.message.clone());
                        println!("{}", result.to_json());
                    }
                    _ => {
                        if !x.message.is_empty() {
                            eprintln!("error: {}", x.message);
                        }
                    }
                }
                ExitCode::from(x.code)
            } else {
                eprintln!("error: {e:#}");
                ExitCode::from(1)
            }
        }
    }
}
