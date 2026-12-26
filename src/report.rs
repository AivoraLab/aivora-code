use super::*;

/// Report a finished turn on the surface: the cancellation, the failure, or the
/// answer when it never streamed.
pub(crate) fn report_turn(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
    stats: &Arc<Mutex<TurnStats>>,
    finished: Result<
        (Result<TurnOutcome, aivora_backend::BackendError>, String),
        tokio::task::JoinError,
    >,
) {
    let (outcome, final_text) = match finished {
        Ok(pair) => pair,
        Err(join) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Line(format!(
                "error: turn task failed: {join}"
            )));
            return;
        }
    };
    match outcome {
        Ok(TurnOutcome::Cancelled) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Line("cancelled".into()));
        }
        Ok(TurnOutcome::Failed(info)) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Line(format!(
                "error: {}",
                info.message
            )));
        }
        Ok(_) => {
            if !stats.lock().unwrap().streamed_text && !final_text.trim().is_empty() {
                let _ = event_tx.send(aivora_tui::UiEvent::Assistant(final_text));
            }
        }
        Err(e) => {
            let _ = event_tx.send(aivora_tui::UiEvent::Line(format!("error: {e}")));
        }
    }
}

/// Put what only a finished turn knows into the store: the tokens the provider
/// reported for it, and the branch the session's directory is on now.
///
/// The store cannot work either out by itself. Usage arrives on the turn's
/// event stream and nowhere else, and a branch is read from the directory, which
/// the store never touches. Both are written before the surface hears that the
/// turn ended, so a Sessions page that lists in answer to that news shows the
/// turn it just watched.
///
/// Nothing here is estimated: a turn whose provider never reported usage leaves
/// the session's totals as they were, because a stored `0` means "the provider
/// said zero" and a session running for free is not what silence means.
///
/// `notice` is where a refusal goes, because this runs for every surface: the
/// TUI has a page to put a line on, and the REPL and a one-shot run have only
/// stderr. The numbers are written one way either way, so a session driven
/// without the TUI is not the one session the store knows nothing about.
pub(crate) fn record_turn_end(
    notice: &dyn Fn(String),
    store: &Arc<Mutex<SessionStore>>,
    session: &str,
    stats: &Arc<Mutex<TurnStats>>,
) {
    let (input, output, reported) = {
        let stats = stats.lock().unwrap();
        (
            stats.input_tokens,
            stats.output_tokens,
            stats.usage_reported,
        )
    };
    // The store is locked for the writes and for reading `cwd`, then let go
    // before git runs: a session's totals must not wait on another process, and
    // the turn that just ended is already joined, so nothing else wants it.
    let cwd = {
        let store = store.lock().unwrap();
        if reported {
            if let Err(error) = store.add_tokens(session, input, output) {
                notice(
                    lang::report::tokens_failed(lang())
                        .replace("{session}", session)
                        .replace("{error}", &format!("{error:#}")),
                );
            }
        }
        store
            .session_info(session)
            .ok()
            .flatten()
            .map(|info| info.cwd)
    };
    let Some(cwd) = cwd else { return };
    // A directory outside a repository has no branch, and recording nothing
    // would wipe the branch the session ran on when it was one, so only a
    // repository is written from; a detached HEAD writes `None`, which is the
    // honest answer for a checkout that is on no branch.
    if !in_git_work_tree(&cwd) {
        return;
    }
    let branch = working_branch(&cwd);
    if let Err(error) = store.lock().unwrap().set_branch(session, branch.as_deref()) {
        notice(
            lang::report::branch_failed(lang())
                .replace("{session}", session)
                .replace("{error}", &format!("{error:#}")),
        );
    }
}

/// The language these two lines speak.
///
/// This module is the one place in the binary that writes a sentence without a
/// surface to ask, so it reads the choice from the config once — inside the branch
/// a failed write takes, never on the way through a turn that worked. A reader who
/// chose Vietnamese should not read an English apology for a count that did not
/// land, and one line per failed write is not a second source of truth.
fn lang() -> Lang {
    lang_of(&aivora_config::AivoraConfig::load().unwrap_or_default())
}

/// Where the recording of a turn end says what the store refused, on a surface
/// that can show it: the Sessions page draws the line and the reader sees it.
pub(crate) fn tell_page(
    event_tx: &std::sync::mpsc::Sender<aivora_tui::UiEvent>,
) -> impl Fn(String) + '_ {
    move |text: String| {
        let _ = event_tx.send(aivora_tui::UiEvent::PageNotice(text));
    }
}

/// The same on a surface with no page: stderr, because stdout carries the answer
/// a REPL or a one-shot run was asked for and must stay readable on its own.
fn tell_stderr() -> impl Fn(String) {
    |text: String| eprintln!("{text}")
}

/// A finished turn on a surface without a page.
///
/// The REPL and `--print` both end here, so the two of them record exactly what
/// the TUI records and cannot drift apart: the tokens the provider reported, and
/// the branch the session's directory is on. A detached head records no branch,
/// and a turn that reported no usage records nothing at all.
pub(crate) fn record_unwatched_turn_end(
    store: &Arc<Mutex<SessionStore>>,
    session: &str,
    stats: &Arc<Mutex<TurnStats>>,
) {
    record_turn_end(&tell_stderr(), store, session, stats);
}
