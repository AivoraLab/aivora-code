use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};

mod auto_update;
mod language;
mod mcp_cmd;
mod model_cmd;
mod models_fetch;
mod page_conversation;
mod page_rows;
mod page_store;
mod page_switch;
mod plan_offer;
mod prompt;
mod settings_cmd;
mod setup;
mod skills_cmd;
mod startup_slash;
mod turn_notes;
mod uninstall;
mod window_and_tool_set;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

/// Serialises the tests that move `AIVORA_HOME`, which is one cell in one process and
/// so visible to every thread of it.
///
/// The value is written once by [`isolate_state`] and, in the uninstall tests, moved
/// to a directory of their own and put back. Those two cannot run at once, or one
/// would put the other's directory back and a later test would assert against a
/// directory it did not make.
pub(crate) static HOME_LOCK: Mutex<()> = Mutex::new(());

/// The state directory this test binary writes to: a temporary one, made once.
///
/// `AIVORA_HOME` decides where the config, the session store, the audit log, the
/// workspace state and the global skills live. A test that left it at its default
/// would read the config of whoever ran the tests and write beside it — opening a
/// session makes the store and `<state>/workspaces/<key>`, and the session lease
/// writes a pid into it — so the variable is pointed at one directory under the
/// system temp dir before any of that happens, and never put back: the process ends
/// with the tests and every later test wants the same answer.
///
/// The directory is deliberately not removed. It cannot be, at a moment no other test
/// depends on, and taking the state directory out from under a session that is still
/// open would fail the test that owns it for a reason that has nothing to do with what
/// it asserts. It sits under the system temp dir and carries this process id, so the
/// operating system collects it and the next run starts clean.
///
/// Call this before taking [`HOME_LOCK`] and never inside it: the one time it does
/// anything, it takes that lock itself.
pub(crate) fn isolate_state() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("aivora-test-state-{}", std::process::id()));
        // A directory left by a run whose pid this process has been given back is not
        // state: it is rubbish from a run that did not get to clean up.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a state directory for the tests");
        {
            let _guard = HOME_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::env::set_var("AIVORA_HOME", &dir);
        }
        dir
    })
}

/// After the guard, the state directory is a temporary one: the config, the session
/// store and the workspace state are all under it, and none of them is the one of the
/// account that ran the tests.
#[test]
fn the_state_directory_of_a_test_is_a_temporary_one() {
    let home = isolate_state();
    assert_eq!(
        std::env::var_os("AIVORA_HOME")
            .map(PathBuf::from)
            .as_deref(),
        Some(home),
        "the variable names the directory the guard made"
    );
    assert!(
        home.starts_with(std::env::temp_dir()),
        "the directory is under the system temp dir: {}",
        home.display()
    );
    assert!(
        !home.ends_with(".aivora"),
        "and it is not the state directory of a user: {}",
        home.display()
    );
    assert!(
        aivora_config::config_path().starts_with(home),
        "the config the tests name is inside it: {}",
        aivora_config::config_path().display()
    );
    assert!(aivora_config::sessions_path().starts_with(home));
    assert!(aivora_config::aivora_home() == home);
    // A second ask answers the same directory, whatever else ran in between: one
    // process, one state directory.
    assert_eq!(isolate_state(), home);
}

/// A throwaway directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        // Before the directory is used for anything: whatever a test opens, it opens
        // against the state directory this process was given and not the reader's.
        isolate_state();
        let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("aivora-prompt-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    /// Make this directory a repo root. `false` when git is not
    /// installed, so the caller can skip what needs one.
    fn git_init(&self) -> bool {
        std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&self.0)
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stored_conversation() -> Vec<String> {
    [
        Message::user("quét dự án"),
        Message {
            role: "assistant".into(),
            content: None,
            tool_calls: Some(serde_json::json!([
                {"id": "call_1", "type": "function",
                 "function": {"name": "bash", "arguments": "{}"}}
            ])),
            tool_call_id: None,
            reasoning_content: None,
        },
        Message {
            role: "tool".into(),
            content: Some("42 files".into()),
            tool_calls: None,
            tool_call_id: Some("call_1".into()),
            reasoning_content: None,
        },
        Message {
            role: "assistant".into(),
            content: Some("xong".into()),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        },
    ]
    .iter()
    .map(|message| serde_json::to_string(message).expect("a message serialises"))
    .collect()
}

/// The Sessions page's runtime as the store writes it: nothing here is reached
/// by an archive, a rename or a read, so the values are only those a switch
/// would need if one were asked for.
fn page_setup(cwd: &Path) -> SessionSetup {
    SessionSetup {
        base_url: String::new(),
        api_key: String::new(),
        model: "m1".into(),
        profile: String::new(),
        referer: String::new(),
        title: String::new(),
        reasoning_effort: String::new(),
        context_window: None,
        tool_set: aivora_tools::ToolSet::Full,
        max_rounds: None,
        tool_execution: ToolExecutionMode::Sequential,
        run_budget: None,
        pending_system_prompt: None,
        pending_mcp: Vec::new(),
        pending_extra_tools: false,
        system_prompt: String::new(),
        session_skills: Arc::new(Mutex::new(BTreeMap::new())),
        mode: PermissionMode::Ask,
        yes: false,
        interactive: true,
        streaming: false,
        hooks: Vec::new(),
        cwd: cwd.to_path_buf(),
        pending_hook_context: Arc::new(Mutex::new(Vec::new())),
        debug: false,
        mcp: McpRuntime::new(),
        cfg: AivoraConfig::default(),
    }
}

/// A backend over a conversation that is one system prompt, so a call that
/// rewrites the head of the history has something to rewrite. The provider
/// points at a port nothing listens on: nothing in these tests sends a
/// request.
fn prompt_backend(cwd: &Path, prompt: &str) -> InProcessBackend {
    let store = Arc::new(Mutex::new(
        SessionStore::open(&cwd.join("sessions.db")).expect("a session store"),
    ));
    let provider = OpenAiCompatibleProvider::new("http://127.0.0.1:1/v1", "sk-test", "m1");
    let agent = Agent::new(provider, None);
    let recorder = Recorder::new("s-prompt".to_string(), 0, store.clone(), None);
    InProcessBackend::new(
        "s-prompt".to_string(),
        cwd.to_path_buf(),
        store,
        agent,
        vec![Message::system(prompt)],
        recorder,
        Vec::new(),
        Arc::new(Mutex::new(Vec::new())),
    )
}

/// One discovered skill, as discovery hands it over: the name the model
/// sees, what it is for, and the file it stands in.
fn discovered(name: &str, description: &str, root: &Path) -> Skill {
    Skill {
        name: name.into(),
        description: description.into(),
        path: root.join(name).join("SKILL.md"),
        disable_model_invocation: false,
    }
}
