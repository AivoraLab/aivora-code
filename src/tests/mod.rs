use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

mod model_cmd;
mod models_fetch;
mod page_conversation;
mod page_rows;
mod page_store;
mod page_switch;
mod prompt;
mod setup;
mod skills_cmd;
mod startup_slash;
mod turn_notes;
mod uninstall;
mod window_and_tool_set;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

/// A throwaway directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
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

/// The answer to [`called`]: whether the tool reported success, and the text
/// the model reads.
fn answered(name: &str, ok: bool, output: &str) -> Event {
    Event::ToolResult {
        id: format!("{name}-call"),
        name: name.to_string(),
        ok,
        output: output.to_string(),
    }
}

/// A command's result, in the shape the `shell` tool writes it.
fn ran(code: i32) -> Event {
    answered("shell", code == 0, &format!("output\n[exit {code}]"))
}

/// A final answer, as the last event of a turn.
fn said(text: &str) -> Event {
    Event::AssistantMessage {
        text: text.to_string(),
    }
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
