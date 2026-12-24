use super::*;

/// Per-turn tallies gathered from protocol events, for the print-mode
/// result object and the empty-response rule.
/// Answers one gate ask. Runs on a blocking thread, so it may read
/// stdin or wait on a UI reply without stalling the turn.
pub(crate) type Approver = Arc<dyn Fn(&str, &str) -> ApprovalOutcome + Send + Sync>;

/// Build the gate in its native mode API: session mode, workspace
/// root, config rules, and whether anybody can answer an ask
/// (interactive, or print mode with --yes). With no approver, an
/// ask becomes a deny whose reason names what would allow it.
///
/// `tool_call` hooks are wired separately through the agent's
/// pre-tool hook point (see `make_pre_tool_hook`), so they also
/// fire for calls the gate allows outright.
pub(crate) fn build_gate(
    mode: PermissionMode,
    yes: bool,
    interactive: bool,
    cwd: &Path,
    cfg: &AivoraConfig,
) -> Result<Gate> {
    let mut gate = Gate::default();
    gate.set_mode(mode.to_gate());
    // The gate resolves paths against the session cwd, never the process
    // cwd, so a resumed session in another directory is judged correctly.
    gate.set_cwd(cwd.to_path_buf());
    gate.set_workspace_root(Some(workspace_root(cwd)));
    gate.set_approver_available(interactive || yes);
    gate.add_rule_map(&cfg.permissions.rules)
        .map_err(|e| exit_error(2, format!("config permissions.rules: {e}")))?;
    Ok(gate)
}

/// Where gate decisions are appended as JSONL, one record per tool call.
///
/// It sits beside this workspace's events, in the state directory and out of the
/// repository: a decision record names the tool, its arguments and the reason, so
/// it is Aivora's own account of the session rather than the project's content.
/// `aivora_config` owns the rule; this function is only the call the binary makes.
pub(crate) fn audit_log_path(cwd: &Path) -> PathBuf {
    aivora_config::audit_log_path(cwd)
}

/// The `tool_call` hooks as the agent's pre-tool hook: runs for
/// every validated call, after the blocklist/deny rules and
/// before grants/mode/approver. A hook block vetoes the call; a
/// hook allow is only "no objection". appendContext is queued
/// for the next user turn.
pub(crate) fn make_pre_tool_hook(
    hooks: Vec<Hook>,
    session: String,
    cwd: PathBuf,
    pending_hook_context: Arc<Mutex<Vec<String>>>,
) -> impl FnMut(&str, &serde_json::Value, &std::sync::atomic::AtomicBool) -> PreToolVerdict {
    move |tool: &str,
          arguments: &serde_json::Value,
          cancel: &std::sync::atomic::AtomicBool|
          -> PreToolVerdict {
        let event = serde_json::json!({
            "event": "tool_call",
            "tool": tool,
            "arguments": arguments,
            "session_id": session,
            "project_dir": cwd.to_string_lossy(),
        });
        let outcome = run_hooks_cancellable(
            &hooks,
            HookEventKind::ToolCall,
            &event,
            &session,
            &cwd,
            Some(cancel),
        );
        for warning in &outcome.warnings {
            eprintln!("warning: {warning}");
        }
        for context in outcome.append_context {
            eprintln!("hook context: {context}");
            pending_hook_context.lock().unwrap().push(context);
        }
        match outcome.blocked {
            Some(reason) => {
                eprintln!("hook: {tool} blocked: {reason}");
                PreToolVerdict::Block(reason)
            }
            None => PreToolVerdict::Allow,
        }
    }
}

/// The approval callback handed to the agent; the gate calls it
/// only for ask verdicts. Read-only/plan modes refuse, `--yes`
/// approves, otherwise the user is prompted y/N/a. `a` becomes a
/// session grant for the tool's group in the agent. (`tool_call`
/// hooks already ran earlier, in the pre-tool hook point.)
/// The terminal approver: a gate ask is printed and answered on stdin.
/// It runs on a blocking thread, so the turn keeps running — and stays
/// cancellable — while the prompt is on screen.
pub(crate) fn stdin_approver() -> Approver {
    Arc::new(|tool: &str, arguments: &str| {
        eprint!("gate: allow {tool} {arguments} ? [y/N/a=always] ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return ApprovalOutcome::Deny;
        }
        match line.trim().to_lowercase().as_str() {
            "y" | "yes" => ApprovalOutcome::Once,
            "a" | "always" => ApprovalOutcome::Always,
            _ => ApprovalOutcome::Deny,
        }
    })
}
