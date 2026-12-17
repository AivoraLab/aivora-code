//! aivora binary: REPL by default, `--print` for scripts.
//! Surfaces only render protocol events; the loop lives in aivora-agent.

use anyhow::Result;
use aivora_agent::Agent;
use aivora_config::{aivora_home, load_agents_md, AivoraConfig};
use aivora_protocol::{Envelope, Event};
use aivora_provider::{Message, OpenAiCompatibleProvider};
use aivora_runtime::SessionStore;
use aivora_telemetry::TelemetrySink;
use clap::{Parser, ValueEnum};
use std::io::{BufRead, Write};
use std::path::PathBuf;

#[derive(Clone, Debug, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
    StreamJson,
}

#[derive(Parser, Debug)]
#[command(name = "aivora", version = "0.3.0")]
struct Args {
    /// OpenAI-compatible base URL. Env: AIVORA_BASE_URL
    #[arg(long, env = "AIVORA_BASE_URL")]
    base_url: Option<String>,
    /// API key. Env: AIVORA_API_KEY
    #[arg(long, env = "AIVORA_API_KEY")]
    api_key: Option<String>,
    /// Model id on that provider.
    #[arg(long)]
    model: Option<String>,
    /// Run one turn and exit.
    #[arg(long)]
    print: Option<String>,
    #[arg(long, value_enum, default_value = "text")]
    output_format: OutputFormat,
    /// Approve every gate Ask without prompting. Throwaway dirs only.
    #[arg(long)]
    yes: bool,
    /// Resume a previous session id.
    #[arg(long)]
    resume: Option<String>,
}

struct Recorder {
    session: String,
    seq: u64,
    store: SessionStore,
    telemetry: Option<TelemetrySink>,
    stream_json: bool,
}

impl Recorder {
    fn record(&mut self, event: Event) {
        let envelope = Envelope::new(&self.session, self.seq, event);
        self.seq += 1;
        let json = envelope.to_json();
        let _ = self.store.append_event(&self.session, envelope.seq, &json);
        if let Some(t) = &self.telemetry {
            let _ = t.record(&envelope);
        }
        if self.stream_json {
            println!("{}", json);
        }
    }
}

fn system_prompt(cwd: &PathBuf) -> String {
    let mut prompt = "You are Aivora Code, a coding agent. Use tools to read and edit files. \
        Answer in the user's language."
        .to_string();
    let agents_md = load_agents_md(&cwd.to_string_lossy());
    if !agents_md.trim().is_empty() {
        prompt.push_str("\n\nProject instructions (AGENTS.md):\n");
        prompt.push_str(&agents_md);
    }
    prompt
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let cfg = AivoraConfig::load()?;

    let base_url = args
        .base_url
        .clone()
        .or_else(|| cfg.provider.as_ref().map(|p| p.base_url.clone()))
        .ok_or_else(|| anyhow::anyhow!("missing --base-url / AIVORA_BASE_URL / config provider"))?;
    let api_key = match &args.api_key {
        Some(k) => k.clone(),
        None => cfg.api_key()?,
    };
    let model = args
        .model
        .clone()
        .or_else(|| cfg.provider.as_ref().map(|p| p.model.clone()))
        .unwrap_or_else(|| "deepseek-v4-1-flash".to_string());

    let cwd = std::env::current_dir()?;
    let store = SessionStore::open(&aivora_home().join("sessions.db"))?;
    let session = args.resume.clone().unwrap_or_else(|| {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("s{}", secs)
    });
    store.create_session(&session, &cwd.to_string_lossy())?;
    let seq = store.next_seq(&session)?;
    let telemetry = TelemetrySink::open(&cwd).ok();

    let mut history: Vec<Message> = Vec::new();
    if args.resume.is_some() {
        for line in store.load_messages(&session)? {
            if let Ok(m) = serde_json::from_str::<Message>(&line) {
                history.push(m);
            }
        }
    }
    if history.is_empty() {
        history.push(Message::system(&system_prompt(&cwd)));
    }

    let provider = OpenAiCompatibleProvider::new(&base_url, &api_key, &model);
    let mut agent = Agent::new(provider, cfg.max_rounds);
    let mut recorder = Recorder {
        session: session.clone(),
        seq,
        store,
        telemetry,
        stream_json: matches!(args.output_format, OutputFormat::StreamJson),
    };
    let yes = args.yes;
    let interactive = args.print.is_none();

    let mut approve = move |tool: &str, arguments: &serde_json::Value| -> bool {
        if yes {
            return true;
        }
        if !interactive {
            eprintln!("gate: {} denied (print mode without --yes)", tool);
            return false;
        }
        eprint!("gate: allow {} {} ? [y/N] ", tool, arguments);
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return false;
        }
        matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
    };

    if let Some(prompt) = &args.print {
        let text = {
            let mut emit = |event: Event| recorder.record(event);
            agent.run_turn(&mut history, prompt, &mut emit, &mut approve).await?
        };
        save_history(&recorder, &history);
        match args.output_format {
            OutputFormat::Text => println!("{}", text),
            OutputFormat::Json | OutputFormat::StreamJson => {
                println!(
                    "{}",
                    serde_json::json!({
                        "type": "result", "session": session,
                        "stop": "end_turn", "text": text
                    })
                );
            }
        }
        return Ok(());
    }

    println!("aivora-code 0.3.0 — model: {} — session: {}", model, session);
    println!("Type a task, or 'exit' to quit. Write/edit/bash ask first.");
    let stdin = std::io::stdin();
    loop {
        print!("> ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if stdin.lock().read_line(&mut line)? == 0 {
            break;
        }
        let input = line.trim();
        if input.is_empty() {
            continue;
        }
        if input == "exit" || input == "quit" {
            break;
        }
        let result = {
            let mut emit = |event: Event| recorder.record(event);
            agent.run_turn(&mut history, input, &mut emit, &mut approve).await
        };
        match result {
            Ok(out) => println!("\n{}\n", out),
            Err(e) => eprintln!("error: {:#}", e),
        }
        save_history(&recorder, &history);
    }
    Ok(())
}

fn save_history(recorder: &Recorder, history: &[Message]) {
    let lines: Vec<String> = history
        .iter()
        .filter_map(|m| serde_json::to_string(m).ok())
        .collect();
    let _ = recorder.store.replace_messages(&recorder.session, &lines);
}
