use super::*;

pub(crate) async fn run_subcommand(args: &Args, command: &Command) -> Result<u8> {
    match command {
        Command::Version => {
            println!("{}", VERSION);
            Ok(0)
        }
        Command::Update { check } => {
            // `aivora update` speaks the language the config file asks for: the
            // file is read here, once, and nothing below looks at it again.
            let cwd = resolve_cwd(args)?;
            let cfg = AivoraConfig::load_from(&cwd).unwrap_or_default();
            run_update(*check, lang_of(&cfg)).await
        }
        Command::Config => {
            let cwd = resolve_cwd(args)?;
            let existing = config_candidates(&cwd).into_iter().find(|p| p.is_file());
            println!(
                "config: {}{}",
                existing.as_ref().unwrap_or(&config_path()).display(),
                if existing.is_some() {
                    ""
                } else {
                    " (not created yet)"
                }
            );
            println!("agent dir: {}", agent_dir().display());
            println!("sessions: {}", sessions_path().display());
            println!(
                "state dir: {}",
                aivora_config::workspace_state_dir(&cwd).display()
            );
            println!("events: {}", aivora_config::events_path(&cwd).display());
            println!("audit log: {}", audit_log_path(&cwd).display());
            for dir in skill_dirs(&cwd) {
                println!("skills: {}", dir.display());
            }
            for dir in hook_dirs(&cwd) {
                println!("hooks: {}", dir.display());
            }
            Ok(0)
        }
        Command::Session {
            command: SessionCommand::List { all, json },
        } => {
            let cwd = resolve_cwd(args)?;
            // Listing must not create the database as a side effect.
            let rows = if sessions_path().is_file() {
                let store = SessionStore::open(&sessions_path())?;
                list_sessions(
                    &store,
                    if *all { None } else { Some(&cwd) },
                    if *all { 1000 } else { 100 },
                )?
            } else {
                Vec::new()
            };
            if *json {
                let array: Vec<serde_json::Value> = rows
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "id": r.id,
                            "title": r.title,
                            "cwd": r.cwd,
                            "model": r.model,
                            "created_at": r.created_at,
                            "updated_at": r.updated_at,
                            "message_count": r.message_count,
                            "last_turn_state": r.last_turn_state.as_str(),
                        })
                    })
                    .collect();
                println!("{}", serde_json::Value::Array(array));
            } else if rows.is_empty() {
                println!(
                    "no sessions{}",
                    if *all {
                        String::new()
                    } else {
                        format!(" in {} (try --all)", cwd.display())
                    }
                );
            } else {
                println!("{:<24} {:<12} {:<40} cwd", "id", "updated", "title");
                for row in &rows {
                    println!(
                        "{:<24} {:<12} {:<40} {}",
                        row.id,
                        row.updated_at,
                        row.display_title(),
                        row.cwd
                    );
                }
            }
            Ok(0)
        }
        // The wizard as a command: the same five steps the first interactive run
        // offers by itself, asked for by name — to change an endpoint, or to
        // configure a machine whose first run was given its flags instead. It
        // reads a keyboard, so it is refused before the first question wherever
        // there is none.
        Command::Setup => {
            let cwd = resolve_cwd(args)?;
            let cfg = AivoraConfig::load_from(&cwd).map_err(|e| exit_error(2, format!("{e:#}")))?;
            // The refusals speak the language the machine already chose: a run
            // that never asked has not chosen one, and reads English.
            check_terminal(
                args.print.is_some(),
                std::io::stdin().is_terminal(),
                std::io::stdout().is_terminal(),
                lang_of(&cfg),
            )?;
            run_wizard(&cfg, &Endpoints).await?;
            Ok(0)
        }
        // The way out: the only command that takes something away. What it may
        // touch is named before it is touched, `--yes` answers its one question,
        // and `--purge` is the only thing that reaches the config and the
        // sessions — an uninstall that quietly took a user's history with it
        // would be the one mistake this command cannot make good.
        Command::Uninstall { purge, yes } => {
            let cwd = resolve_cwd(args)?;
            let cfg = AivoraConfig::load_from(&cwd).unwrap_or_default();
            run_uninstall(args, *purge, *yes, lang_of(&cfg))
        }
    }
}
