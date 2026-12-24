//! Behaviour of a command that outlives its `shell` timeout.
//!
//! Such a command is not killed: it becomes a job that `job_output` reads,
//! `job_list` lists and `job_stop` ends, together with the rest of its process
//! group. Every test here ends the jobs it started, and the last one checks that
//! ending a job really does remove the process.
//!
//! The commands are wrapped in a shell (`sh -c`, `cmd`) on purpose: the crate's
//! own command engine answers a bare `sleep` in process, and a line that runs in
//! process has no child process to keep running. These tests are about the ones
//! that need a real one.

use aivora_tools::execute;
use serde_json::{json, Value};

fn run(name: &str, args: Value) -> String {
    execute(name, &args).unwrap_or_else(|e| panic!("{name} failed: {e:#}"))
}

/// The id of the job a timed-out `shell` call reported: the notice names it.
fn job_id(shell_result: &str) -> u64 {
    let rest = shell_result
        .split("still running as job ")
        .nth(1)
        .unwrap_or_else(|| panic!("no job in: {shell_result}"));
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits
        .parse()
        .unwrap_or_else(|_| panic!("no id in: {shell_result}"))
}

/// The pid a job reports, so a test can look for the process afterwards.
fn job_pid(output: &str) -> u32 {
    let rest = output
        .split("(pid ")
        .nth(1)
        .unwrap_or_else(|| panic!("no pid in: {output}"));
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits
        .parse()
        .unwrap_or_else(|_| panic!("no pid in: {output}"))
}

/// A line that prints `marker` at once and then keeps running for `seconds`.
fn marker_then_wait(marker: &str, seconds: u32) -> String {
    #[cfg(windows)]
    return format!("echo {marker}; ping -n {} 127.0.0.1 > $null", seconds + 1);
    #[cfg(not(windows))]
    return format!("echo {marker}; sh -c 'sleep {seconds}'");
}

/// A line that writes far more than one job keeps in memory, then keeps running.
fn spew_then_wait(seconds: u32) -> String {
    let block = "A".repeat(72);
    #[cfg(windows)]
    return format!(
        "1..3000 | ForEach-Object {{ '{block}' }}; ping -n {} 127.0.0.1 > $null",
        seconds + 1
    );
    #[cfg(not(windows))]
    return format!(
        "i=0; while [ $i -lt 3000 ]; do echo {block}; i=$((i+1)); done; sh -c 'sleep {seconds}'"
    );
}

/// Read a job until `needle` shows up in its output, so a test does not race a
/// command that has not been scheduled yet.
fn wait_for_output(id: u64, needle: &str) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let out = run("job_output", json!({"id": id}));
        if out.contains(needle) {
            return out;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "job {id} never wrote {needle:?}; last read:\n{out}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// How many bytes a job reports having produced in all, read off the note.
fn produced_bytes(output: &str) -> u64 {
    output
        .rsplit(" of ")
        .next()
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
        })
        .and_then(|digits| digits.parse().ok())
        .unwrap_or(0)
}

/// Is `pid` still a live process?
///
/// No argument quotes on Windows: `tasklist` is a program either way, and the
/// CSV form needs none of the shell's help. `,"pid",` is the whole pid column,
/// so a longer number cannot match by accident.
fn is_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let out = run("shell", json!({"command": "tasklist /NH /FO CSV"}));
        out.contains(&format!(",\"{pid}\","))
    }
    #[cfg(not(windows))]
    {
        let out = run("shell", json!({"command": format!("kill -0 {pid}")}));
        out.contains("[exit 0]")
    }
}

// --------------------------------------------------------------- the timeout

/// The timeout leaves the command running: the job can be read, it shows what
/// the command has written, and `job_stop` ends it.
#[test]
fn a_shell_timeout_leaves_a_job_that_can_be_read_and_stopped() {
    let marker = format!("job-marker-{}", std::process::id());
    let out = run(
        "shell",
        json!({"command": marker_then_wait(&marker, 30), "timeoutMs": 1}),
    );
    assert!(out.contains("still running as job"), "{out}");
    let id = job_id(&out);

    // It is running, and what it wrote before the timeout is in the job too.
    let read = wait_for_output(id, &marker);
    assert!(read.contains(&format!("job {id}: running")), "{read}");
    assert!(read.contains("command: "), "{read}");

    // Stopping it ends it, and the same job reports itself stopped afterwards.
    let stopped = run("job_stop", json!({"id": id}));
    assert!(stopped.contains("stopped"), "{stopped}");
    let after = run("job_output", json!({"id": id}));
    assert!(after.contains(&format!("job {id}: stopped")), "{after}");
    assert!(after.contains(&marker), "the output outlives it: {after}");
}

/// `job_list` reports a running job and a finished one at the same time, each
/// with the id the model needs to read or stop it.
#[test]
fn job_list_reports_running_and_finished_jobs() {
    let running = job_id(&run(
        "shell",
        json!({"command": marker_then_wait("still-here", 30), "timeoutMs": 1}),
    ));
    // A second job that ends on its own, so the list has both states.
    let ending = job_id(&run(
        "shell",
        json!({"command": marker_then_wait("nearly-done", 1), "timeoutMs": 1}),
    ));
    // Wait for the second one to be finished rather than assume it is.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let listed = run("job_list", json!({}));
        let ending_line = listed
            .lines()
            .find(|line| line.starts_with(&format!("job {ending}:")))
            .unwrap_or_else(|| panic!("job {ending} is not listed:\n{listed}"));
        if ending_line.contains("finished") || ending_line.contains("stopped") {
            assert!(
                listed.contains(&format!("job {running}: running")),
                "the long one is still running:\n{listed}"
            );
            assert!(listed.contains("job"), "{listed}");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "job {ending} never finished:\n{listed}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    for id in [running, ending] {
        let _ = run("job_stop", json!({"id": id}));
    }
}

/// A job that writes without end is still readable: its buffer is bounded, the
/// read stays inside one result's budget, and it says which bytes went missing.
#[test]
fn a_jobs_output_is_bounded() {
    let id = job_id(&run(
        "shell",
        json!({"command": spew_then_wait(30), "timeoutMs": 1}),
    ));
    // Let it write well past what the job keeps (64 KiB of output).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let read = loop {
        let out = run("job_output", json!({"id": id}));
        if produced_bytes(&out) > 200_000 {
            break out;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "job {id} wrote too little; last read:\n{out}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    // Sixteen kibibytes of content, plus the notice that says where the rest is.
    assert!(
        read.len() <= 16 * 1024 + 1_024,
        "one read must stay inside the shared budget, got {} bytes",
        read.len()
    );
    assert!(
        read.contains("earlier bytes are no longer retained"),
        "the dropped bytes are announced: {read}"
    );
    // Reading on from the announced offset gives the next range, not a repeat.
    let since = read
        .split("sinceByte ")
        .nth(1)
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
        })
        .and_then(|digits| digits.parse::<u64>().ok())
        .unwrap_or_else(|| panic!("no sinceByte to read on from: {read}"));
    let next = run("job_output", json!({"id": id, "sinceByte": since}));
    assert!(
        next.contains(&format!("bytes {since}..")),
        "the read after sinceByte starts where the last one ended: {next}"
    );
    let stopped = run("job_stop", json!({"id": id}));
    assert!(stopped.contains("stopped"), "{stopped}");
}

/// Stopping a job ends its whole group: the process is gone afterwards.
///
/// The run ending does the same, and that is a test of its own
/// (`jobs_run_end.rs`): [`stop_all_jobs`] ends every job in the process, so it
/// cannot share one with tests that are still reading theirs.
#[test]
fn stopping_a_job_leaves_no_orphan_behind() {
    let id = job_id(&run(
        "shell",
        json!({"command": marker_then_wait("doomed", 60), "timeoutMs": 1}),
    ));
    let read = wait_for_output(id, "doomed");
    let pid = job_pid(&read);
    assert!(is_alive(pid), "job {id} should be running as pid {pid}");

    let stopped = run("job_stop", json!({"id": id}));
    assert!(stopped.contains("stopped"), "{stopped}");
    assert!(
        !is_alive(pid),
        "pid {pid} survived the stop of job {id}; nothing may be orphaned"
    );
    let after = run("job_output", json!({"id": id}));
    assert!(after.contains(&format!("job {id}: stopped")), "{after}");
}

/// The two readers refuse what they cannot answer instead of guessing: an
/// unknown id names the jobs there are, and a bad id is refused before it runs.
#[test]
fn job_arguments_are_validated() {
    for args in [json!({}), json!({"id": 0}), json!({"id": "one"})] {
        let err = execute("job_output", &args).unwrap_err().to_string();
        assert!(err.contains("\"id\""), "{args}: {err}");
        let err = execute("job_stop", &args).unwrap_err().to_string();
        assert!(err.contains("\"id\""), "{args}: {err}");
    }
    let err = execute("job_output", &json!({"id": 1, "sinceByte": "later"}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("sinceByte"), "{err}");
    let err = execute("job_list", &json!({"id": 1}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown argument"), "{err}");
    let err = execute("job_output", &json!({"id": 999_999}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("no job 999999"), "{err}");
}
