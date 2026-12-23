//! Where Aivora keeps its own files on this machine.
//!
//! The tools write exactly one kind of file of their own: the spill file that
//! holds a command's whole output when the answer sent to the model could carry
//! only its head and its tail. It must not land in the workspace — a command's
//! output is not the project's content, a diff of the tree must not find files the
//! session wrote on its own, and a workspace on a read-only mount would have
//! nowhere to put it — so it goes under the user's Aivora directory:
//! `AIVORA_HOME` when that is set, and otherwise `~/.aivora` (`%USERPROFILE%\.aivora`
//! on Windows).
//!
//! [`state_home`] is deliberately the one place that spells the directory out.
//! Everything else in this crate that needs it asks for it, so the day the rest of
//! the state — events, telemetry, audit — moves here, the tools follow without a
//! second copy of the rule to keep in step.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// Distinguishes the spill files one process writes, so two calls in the same
/// millisecond cannot take each other's name.
static SPILL_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The directory an older build kept Aivora's state in *inside* the workspace.
///
/// State lives in [`state_home`] now, but a workspace that a past version used
/// can still hold this directory — with an event database, a spill file or a
/// `.gitignore` in it — and a workspace whose migration failed keeps it on
/// purpose. Either way it is Aivora's own data, not the project's: a listing, a
/// path search or a text search that walked into it would offer the model its own
/// telemetry as if it were source, and would answer "no paths match" wrongly when
/// the ceiling ran out among those rows. So the three searching tools skip it
/// whatever `hidden` says.
///
/// The project's own configuration, hooks and skills still live here in a project
/// that keeps them in the workspace (`<workspace>/.aivora/config.toml`,
/// `<workspace>/.aivora/hooks`, `<workspace>/.aivora/skills`). Those are reachable
/// by name through `read_file`, which is how they are meant to be read; a search
/// is for the project's content.
pub(crate) const WORKSPACE_STATE_DIR: &str = ".aivora";

/// Whether `name` is Aivora's own directory inside a workspace.
pub(crate) fn is_workspace_state_dir(name: &str) -> bool {
    name == WORKSPACE_STATE_DIR
}

/// The directory this user's Aivora keeps its own files in.
///
/// `AIVORA_HOME` wins when it is set and not empty, because that is the override
/// a run on a shared machine or in a container needs; without it the directory is
/// `.aivora` inside the user's home, which is where the rest of Aivora's state
/// already lives.
pub fn state_home() -> PathBuf {
    let given = std::env::var_os("AIVORA_HOME").filter(|value| !value.is_empty());
    match given {
        Some(dir) => PathBuf::from(dir),
        None => home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".aivora"),
    }
}

/// The user's home directory: `HOME` on Unix, `USERPROFILE` on Windows, and
/// either one when both are set, because a shell started from a Unix-like
/// environment on Windows exports `HOME` and the user means that one.
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
}

/// Write the whole of `bytes` to a new file under the state directory and answer
/// its path, or `None` when it cannot be written.
///
/// The name carries the process id and a counter: a spill is a diagnostic copy,
/// not state anything reads back, so a name that cannot collide within one run is
/// enough and a timestamp is not needed. Failure is not an error — the caller
/// still has the head and the tail to send — so the tool says the output was cut
/// without naming a file, rather than failing a command that succeeded.
pub(crate) fn spill(bytes: &[u8]) -> Option<PathBuf> {
    let dir = state_home().join("spill");
    std::fs::create_dir_all(&dir).ok()?;
    let n = SPILL_COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("output-{}-{n}.log", std::process::id()));
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}
