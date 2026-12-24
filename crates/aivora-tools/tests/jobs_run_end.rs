//! What the end of a run owes the machine: nothing still running.
//!
//! [`stop_all_jobs`] ends every job in the process, so this lives in a test
//! binary of its own — a `cargo test` binary runs its tests in parallel, and the
//! tests in `jobs.rs` are still reading the jobs they started.

use aivora_tools::{execute, stop_all_jobs};
use serde_json::{json, Value};

fn run(name: &str, args: Value) -> String {
    execute(name, &args).unwrap_or_else(|e| panic!("{name} failed: {e:#}"))
}

/// A line that prints `marker` at once and then keeps running for `seconds`.
fn marker_then_wait(marker: &str, seconds: u32) -> String {
    #[cfg(windows)]
    return format!("echo {marker}; ping -n {} 127.0.0.1 > $null", seconds + 1);
    #[cfg(not(windows))]
    return format!("echo {marker}; sh -c 'sleep {seconds}'");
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

/// The pid a job reports, so the process can be looked for afterwards.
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

/// Is `pid` still a live process?
///
/// No argument quotes on Windows: the command goes through `cmd /C`, and the CSV
/// form of `tasklist` needs none. `,"pid",` is the whole pid column, so a longer
/// number cannot match by accident.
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

/// The run ending leaves nothing behind: the job is stopped, its process is gone,
/// and the record still reads as stopped rather than as running forever.
#[test]
fn the_run_ending_stops_every_job() {
    let id = job_id(&run(
        "shell",
        json!({"command": marker_then_wait("run-end-doomed", 60), "timeoutMs": 1}),
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let pid = loop {
        let read = run("job_output", json!({"id": id}));
        if read.contains("run-end-doomed") {
            break job_pid(&read);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "job {id} never wrote its marker; last read:\n{read}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(is_alive(pid), "job {id} should be running as pid {pid}");

    stop_all_jobs();

    assert!(
        !is_alive(pid),
        "pid {pid} survived the end of the run; nothing may be orphaned"
    );
    let after = run("job_output", json!({"id": id}));
    assert!(after.contains(&format!("job {id}: stopped")), "{after}");
}
