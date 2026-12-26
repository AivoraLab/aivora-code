//! Where Aivora keeps the state it produces for one workspace.
//!
//! These tests are about paths, not files: the rule they pin is that everything a
//! run writes *about* a workspace — its events, its audit log — lives in the state
//! directory and not in the workspace, so a `git status` stays clean and a
//! read-only checkout still works. The one exception is deliberate and named here
//! too: the location an older build used inside the workspace, which a run adopts
//! once and which the searching tools skip.

use aivora_config::{
    agent_dir, aivora_home, audit_log_path, config_path, events_path, legacy_events_path,
    sessions_path, workspace_key, workspace_state_dir,
};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The state directory this test binary names, made once and never put back.
///
/// The tests here move `AIVORA_HOME` themselves, which is why the default is not
/// simply left alone: a test that reads a global path outside a [`with_home`] would
/// name the state directory of the account that ran it, and one day it would be a
/// file it reads rather than a path it compares. A temporary directory for the
/// process answers that, and it is set before the lock is taken — see [`with_home`] —
/// so nothing else can move the variable in the middle of a test.
fn isolate_state() -> PathBuf {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir =
            std::env::temp_dir().join(format!("aivora-config-test-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a state directory for the tests");
        std::env::set_var("AIVORA_HOME", &dir);
        dir
    })
    .clone()
}

/// Serialises the tests that move `AIVORA_HOME`, which every thread of this
/// process can see.
fn env_lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

/// Run `body` with `AIVORA_HOME` pointed at `dir`, restoring whatever was there
/// before even when the body panics.
///
/// [`isolate_state`] is called first and outside the lock: it writes the variable the
/// one time it does anything, and doing that while holding the lock this test is about
/// to take would be a wait on itself.
fn with_home<T>(dir: &Path, body: impl FnOnce() -> T) -> T {
    isolate_state();
    let _guard = env_lock();
    let before = std::env::var_os("AIVORA_HOME");
    std::env::set_var("AIVORA_HOME", dir);
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
    match before {
        Some(value) => std::env::set_var("AIVORA_HOME", value),
        None => std::env::remove_var("AIVORA_HOME"),
    }
    match out {
        Ok(value) => value,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    isolate_state();
    let dir = std::env::temp_dir().join(format!("aivora-state-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `AIVORA_HOME` is the state directory, and the config, the session database
/// and the audit log follow it: one variable moves all of Aivora's own files,
/// which is what a container or a test needs.
#[test]
fn the_state_directory_follows_the_override() {
    let home = temp_dir("override");
    with_home(&home, || {
        assert_eq!(aivora_home(), home);
        assert_eq!(agent_dir(), home);
        assert_eq!(config_path(), home.join("config.toml"));
        assert_eq!(sessions_path(), home.join("sessions.db"));
    });
    let _ = std::fs::remove_dir_all(&home);
}

/// Without the override the state directory is `.aivora` in the user's home; the
/// point of the test is that it is not the workspace, whatever the user's home
/// turns out to be.
#[test]
fn the_state_directory_is_not_the_workspace() {
    isolate_state();
    let _guard = env_lock();
    let before = std::env::var_os("AIVORA_HOME");
    std::env::remove_var("AIVORA_HOME");
    let home = aivora_home();
    match before {
        Some(value) => std::env::set_var("AIVORA_HOME", value),
        None => std::env::remove_var("AIVORA_HOME"),
    }
    assert!(home.ends_with(".aivora"), "{}", home.display());
}

/// One workspace, one state directory: the key is derived from the path alone,
/// so the same path finds its own events again, and a different path does not.
#[test]
fn one_workspace_gets_one_state_directory() {
    let home = temp_dir("keys");
    let one = temp_dir("w-one");
    let other = temp_dir("w-other");
    with_home(&home, || {
        let first = workspace_state_dir(&one);
        assert_eq!(first, workspace_state_dir(&one), "stable for one path");
        assert_eq!(
            workspace_key(&one),
            workspace_key(&one.join(".")),
            "the same directory spelled two ways is one workspace"
        );
        assert_ne!(
            workspace_key(&one),
            workspace_key(&other),
            "two workspaces must not share an event database"
        );
        assert_eq!(first.parent().unwrap(), home.join("workspaces"));
        // The leaf name is still readable, which is what makes the directory
        // findable by a human.
        assert!(
            workspace_key(&one).contains("w-one"),
            "the leaf name stays readable: {}",
            workspace_key(&one)
        );
    });
    for dir in [&home, &one, &other] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The events and the audit log of a workspace live under the state directory,
/// never inside the workspace; the old in-workspace location is named separately
/// so a run can adopt it once.
#[test]
fn events_and_audit_live_outside_the_workspace() {
    let home = temp_dir("layout");
    let workspace = temp_dir("layout-workspace");
    with_home(&home, || {
        let state = workspace_state_dir(&workspace);
        assert_eq!(events_path(&workspace), state.join("events.sqlite"));
        assert_eq!(
            audit_log_path(&workspace),
            state.join("audit").join("decisions.jsonl")
        );
        for path in [events_path(&workspace), audit_log_path(&workspace)] {
            assert!(
                path.starts_with(&state),
                "{} must be under the state directory",
                path.display()
            );
            assert!(
                !path.starts_with(&workspace),
                "{} must not be inside the workspace",
                path.display()
            );
        }
        // And what an older build wrote is named exactly where it was.
        assert_eq!(
            legacy_events_path(&workspace),
            workspace.join(".aivora").join("events.sqlite")
        );
    });
    for dir in [&home, &workspace] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
