//! What a command's output looks like when it reaches the model: its head and its
//! tail within the shell budget, the whole of it in a file under the state
//! directory, and a short notice instead of bytes when it is not text at all.
//!
//! Every test here points `AIVORA_HOME` at a directory of its own, so it can tell
//! whether a file was written without touching the machine's real state and
//! without two tests reading each other's spills. The variable is process-wide and
//! one test binary is one process, so each test holds [`STATE`] while it is
//! pointed elsewhere.

use aivora_tools::{execute, state_home};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

/// Serialises the tests that move `AIVORA_HOME`, which every thread of this
/// process reads through [`aivora_tools::state_home`].
static STATE: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-shell-output-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Points the state directory at a directory of the test's own for as long as it
/// lives, and puts the variable back afterwards.
struct StateHome {
    _lock: MutexGuard<'static, ()>,
    before: Option<std::ffi::OsString>,
}

impl StateHome {
    fn at(dir: &Path) -> Self {
        let state = Self::hold();
        std::env::set_var("AIVORA_HOME", dir);
        state
    }

    fn unset() -> Self {
        let state = Self::hold();
        std::env::remove_var("AIVORA_HOME");
        state
    }

    /// Take the file's lock and remember what the variable held, in that order:
    /// nothing may read the variable between the two.
    fn hold() -> Self {
        let lock = STATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self {
            _lock: lock,
            before: std::env::var_os("AIVORA_HOME"),
        }
    }
}

impl Drop for StateHome {
    fn drop(&mut self) {
        match &self.before {
            Some(value) => std::env::set_var("AIVORA_HOME", value),
            None => std::env::remove_var("AIVORA_HOME"),
        }
    }
}

/// The file a notice names: the model's way back to the bytes it was not sent.
fn named_file(out: &str) -> PathBuf {
    const MARKER: &str = "the whole output is saved to ";
    let start = out
        .find(MARKER)
        .unwrap_or_else(|| panic!("no spill file named in: {out}"))
        + MARKER.len();
    let rest = &out[start..];
    let end = rest.find(']').unwrap_or(rest.len());
    PathBuf::from(rest[..end].trim())
}

/// One line per number, exactly as the shell would print it, with the platform's
/// line ending folded away so a comparison does not depend on which one it is.
fn seq_text(last: usize) -> String {
    let mut text = String::new();
    for number in 1..=last {
        text.push_str(&number.to_string());
        text.push('\n');
    }
    text
}

#[test]
fn a_small_output_comes_back_whole_and_writes_no_file() {
    // Given a state directory of the test's own.
    let home = temp_dir("small");
    let _state = StateHome::at(&home);

    // When a command prints two short lines.
    let out = execute(
        "shell",
        &json!({"command": "echo first-line && echo second-line"}),
    )
    .unwrap();

    // Then the model reads exactly what the command wrote, and the exit status.
    let out = out.replace("\r\n", "\n");
    assert_eq!(out, "first-line\nsecond-line\n[exit 0]");

    // And nothing was spilled for it: the directory a spill would go in was never
    // created, because a small output is not copied anywhere.
    assert!(
        !home.join("spill").exists(),
        "a file was written for an output that fits"
    );
}

#[test]
fn a_big_output_keeps_its_head_and_tail_within_the_budget_and_names_the_file_with_the_rest() {
    // Given a state directory of the test's own and a state home outside the
    // workspace.
    let home = temp_dir("big");
    let _state = StateHome::at(&home);

    // When a command prints more than the shell budget: twenty thousand lines.
    let out = execute("shell", &json!({"command": "seq 1 20000"})).unwrap();

    // Then the whole result stays within sixteen kibibytes, and does not shrink to
    // a token cut either.
    assert!(
        out.len() <= 16 * 1024,
        "the result must stay within the shell budget, was {} bytes",
        out.len()
    );
    assert!(
        out.len() > 15 * 1024,
        "the budget is filled, not merely not exceeded: {} bytes",
        out.len()
    );

    // And it is the head and the tail that are kept, not the tail alone.
    let out = out.replace("\r\n", "\n");
    assert!(out.starts_with("1\n"), "the head is kept: {:?}", &out[..40]);
    assert!(
        out.contains("\n20000\n"),
        "the tail is kept: {:?}",
        &out[out.len() - 40..]
    );

    // And one line says the output was cut, how much of it, and where the whole of
    // it is.
    assert!(
        out.contains("[output truncated: showing the first "),
        "{out}"
    );
    assert!(out.contains("cut from the middle"), "{out}");

    // And the file it names holds every byte the command printed.
    let path = named_file(&out);
    assert!(
        path.starts_with(&home),
        "the spill file lives in the state directory: {}",
        path.display()
    );
    assert!(
        !path.starts_with(std::env::current_dir().unwrap()),
        "the spill file is outside the workspace: {}",
        path.display()
    );
    let whole =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert_eq!(whole.replace("\r\n", "\n"), seq_text(20_000));
}

#[test]
fn a_binary_output_is_a_notice_with_its_size_and_none_of_its_bytes() {
    // Given a state directory of the test's own and a file of NUL bytes.
    let home = temp_dir("binary");
    let _state = StateHome::at(&home);
    let binary = home.join("payload.bin");
    std::fs::write(&binary, vec![0u8; 4_000]).unwrap();

    // When a command prints it: `type` hands the bytes over untouched, and `cat`
    // does the same where `type` does not exist. The command runs in the
    // directory the file is in, so no quoting of a path has to survive the shell
    // it is given to.
    #[cfg(windows)]
    let command = "$b=[IO.File]::ReadAllBytes('payload.bin');
[Console]::OpenStandardOutput().Write($b,0,$b.Length)";
    #[cfg(not(windows))]
    let command = "cat payload.bin";
    let out = execute(
        "shell",
        &json!({"command": command, "cwd": home.to_string_lossy()}),
    )
    .unwrap();

    // Then not one byte of it reaches the model.
    assert!(
        !out.contains('\0'),
        "a binary output must not be sent as text: {out:?}"
    );

    // And the answer is a short notice, carrying the size and the reason.
    assert!(out.contains("output is not text"), "{out}");
    assert!(out.contains("4000 bytes"), "the size is reported: {out}");
    assert!(
        out.len() < 1_000,
        "a binary output is a notice, not a payload: {} bytes",
        out.len()
    );

    // And the bytes themselves were kept, for whoever wants to look at them.
    let kept = std::fs::read(named_file(&out)).unwrap();
    assert_eq!(kept.len(), 4_000);
    assert!(kept.iter().all(|byte| *byte == 0));
}

#[test]
fn the_state_directory_follows_the_variable_and_defaults_to_the_users_aivora_directory() {
    // Given a state directory named by the variable.
    let home = temp_dir("state-named");

    // When it is set, it is the state directory.
    {
        let _state = StateHome::at(&home);
        assert_eq!(state_home(), home);
    }

    // Then, with the variable unset, it is `.aivora` in the user's home — which is
    // the same directory Aivora's own state already lives in.
    {
        let _state = StateHome::unset();
        let default = state_home();
        assert_eq!(
            default.file_name().and_then(|name| name.to_str()),
            Some(".aivora"),
            "{}",
            default.display()
        );
        assert!(default.is_absolute(), "{}", default.display());
        // On Windows the user's home is `USERPROFILE`, and the reader accepts
        // `HOME` too because a shell started from a Unix-like environment exports
        // one. Only the first is a claim this test can make on its own.
        #[cfg(windows)]
        if std::env::var_os("HOME").is_none() {
            let profile = std::env::var_os("USERPROFILE").expect("a user profile on Windows");
            assert_eq!(default.parent(), Some(Path::new(&profile)));
        }
    }
}
