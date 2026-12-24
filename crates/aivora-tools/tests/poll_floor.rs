//! What one `shell` call costs, in milliseconds, and whether an external command
//! still pays a fixed polling floor.
//!
//! The numbers are the point of this file, not a verdict: a wall-clock figure
//! measured on a shared machine cannot be allowed to fail a build, so both tests
//! here are ignored by default and are meant to be run by hand, before and after
//! a change to the wait loop:
//!
//! ```text
//! cargo +stable-x86_64-pc-windows-gnu test -p aivora-tools \
//!     --test poll_floor -- --ignored --nocapture
//! ```
//!
//! `echo` and `seq` are answered in process by `aivora-exec` — no shell is
//! started, so they never reach the wait loop that polls a child — and `ver` (or
//! `uname`) is a real external command, which is the case the floor is about.
//!
//! The one assertion each test makes is deliberately loose: it catches a wait
//! loop that has stopped noticing an exit at all, and nothing else.

use aivora_tools::execute;
use serde_json::json;
use std::time::{Duration, Instant};

/// How many times a command is run before its figures are taken.
///
/// Twenty rounds keep the table readable and still average out the scheduler's
/// own noise, which on a quiet machine is a couple of milliseconds.
const ROUNDS: usize = 20;

/// The three commands measured: two the crate answers in process, and one real
/// shell command, which is the only one that goes through the wait loop.
fn commands() -> [(&'static str, String); 3] {
    // A program the shell has to start: `hostname` and `ver` are answered by the
    // in-process engine, so neither measures the wait loop.
    #[cfg(windows)]
    let external = "cmd /c ver";
    #[cfg(not(windows))]
    let external = "uname -s";
    [
        ("echo (in process)", "echo hello".to_string()),
        ("seq (in process)", "seq 1 200".to_string()),
        ("external", external.to_string()),
    ]
}

/// One `shell` call, timed end to end through the public entry point.
fn one_call(command: &str) -> Duration {
    let args = json!({ "command": command });
    let started = Instant::now();
    let out = execute("shell", &args).unwrap_or_else(|e| panic!("shell {command}: {e:#}"));
    let elapsed = started.elapsed();
    // The call has to have really run: an error path that answers instantly would
    // make the figures look wonderful and mean nothing.
    assert!(!out.is_empty(), "{command} produced no result");
    elapsed
}

/// Timings of `rounds` calls: the fastest, the middle and the mean.
///
/// The fastest sample is the one that shows a fixed floor best, because it is the
/// call the machine interrupted least; the mean says what a session actually
/// pays.
fn measure(command: &str, rounds: usize) -> (Duration, Duration, Duration) {
    // One unwarmed call first: it pays for the first touch of the process's own
    // code and of the temp directories, which is not part of any steady floor.
    let _ = one_call(command);
    let mut samples: Vec<Duration> = (0..rounds).map(|_| one_call(command)).collect();
    samples.sort();
    let fastest = samples[0];
    let middle = samples[samples.len() / 2];
    let total: Duration = samples.iter().sum();
    (fastest, middle, total / rounds as u32)
}

fn report(label: &str, command: &str) -> (Duration, Duration, Duration) {
    let (fastest, middle, mean) = measure(command, ROUNDS);
    println!(
        "{label:<20} min {:>7.2} ms   median {:>7.2} ms   mean {:>7.2} ms   ({command})",
        fastest.as_secs_f64() * 1_000.0,
        middle.as_secs_f64() * 1_000.0,
        mean.as_secs_f64() * 1_000.0,
    );
    (fastest, middle, mean)
}

/// The same command started by this test itself, with no wait loop at all: the
/// machine's own cost of starting a shell, which every figure above includes.
///
/// Without this row a `shell` figure cannot be read: the difference between it
/// and the tool's figure is what the tool's waiting adds, and that is the only
/// part a change to the polling can move.
fn bare_spawn() -> Duration {
    #[cfg(windows)]
    let mut command = {
        let mut c = std::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", "cmd /c ver"]);
        c
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut c = std::process::Command::new("sh");
        c.args(["-c", "uname -s"]);
        c
    };
    let started = Instant::now();
    let out = command.output().expect("a bare spawn runs");
    let elapsed = started.elapsed();
    assert!(!out.stdout.is_empty(), "the control produced no output");
    elapsed
}

fn measure_bare(rounds: usize) -> (Duration, Duration, Duration) {
    let _ = bare_spawn();
    let mut samples: Vec<Duration> = (0..rounds).map(|_| bare_spawn()).collect();
    samples.sort();
    let fastest = samples[0];
    let middle = samples[samples.len() / 2];
    let total: Duration = samples.iter().sum();
    (fastest, middle, total / rounds as u32)
}

fn report_bare() -> (Duration, Duration, Duration) {
    let (fastest, middle, mean) = measure_bare(ROUNDS);
    println!(
        "{:<20} min {:>7.2} ms   median {:>7.2} ms   mean {:>7.2} ms   (spawn only, no wait loop)",
        "bare spawn",
        fastest.as_secs_f64() * 1_000.0,
        middle.as_secs_f64() * 1_000.0,
        mean.as_secs_f64() * 1_000.0,
    );
    (fastest, middle, mean)
}

/// The floor itself: what a whole `shell` call costs for each kind of command.
#[test]
#[ignore = "timing measurement: run by hand with --ignored --nocapture"]
fn shell_round_trip_costs_are_reported_per_kind_of_command() {
    println!("\n{ROUNDS} rounds per command, one unwarmed call before each:");
    for (label, command) in commands() {
        report(label, &command);
    }
    report_bare();
    println!();
}

/// An external command answers soon after it exits, rather than a fixed wait
/// after it.
///
/// The bound is far above anything healthy — a shell that has to be started is
/// tens of milliseconds of work on Windows — so only a wait loop that has stopped
/// noticing the exit (or a machine in real trouble) can fail it.
#[test]
#[ignore = "timing measurement: run by hand with --ignored --nocapture"]
fn an_external_command_is_not_held_by_a_polling_floor() {
    let (_, middle, _) = report("external", &commands()[2].1);
    assert!(
        middle < Duration::from_millis(1_000),
        "one external shell call took {:.2} ms: the wait loop has stopped noticing an exit",
        middle.as_secs_f64() * 1_000.0,
    );
}
