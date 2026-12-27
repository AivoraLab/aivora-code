//! The stdio transport against a real child process.
//!
//! The child here is this test binary itself: it is spawned with the name of the one
//! test below, which then reads JSON-RPC from stdin and answers on stdout. That is a
//! real process with real pipes and real process teardown, which is what these tests
//! are about, and it adds nothing to the crate: no second binary, nothing for a
//! release build to pick up (the release workflow builds `--bin aivora` only) and no
//! interpreter this machine has to happen to have. The parent ignores the lines the
//! test harness prints around the answers, which is exactly what the framing is
//! written to survive.

use aivora_config::McpServerConfig;
use aivora_mcp::{McpManager, ServerState, Shutdown};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Set by the parent when it spawns this test binary as a server.
const FAKE_SERVER: &str = "AIVORA_MCP_FAKE_SERVER";
/// Written on the way out, so the parent can tell "exited on end-of-file" from
/// "was killed".
const FAKE_MARKER: &str = "AIVORA_MCP_FAKE_MARKER";
/// Never answer: the parent is meant to time out.
const FAKE_SILENT: &str = "AIVORA_MCP_FAKE_SILENT";
/// Ignore end-of-file and stay alive: the parent is meant to kill this.
const FAKE_STUBBORN: &str = "AIVORA_MCP_FAKE_STUBBORN";
/// Write far more than a pipe holds on stderr before answering anything.
const FAKE_NOISY: &str = "AIVORA_MCP_FAKE_NOISY";
/// The first `tools/call` kills this process; the ones after it answer normally.
/// The value is the marker file that tells the first process from those after it,
/// so the client's reconnect meets a server that works.
const FAKE_DIE_ONCE: &str = "AIVORA_MCP_FAKE_DIE_ONCE";
/// The same first death, and every process after it exits before the handshake:
/// the reconnect the client tries is meant to fail too.
const FAKE_NEVER_RECOVER: &str = "AIVORA_MCP_FAKE_NEVER_RECOVER";
/// Every process appends one line here as it starts, so the parent can count the
/// children the client spawned rather than assume it.
const FAKE_SPAWN_LOG: &str = "AIVORA_MCP_FAKE_SPAWN_LOG";
/// The file the stand-in server writes its grandchild's pid into: a launcher that
/// starts a second process is what a job object is for.
const FAKE_GRANDCHILD: &str = "AIVORA_MCP_FAKE_GRANDCHILD";
/// Set on the grandchild itself, which then does nothing but stay alive.
const GRANDCHILD: &str = "AIVORA_MCP_GRANDCHILD";

/// How long a fake server that is not being spoken to keeps itself alive. A child
/// that nobody kills is an orphan holding a pipe, so none of them outlive this.
const SELF_DESTRUCT: Duration = Duration::from_secs(30);

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-mcp-stdio-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn say(value: &Value) {
    println!("{value}");
    // Piped stdout is block-buffered: a reply still in this buffer is a reply nobody
    // has read.
    std::io::stdout().flush().ok();
}

/// The stand-in MCP server.
///
/// Under `cargo test` this is an ordinary test that returns at once. Spawned by the
/// parent, with [`FAKE_SERVER`] set, it is a server: it answers `initialize`,
/// `tools/list` in two pages and `tools/call`, and it prints a log line among the
/// answers on purpose — a real server does, and stdout is the protocol's channel.
#[test]
fn fake_server() {
    if std::env::var(FAKE_SERVER).is_err() {
        // The normal run of this test file: only the assertions matter.
        return;
    }
    let stubborn = std::env::var(FAKE_STUBBORN).is_ok();
    let silent = std::env::var(FAKE_SILENT).is_ok();
    let noisy = std::env::var(FAKE_NOISY).is_ok();
    let marker = std::env::var(FAKE_MARKER).ok();
    let deadline = Instant::now() + SELF_DESTRUCT;
    // The marker of a process that is meant to die on its first call, and whether
    // the ones after it are meant to die too.
    let die_once = std::env::var(FAKE_DIE_ONCE).ok();
    let never_recover = std::env::var(FAKE_NEVER_RECOVER).ok();
    let dying = die_once.as_deref().or(never_recover.as_deref());

    // Written before anything else can fail: this is how the parent counts the
    // processes the client spawned, including the one that dies at once.
    if let Ok(log) = std::env::var(FAKE_SPAWN_LOG) {
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
        {
            let _ = writeln!(file, "started");
        }
    }
    if let Some(marker) = &never_recover {
        if Path::new(marker).exists() {
            // This is the reconnect, and it is meant to fail: no handshake answer,
            // and no process left to answer one later.
            return;
        }
    }

    if noisy {
        // Far more than a pipe buffer holds. A client that piped stderr and never
        // read it would stop this process here, and the answer below would never
        // arrive.
        let mut stderr = std::io::stderr();
        for _ in 0..4096 {
            let _ = writeln!(
                stderr,
                "a log line a real server would print on stderr, and this is a long one"
            );
        }
        let _ = stderr.flush();
    }
    // Read before the loop: this is the launcher half of a server, and the process
    // it starts is meant to outlive it unless something takes the tree down.
    let grandchild = std::env::var(FAKE_GRANDCHILD).ok();
    println!("fake mcp server starting up");
    std::io::stdout().flush().ok();

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(request) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        // A notification carries no id, so there is nothing to answer.
        let Some(id) = request.get("id").cloned().filter(|id| !id.is_null()) else {
            continue;
        };
        if silent {
            continue;
        }
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        // After the handshake request arrives, so the client has had its chance to
        // put this process in its job: a grandchild started before that would be in
        // no job and prove nothing. All three streams are null so the second process
        // cannot write into the protocol this one is answering on.
        if method == "initialize" {
            if let Some(pid_file) = &grandchild {
                if let Ok(second) =
                    std::process::Command::new(std::env::current_exe().expect("this test binary"))
                        .args([
                            "--exact",
                            "grandchild_helper",
                            "--nocapture",
                            "--test-threads=1",
                        ])
                        .env(GRANDCHILD, "1")
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                {
                    let _ = std::fs::write(pid_file, format!("{}", second.id()));
                }
            }
        }
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "fake", "version": "0"},
            }),
            // Two pages, so the client's cursor handling is exercised by a server
            // that really does paginate.
            "tools/list" => match params.get("cursor").and_then(Value::as_str) {
                None => json!({
                    "tools": [{
                        "name": "first_tool",
                        "description": "the first page",
                        "inputSchema": {"type": "object", "properties": {}},
                    }],
                    "nextCursor": "page-2",
                }),
                Some("page-2") => json!({
                    "tools": [
                        {
                            "name": "second_tool",
                            "description": "the second page",
                            "inputSchema": {"type": "object", "properties": {}},
                        },
                        {
                            "name": "explode",
                            "description": "fails on purpose",
                            "inputSchema": {"type": "object"},
                        },
                    ],
                }),
                Some(_) => json!({"tools": []}),
            },
            "tools/call" => {
                if let Some(marker) = dying {
                    if !Path::new(marker).exists() {
                        // The crash the client has to notice: the marker is written
                        // first, so the process that comes after this one knows it is
                        // the reconnect and answers the call it is given.
                        let _ = std::fs::write(marker, "this process died on its first call");
                        std::process::exit(0);
                    }
                }
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if name == "explode" {
                    json!({
                        "content": [{"type": "text", "text": "it went wrong on purpose"}],
                        "isError": true,
                    })
                } else {
                    json!({
                        "content": [{"type": "text", "text": format!("{name} ran")}],
                        "isError": false,
                    })
                }
            }
            _ => json!({}),
        };
        say(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
        // A log line on the protocol channel, after the answer, on purpose.
        println!("answered {method}");
        std::io::stdout().flush().ok();
    }

    if stubborn || silent {
        // The parent is meant to have to kill this: staying alive is the point.
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    // The last thing this process does, so the marker being there means it walked out
    // on its own: a process that was killed never reaches this line.
    if let Some(marker) = marker {
        let _ = std::fs::write(marker, "the child exited on end-of-file");
    }
}

/// The grandchild the stand-in server starts, and the reason this file needs a
/// second role: a process that only a job object can end.
///
/// Under `cargo test` this is an ordinary test that returns at once. Started by the
/// stand-in server with [`GRANDCHILD`] set, it writes nothing and answers nothing —
/// it stays alive, which is all the parent needs to ask whether it is still there.
#[test]
fn grandchild_helper() {
    if std::env::var(GRANDCHILD).is_err() {
        return;
    }
    // Long enough that the server that started it is stopped first, and short enough
    // that a machine where nothing reaped it is not left with a process for ever.
    std::thread::sleep(Duration::from_secs(60));
}

/// Whether `pid` is a process that is still running.
///
/// The same two calls the runtime's lease check makes: `OpenProcess` for the least
/// right that answers it, and the exit code, where the documented "has not ended"
/// value is the answer to the question.
#[cfg(windows)]
fn is_running(pid: u32) -> bool {
    use std::ffi::c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(object: *mut c_void) -> i32;
    }
    // SAFETY: the arguments are the ones both calls document, and the handle, when
    // one comes back, is closed exactly once before this returns.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut code = 0u32;
        let read = GetExitCodeProcess(process, &mut code) != 0;
        CloseHandle(process);
        read && code == STILL_ACTIVE
    }
}

/// The pid the stand-in server wrote, once it has written it.
#[cfg(windows)]
fn grandchild_pid(pid_file: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(pid_file) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                return pid;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the stand-in server never named its grandchild: {pid_file:?}");
}

/// A config that starts this test binary as the stand-in server.
fn fake_config(marker: Option<&Path>, variable: Option<&str>) -> McpServerConfig {
    let exe = std::env::current_exe().expect("this test binary");
    let mut env = BTreeMap::new();
    env.insert(FAKE_SERVER.to_string(), "1".to_string());
    if let Some(marker) = marker {
        env.insert(FAKE_MARKER.to_string(), marker.display().to_string());
    }
    if let Some(variable) = variable {
        env.insert(variable.to_string(), "1".to_string());
    }
    McpServerConfig {
        command: Some(exe.display().to_string()),
        // The harness needs to be told which test to run, and one test at a time so
        // that nothing else competes for the pipes.
        args: vec![
            "--exact".to_string(),
            "fake_server".to_string(),
            "--nocapture".to_string(),
            "--test-threads=1".to_string(),
        ],
        env,
        ..McpServerConfig::default()
    }
}

/// The same stand-in server, in its launcher role: it starts a second process of
/// its own and writes that process's pid where the test can read it.
///
/// Windows only, because its one caller is: on Unix the job object that takes the
/// grandchild does not exist, and neither does the test.
#[cfg(windows)]
fn launching_config(pid_file: &Path) -> McpServerConfig {
    let mut config = fake_config(None, None);
    config
        .env
        .insert(FAKE_GRANDCHILD.to_string(), pid_file.display().to_string());
    config
}

fn manager_with(servers: &[(&str, McpServerConfig)]) -> McpManager {
    let mut map = BTreeMap::new();
    for (id, config) in servers {
        map.insert(id.to_string(), config.clone());
    }
    McpManager::new(map)
}

/// The whole handshake against a real process, both pages of the tool list, calls,
/// and a clean stop that the child chose itself.
#[tokio::test]
async fn a_real_child_process_answers_the_whole_handshake() {
    let dir = temp_dir("handshake");
    let marker = dir.join("exited.txt");
    let mut manager = manager_with(&[("fake", fake_config(Some(&marker), None))]);

    assert_eq!(
        manager.connect_all().await,
        1,
        "state: {:?}",
        manager.state("fake")
    );
    assert_eq!(manager.state("fake"), Some(&ServerState::Connected));

    let tools = manager.tools();
    assert_eq!(tools.len(), 3, "both pages of the list are read: {tools:?}");
    assert_eq!(tools[0].qualified_name, "mcp__fake__first_tool");
    assert_eq!(tools[0].description, "the first page");
    assert_eq!(tools[1].qualified_name, "mcp__fake__second_tool");
    assert_eq!(
        tools[1].input_schema["type"], "object",
        "the schema the server sent is kept"
    );
    assert_eq!(tools[2].qualified_name, "mcp__fake__explode");

    assert_eq!(
        manager
            .call("mcp__fake__first_tool", &json!({"path": "."}))
            .await
            .unwrap(),
        "first_tool ran"
    );
    let failed = manager
        .call("mcp__fake__explode", &json!({}))
        .await
        .unwrap_err();
    let message = format!("{failed:#}");
    assert!(
        message.contains("it went wrong on purpose"),
        "the tool's own text is the error: {message}"
    );

    // Switching it off: the child sees end-of-file on its stdin and exits on its own,
    // which is why the marker is written by the child and not by the parent.
    assert_eq!(manager.disable("fake").await, Shutdown::ExitedOnEof);
    assert!(marker.exists(), "the child exited by itself");
    assert_eq!(manager.state("fake"), Some(&ServerState::Disabled));
    assert!(
        manager.tools().is_empty(),
        "a stopped server offers nothing"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A server that ignores end-of-file is killed rather than left behind, and a call on
/// it afterwards fails instead of hanging on a pipe nobody reads.
#[tokio::test]
async fn a_child_that_ignores_end_of_file_is_killed() {
    let dir = temp_dir("stubborn");
    let marker = dir.join("exited.txt");
    let mut manager =
        manager_with(&[("stubborn", fake_config(Some(&marker), Some(FAKE_STUBBORN)))]);
    assert_eq!(manager.connect_all().await, 1);
    assert_eq!(manager.state("stubborn"), Some(&ServerState::Connected));

    let started = Instant::now();
    assert_eq!(manager.disable("stubborn").await, Shutdown::Killed);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the stop is bounded: {:?}",
        started.elapsed()
    );
    // The child never reached the line that writes the marker, which is what being
    // killed means from outside.
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !marker.exists(),
        "a killed child does not get to write its way out"
    );
    let refused = manager.call("mcp__stubborn__first_tool", &json!({})).await;
    assert!(refused.is_err(), "{refused:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A launcher's grandchild goes with the server that started it.
///
/// The stand-in server in its launcher role starts a second process of its own —
/// the shape a wrapper script, a package runner or a Node entry point has — and that
/// process holds nothing this crate has a handle to: no pipe of its own, no child
/// record. Ending only the child would leave it running, which on a real server
/// means a port or a file still held by a run that is over.
///
/// Windows only, because the job object is: on Unix the child is already in this
/// process's process group and nothing here is compiled.
#[cfg(windows)]
#[tokio::test]
async fn a_grandchild_goes_with_the_server_that_started_it() {
    let dir = temp_dir("grandchild");
    let pid_file = dir.join("grandchild.pid");
    let mut manager = manager_with(&[("family", launching_config(&pid_file))]);
    assert_eq!(
        manager.connect_all().await,
        1,
        "state: {:?}",
        manager.state("family")
    );

    let pid = grandchild_pid(&pid_file);
    assert!(
        is_running(pid),
        "the grandchild is running while the server that started it is"
    );

    // The child takes the end-of-file it is given, so this is the polite path and
    // not the kill one: the tree still has to go.
    assert_eq!(manager.disable("family").await, Shutdown::ExitedOnEof);

    // A job is closed by the kernel, so the process it ends may take a moment to be
    // gone; what must not happen is the grandchild being there afterwards.
    let deadline = Instant::now() + Duration::from_secs(10);
    while is_running(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !is_running(pid),
        "the grandchild went with the server that started it"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A server that never answers costs its own budget and nothing else: the state is a
/// short error naming the step, and the child is stopped on the way out.
#[tokio::test]
async fn a_silent_child_times_out_on_its_own_budget() {
    let dir = temp_dir("silent");
    let marker = dir.join("exited.txt");
    let mut config = fake_config(Some(&marker), Some(FAKE_SILENT));
    config.timeout_secs = Some(1);
    let mut manager = manager_with(&[("silent", config)]);

    let started = Instant::now();
    assert_eq!(manager.connect_all().await, 0);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "one budget, not a wait that never ends: {:?}",
        started.elapsed()
    );
    let state = manager.state("silent").expect("the server is known");
    let message = state.error().unwrap_or_default();
    assert!(message.contains("initialize"), "{message}");
    assert!(message.contains("timed out"), "{message}");
    assert!(manager.tools().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// One server that cannot even be started is that server's error: the one beside it
/// connects, offers its tools, and is called as usual.
#[tokio::test]
async fn a_server_that_cannot_start_does_not_cost_the_one_beside_it() {
    let dir = temp_dir("independence");
    let marker = dir.join("exited.txt");
    let missing = McpServerConfig {
        command: Some("aivora-mcp-no-such-program".to_string()),
        ..McpServerConfig::default()
    };
    let mut manager = manager_with(&[
        ("absent", missing),
        ("fake", fake_config(Some(&marker), None)),
    ]);

    assert_eq!(manager.connect_all().await, 1, "one of the two connected");
    let state = manager
        .state("absent")
        .expect("the absent server is listed");
    let message = state.error().unwrap_or_default().to_string();
    assert!(
        message.contains("aivora-mcp-no-such-program"),
        "the message names what could not start: {message}"
    );
    assert!(
        message.chars().count() <= 300,
        "the message stays short: {message}"
    );
    assert_eq!(manager.state("fake"), Some(&ServerState::Connected));
    let tools = manager.tools();
    assert_eq!(tools.len(), 3, "{tools:?}");
    assert!(tools.iter().all(|tool| tool.server == "fake"));
    assert_eq!(
        manager
            .call("mcp__fake__first_tool", &json!({}))
            .await
            .unwrap(),
        "first_tool ran"
    );
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A call to a name no server offers is refused with the names that do exist, and a
/// built-in name is not an MCP tool however plausible it looks.
#[tokio::test]
async fn an_unknown_tool_name_is_refused_with_the_ones_that_exist() {
    let dir = temp_dir("unknown");
    let marker = dir.join("exited.txt");
    let mut manager = manager_with(&[("fake", fake_config(Some(&marker), None))]);
    assert_eq!(manager.connect_all().await, 1);

    let error = manager
        .call("mcp__fake__no_such_tool", &json!({}))
        .await
        .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("mcp__fake__no_such_tool"), "{message}");
    assert!(
        message.contains("mcp__fake__first_tool"),
        "the refusal names what it does offer: {message}"
    );
    assert!(
        manager.call("read_file", &json!({})).await.is_err(),
        "a built-in name is not an MCP tool"
    );
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The child is not left holding the pipe after the manager is dropped without a
/// `shutdown_all`: the drop path closes stdin, and the child takes it.
#[tokio::test]
async fn dropping_the_manager_leaves_no_child_behind() {
    let dir = temp_dir("dropped");
    let marker = dir.join("exited.txt");
    {
        let mut manager = manager_with(&[("fake", fake_config(Some(&marker), None))]);
        assert_eq!(manager.connect_all().await, 1);
    }
    // A drop cannot wait, so the marker may arrive a moment later; what must not
    // happen is a child still there long afterwards.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !marker.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        marker.exists(),
        "the child took the end-of-file it was given on drop"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A server that writes far more than a pipe buffer holds on stderr still answers:
/// stderr is not a pipe this crate owns, so nothing it writes there can stall it.
#[tokio::test]
async fn a_child_flooding_stderr_still_answers() {
    let mut manager = manager_with(&[("noisy", fake_config(None, Some(FAKE_NOISY)))]);
    assert_eq!(
        manager.connect_all().await,
        1,
        "state: {:?}",
        manager.state("noisy")
    );
    assert_eq!(manager.tools().len(), 3);
    manager.shutdown_all().await;
}

/// Several calls in a row are all answered, which is what a request that is buffered
/// rather than flushed would break: the second would be blamed for the first's
/// silence.
#[tokio::test]
async fn several_calls_in_a_row_are_all_answered() {
    let dir = temp_dir("several");
    let marker = dir.join("exited.txt");
    let mut manager = manager_with(&[("fake", fake_config(Some(&marker), None))]);
    assert_eq!(manager.connect_all().await, 1);
    for _ in 0..5 {
        assert_eq!(
            manager
                .call("mcp__fake__first_tool", &json!({}))
                .await
                .unwrap(),
            "first_tool ran"
        );
    }
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// How many processes appended a line to the spawn log: the count of children the
/// client really started, which is what tells one reconnect from a loop.
fn starts(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
        .unwrap_or(0)
}

/// A config with the extra variables that make the stand-in server crash once.
fn dying_config(marker: &Path, spawns: &Path, variable: &str) -> McpServerConfig {
    let mut config = fake_config(None, None);
    config
        .env
        .insert(variable.to_string(), marker.display().to_string());
    config
        .env
        .insert(FAKE_SPAWN_LOG.to_string(), spawns.display().to_string());
    config
}

/// A child that died mid-session is replaced once and the call goes through. Before
/// this, the three pipes of a dead child went on being written to, so every call
/// after a crash failed for the rest of the session while the manager went on
/// offering the tools.
#[tokio::test]
async fn a_child_that_died_is_reconnected_once_and_the_call_goes_through() {
    let dir = temp_dir("reconnect");
    let marker = dir.join("died.once");
    let spawns = dir.join("spawns.txt");
    let mut manager = manager_with(&[("fake", dying_config(&marker, &spawns, FAKE_DIE_ONCE))]);
    assert_eq!(
        manager.connect_all().await,
        1,
        "state: {:?}",
        manager.state("fake")
    );

    // The process behind this call exits instead of answering it.
    let answer = manager
        .call("mcp__fake__first_tool", &json!({"path": "."}))
        .await;
    match answer {
        Ok(text) => assert_eq!(text, "first_tool ran", "answered by the reconnected child"),
        Err(error) => panic!("the call after the crash was not repaired: {error:#}"),
    }
    assert_eq!(
        starts(&spawns),
        2,
        "the crashed child and one reconnect, not a third"
    );

    // A repair leaves a working link behind, not a one-shot: the server answers
    // again and nothing is spawned for it.
    assert_eq!(
        manager
            .call("mcp__fake__second_tool", &json!({}))
            .await
            .unwrap(),
        "second_tool ran"
    );
    assert_eq!(starts(&spawns), 2, "no further reconnect was needed");
    manager.shutdown_all().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A reconnect that does not help is reported and not tried again: the error names
/// both failures, because the second one alone does not say what happened first, and
/// the child count says exactly one reconnect was attempted.
#[tokio::test]
async fn a_reconnect_that_fails_names_both_failures_and_is_tried_once() {
    let dir = temp_dir("no-recovery");
    let marker = dir.join("died.once");
    let spawns = dir.join("spawns.txt");
    let mut manager = manager_with(&[("fake", dying_config(&marker, &spawns, FAKE_NEVER_RECOVER))]);
    assert_eq!(manager.connect_all().await, 1);

    let refused = manager
        .call("mcp__fake__first_tool", &json!({}))
        .await
        .unwrap_err();
    let message = format!("{refused:#}");
    assert!(
        message.contains("tools/call \"first_tool\" failed"),
        "the call that died is named: {message}"
    );
    assert!(
        message.contains("initialize failed"),
        "and so is the reconnect that failed after it: {message}"
    );
    assert_eq!(starts(&spawns), 2, "one reconnect, then no third attempt");
    let _ = std::fs::remove_dir_all(&dir);
}
