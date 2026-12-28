//! A server started as a child process, spoken to over its stdin and stdout.
//!
//! Three things go wrong here, and each has one answer:
//!
//! - The child's **stdout is the protocol**, so it is read line by line and every
//!   line that is not the answer being waited for is dropped
//!   ([`crate::protocol::read_reply`]).
//! - The child's **stderr is not read at all** — it is sent to nowhere. A piped
//!   stderr that nobody drains fills its buffer and stops the server mid-answer,
//!   which is a hang that looks like a slow server; a server that has a lot to say
//!   therefore says it on a stream this crate does not touch, and writing some of it
//!   into the protocol stream is skipped by the reader anyway.
//! - **Stopping the child is not one signal.** Windows has no `SIGTERM`, and a
//!   console control event would be aimed at this process's console rather than at
//!   one child, so the way to ask a server to stop is to close its stdin: a server
//!   that reads the protocol from stdin sees end-of-file and exits. Only a server
//!   that ignores that is killed, after a short grace, so a well-behaved one is
//!   never terminated mid-write.

use crate::job::Job;
use crate::manager::Shutdown;
use crate::protocol::{self, with_timeout};
use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// How long a child is given to exit by itself once its stdin is closed.
///
/// Short on purpose: this is the tail of a shutdown, and a server that has not
/// taken the hint in half a second is one that is going to be killed anyway. Long
/// enough for a server whose own exit means flushing a file or closing a socket.
const EXIT_GRACE: Duration = Duration::from_millis(500);

/// How long the wait for a killed child is given. A kill that has been sent but not
/// yet reaped leaves the process in the table; the wait is what turns that into a
/// child that is really gone.
const REAP_GRACE: Duration = Duration::from_secs(2);

/// How long a child that has already closed its pipes is given to be reported as
/// ended. A process closes its pipes while it is still being torn down, so a read
/// can reach end-of-file just before the process table agrees that it is gone.
const CHILD_GRACE: Duration = Duration::from_millis(50);

pub(crate) struct StdioTransport {
    id: String,
    child: Option<Child>,
    /// The job the child's process tree lives in, on a platform that has one.
    ///
    /// Held for as long as the server is meant to run, because closing the last
    /// handle to a kill-on-close job is what ends the grandchildren a launcher
    /// started. Taken and dropped on every path that stops the server, after the
    /// child has been asked to stop and had its grace.
    job: Option<Job>,
    /// Taken and dropped to ask the child to stop; `None` once it has been asked.
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: i64,
}

impl StdioTransport {
    /// Start `command` and take hold of its pipes.
    ///
    /// The three standard streams are set here and nowhere else, which is the whole
    /// of the safety argument about them: stdin and stdout are the protocol, stderr
    /// goes nowhere, and a child that outlives this struct is killed rather than
    /// orphaned ([`Self::shutdown`], and `Drop` as the backstop).
    pub(crate) async fn spawn(
        id: &str,
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Self> {
        let mut builder = Command::new(command);
        builder.args(args);
        for (name, value) in env {
            builder.env(name, value);
        }
        let mut child = builder
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("mcp server {id:?}: cannot start {command}"))?;
        let stdin = child.stdin.take().ok_or_else(|| {
            anyhow!("mcp server {id:?}: {command} did not give this process its stdin")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            anyhow!("mcp server {id:?}: {command} did not give this process its stdout")
        })?;
        // After the spawn, because a job is joined by a process that exists: the
        // pid is the only handle this process has to the child. Failing to get one
        // is not failing to start a server — it is a tree that may not be reaped
        // whole, the way every build before this one left it.
        let job = child.id().and_then(Job::adopt);
        Ok(Self {
            id: id.to_string(),
            child: Some(child),
            job,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
            next_id: 0,
        })
    }

    /// One request, answered within `budget`.
    pub(crate) async fn request(
        &mut self,
        method: &str,
        params: Value,
        budget: Duration,
    ) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let line = protocol::request_line(id, method, params)?;
        self.write(&line).await?;
        with_timeout(
            budget,
            &format!("{method} to mcp server {:?}", self.id),
            protocol::read_reply(&mut self.stdout, id),
        )
        .await
    }

    /// One notification: written, and not answered.
    pub(crate) async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        let line = protocol::notification_line(method, params)?;
        self.write(&line).await
    }

    async fn write(&mut self, line: &str) -> Result<()> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(anyhow!(
                "mcp server {:?} is not running: its stdin is already closed",
                self.id
            ));
        };
        stdin
            .write_all(line.as_bytes())
            .await
            .with_context(|| format!("mcp server {:?}: cannot write a request", self.id))?;
        // Flushed before the wait starts: a request still sitting in this process's
        // buffer is a request the server has not seen, and the timeout would then
        // blame the server for a write that never left.
        stdin
            .flush()
            .await
            .with_context(|| format!("mcp server {:?}: cannot flush a request", self.id))
    }

    /// Whether the child has ended, so the pipes behind it answer nothing.
    ///
    /// The answer comes from the operating system rather than from the last error,
    /// because a request fails for reasons that have nothing to do with the child —
    /// a budget that ran out, an `error` object the server sent on purpose — and
    /// reopening a server that is still working would kill the work in progress.
    ///
    /// The wait is what makes it true rather than nearly true: a process closes its
    /// pipes while it is still being torn down, so a read can reach end-of-file a
    /// moment before the process table says the process is gone. A short grace
    /// covers that moment, and a server that is working is never asked at all — this
    /// only runs after a request has already failed.
    pub(crate) async fn has_exited(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            // Nothing running: `shutdown` has taken the child, so there is no pipe
            // left to ask anything of.
            return true;
        };
        if !matches!(child.try_wait(), Ok(None)) {
            return true;
        }
        // Ended, and reaped here; a status that could not be read is the same
        // answer, because a link kept past that point fails every call from then on.
        // Still there once the grace is over means a server that failed a call
        // rather than a server that is gone.
        tokio::time::timeout(CHILD_GRACE, child.wait())
            .await
            .is_ok()
    }

    /// Ask the child to stop, and answer how it went.
    ///
    /// Closing stdin first, then waiting a short while, then killing, is the order
    /// the comment at the top of this module gives the reasons for. The wait is
    /// what makes the difference between a server that closed its files and one
    /// that was terminated in the middle of a write.
    pub(crate) async fn shutdown(&mut self) -> Shutdown {
        drop(self.stdin.take());
        let Some(mut child) = self.child.take() else {
            self.close_tree();
            return Shutdown::Nothing;
        };
        let exited = matches!(
            tokio::time::timeout(EXIT_GRACE, child.wait()).await,
            Ok(Ok(_))
        );
        if exited {
            self.close_tree();
            return Shutdown::ExitedOnEof;
        }
        let _ = child.start_kill();
        // The wait is bounded too: a killed process that the operating system has
        // not reaped yet must not hold the session open.
        let _ = tokio::time::timeout(REAP_GRACE, child.wait()).await;
        self.close_tree();
        Shutdown::Killed
    }

    /// Close the job the tree lives in, if there is one.
    ///
    /// Last, and after the child has been given its grace and, if need be, killed:
    /// the polite path has to be tried on the process this can talk to before the
    /// blunt one takes the rest. Closing the job also ends anything the child
    /// started, which is the point — those processes have no stdin to close and no
    /// handle of their own to kill.
    fn close_tree(&mut self) {
        // Taking it and letting it fall out of scope, rather than dropping the
        // temporary: `Option` is not a type that needs a `drop` call, and a call
        // that does nothing is a warning on one platform and not another.
        self.job = None;
    }
}

impl Drop for StdioTransport {
    /// The backstop for every path that never reaches [`StdioTransport::shutdown`]:
    /// a panic, an early return, a session ending mid-handshake.
    ///
    /// `Drop` cannot wait — it is not async, and blocking a worker thread on a child
    /// that may never exit is the stall this crate is written to avoid — so the
    /// graceful half lives in `shutdown` and the manager always calls it first. What
    /// is left here is the same order: close stdin, which gives a cooperative server
    /// its own way out, then kill one that has not taken it. The wait between those
    /// two cannot happen on this thread, so the child and the job move to a thread
    /// of their own and this returns at once. That wait is what lets a well-behaved
    /// server observe end-of-file and leave; a kill delivered as soon as stdin is
    /// closed can land before the child has seen it. `kill_on_drop` on the command
    /// is the last line of defence if that thread cannot be started, and says
    /// nothing about stdin, which is why it is not the only one.
    fn drop(&mut self) {
        drop(self.stdin.take());
        reap_after_drop(self.child.take(), self.job.take());
    }
}

/// Finish a drop without waiting on the thread that dropped the transport.
///
/// The child has already been given end-of-file. A cooperative one exits during
/// [`EXIT_GRACE`]; one that stays is killed, then reaped, the same bounds
/// [`StdioTransport::shutdown`] uses. The job is closed last, so a tree is not
/// torn down before the process this crate can talk to has had its chance to
/// leave. If the thread cannot be started, dropping the closure kills the child
/// and closes the job, which is the immediate stop this path used to take.
fn reap_after_drop(child: Option<Child>, job: Option<Job>) {
    let Some(child) = child else {
        // Bound so the tree is closed here: a `drop` call on the `Option` is a
        // warning on the platform that has no job.
        let _tree = job;
        return;
    };
    let _ = std::thread::Builder::new().spawn(move || {
        wait_or_kill(child);
        // Held until the child has left: closing the tree first would end a
        // cooperative server before it observed end-of-file.
        let _tree = job;
    });
}

/// Wait for `child` to exit, then kill and reap one that did not.
fn wait_or_kill(mut child: Child) {
    if exited_within(&mut child, EXIT_GRACE) {
        return;
    }
    let _ = child.start_kill();
    let _ = exited_within(&mut child, REAP_GRACE);
}

/// Whether `child` ends within `budget`, polling rather than blocking so the
/// wait stays bounded even when the process never leaves.
fn exited_within(child: &mut Child, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return true,
            Ok(None) if Instant::now() >= deadline => return false,
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}
