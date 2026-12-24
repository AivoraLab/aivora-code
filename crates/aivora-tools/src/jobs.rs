//! Background jobs: a command that outlives the timeout `shell` gave it.
//!
//! `shell` waits for its command, and when that wait runs out the command is
//! not killed. It is registered here and keeps running, writing into a bounded
//! buffer, so the model can read what it produced, stop it, or leave it alone.
//! A job is a whole process group — the child is started as the leader of its
//! own group — so stopping a job stops its children with it.
//!
//! One thread owns a job: the monitor. It is the only thread that kills or
//! reaps the child, so `job_stop` cannot race with the wait: it asks the
//! monitor, then waits for the answer. The Windows job object that confines the
//! group is held by that same thread, so it is closed — ending whatever is left,
//! by `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` — exactly when the job ends, and
//! never while a caller might still be reading its output.
//!
//! The registry is process-wide and never grows without bound: a job's output
//! is capped at [`MAX_RETAINED_BYTES`] and only the newest [`MAX_FINISHED_JOBS`]
//! finished jobs are remembered.

use super::budget;
use anyhow::{anyhow, Result};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// How much of a job's output stays in memory. A long command can write for
/// hours, so only its tail is kept; the report says how many earlier bytes were
/// dropped, and reading on with `sinceByte` never silently skips anything.
const MAX_RETAINED_BYTES: usize = 64 * 1024;

/// How many finished jobs the registry remembers. Running jobs are never
/// forgotten; the oldest finished ones are, so a session that timed out a
/// thousand commands does not keep a thousand records.
const MAX_FINISHED_JOBS: usize = 20;

/// How often the monitor looks at the child and at its pipes.
const POLL: Duration = Duration::from_millis(20);

/// How long `job_stop` waits for the monitor to end the group. The monitor
/// answers within one [`POLL`], so this only expires if the machine is wedged.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// How long the last drain of a finished job's pipes may take. A grandchild can
/// hold the pipe open after the shell is gone; the output already written is
/// worth waiting a moment for, and no more.
const DRAIN_WAIT: Duration = Duration::from_millis(300);

/// Where a job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    /// The command is still running.
    Running,
    /// The command is gone. `code` is the exit code it chose, or `None` when
    /// something else ended it: `job_stop`, the turn's cancel, or the run
    /// ending.
    Finished { code: Option<i32> },
}

/// The tail of what a job has written, and where that tail sits in the whole
/// stream: `tail` holds bytes `first..total` of everything the command wrote.
#[derive(Debug, Default)]
struct Captured {
    tail: Vec<u8>,
    first: u64,
    total: u64,
}

/// What one read of a job's output produced.
struct Reading {
    text: String,
    /// Absolute offset of the first byte handed over.
    start: u64,
    /// Absolute offset just past the last byte handed over: the `sinceByte` of
    /// the next read.
    next: u64,
    /// Bytes the command has produced in all.
    total: u64,
    /// Bytes the caller asked for that are no longer retained.
    gone: u64,
}

impl Captured {
    /// Add what the command just wrote, keeping only the tail in memory.
    fn push(&mut self, chunk: &[u8]) {
        self.total += chunk.len() as u64;
        self.tail.extend_from_slice(chunk);
        if self.tail.len() > MAX_RETAINED_BYTES {
            let drop = self.tail.len() - MAX_RETAINED_BYTES;
            self.tail.drain(..drop);
            self.first += drop as u64;
        }
    }

    /// Take over what `shell` had already buffered when the timeout arrived:
    /// `output`, minus the `dropped` earliest bytes it had let go of itself.
    fn seed(&mut self, dropped: usize, output: &[u8]) {
        self.total = dropped as u64 + output.len() as u64;
        let keep = output.len().min(MAX_RETAINED_BYTES);
        self.tail = output[output.len() - keep..].to_vec();
        self.first = self.total - self.tail.len() as u64;
    }

    /// The bytes from `since` on, within one result's byte and line budget.
    fn read(&self, since: Option<u64>, max_bytes: usize, max_lines: usize) -> Reading {
        let asked = since.unwrap_or(0).min(self.total);
        let start = asked.max(self.first);
        let from = (start - self.first) as usize;
        let mut take = (self.tail.len() - from).min(max_bytes);
        if let Some(cut) = line_cut(&self.tail[from..from + take], max_lines) {
            take = cut;
        }
        Reading {
            // The container a Windows shell error arrives in is opened here too:
            // a command that outlived its timeout reports its failure the way a
            // command that finished does.
            text: String::from_utf8_lossy(&crate::without_clixml(&self.tail[from..from + take]))
                .to_string(),
            start,
            next: start + take as u64,
            total: self.total,
            gone: start - asked,
        }
    }
}

/// The length of the first `max_lines` lines of `bytes`, when the rest would
/// go past the line budget. `None` means the slice already fits.
fn line_cut(bytes: &[u8], max_lines: usize) -> Option<usize> {
    let mut seen = 0usize;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            seen += 1;
            if seen == max_lines {
                return Some(index + 1);
            }
        }
    }
    None
}

/// What every reader of a job shares with its monitor.
struct Shared {
    captured: Mutex<Captured>,
    status: Mutex<Status>,
    /// Set by `job_stop` and by [`stop_all_jobs`] when the run ends. The monitor
    /// is the one that kills, so this is a request it cannot miss.
    stop: AtomicBool,
}

/// One job: what it is, where it runs, and how to read it.
struct Job {
    id: u64,
    command: String,
    started: Instant,
    /// The shell's own id, which is also its process group's id, because the
    /// child is started as a group leader.
    pid: u32,
    shared: Arc<Shared>,
}

/// The process-wide list of jobs and the next id to hand out.
struct Registry {
    next_id: u64,
    jobs: Vec<Arc<Job>>,
}

impl Registry {
    /// Forget the oldest finished jobs beyond [`MAX_FINISHED_JOBS`]. A running
    /// job is never forgotten: its monitor still needs someone to read it.
    fn prune(&mut self) {
        let mut finished = 0usize;
        let mut kept: Vec<Arc<Job>> = Vec::with_capacity(self.jobs.len());
        for job in self.jobs.iter().rev() {
            let running = status_of(job) == Status::Running;
            if running || finished < MAX_FINISHED_JOBS {
                finished += usize::from(!running);
                kept.push(Arc::clone(job));
            }
        }
        kept.reverse();
        self.jobs = kept;
    }
}

static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();

/// How many jobs are still running.
///
/// The one number a surface needs to say "two commands are still going" without
/// listing them: a job is the tool's own business, and this is the whole of what
/// the status row shows about it. A finished job stays in the registry so its
/// output can still be read, which is why counting the entries is not enough.
pub fn running() -> usize {
    let registry = registry();
    registry
        .jobs
        .iter()
        .filter(|job| status_of(job) == Status::Running)
        .count()
}

/// The registry, with a poisoned lock treated as a usable one: it guards a list
/// of jobs and the lock itself is not the state.
fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY
        .get_or_init(|| {
            Mutex::new(Registry {
                next_id: 1,
                jobs: Vec::new(),
            })
        })
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn lock<T>(cell: &Mutex<T>) -> MutexGuard<'_, T> {
    cell.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn status_of(job: &Job) -> Status {
    *lock(&job.shared.status)
}

/// What keeps a job's process group a group.
///
/// On Windows that is a job object created while the shell is suspended, so
/// nothing it starts can escape it. On Unix the group is the child's own group
/// id, set when it is spawned, so there is nothing to hand over.
#[cfg(windows)]
pub(crate) type Confinement = Option<JobHandle>;

/// On Unix the process group is the child's own group id, set when it is
/// spawned, so there is nothing to hand over.
#[cfg(not(windows))]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Confinement;

/// Take over a child that outlived its `shell` timeout and start its monitor.
///
/// `output` is what the caller had already buffered and `dropped` the bytes it
/// had let go of before that, so the job's byte offsets account for both. The
/// returned id is the job's handle for `job_output`, `job_list` and `job_stop`.
pub(crate) fn adopt(
    command: &str,
    child: Child,
    confinement: Confinement,
    pipes: Receiver<Vec<u8>>,
    output: &[u8],
    dropped: usize,
) -> u64 {
    let pid = child.id();
    let mut captured = Captured::default();
    captured.seed(dropped, output);
    let shared = Arc::new(Shared {
        captured: Mutex::new(captured),
        status: Mutex::new(Status::Running),
        stop: AtomicBool::new(false),
    });
    let id = {
        let mut reg = registry();
        let id = reg.next_id;
        reg.next_id += 1;
        let job = Arc::new(Job {
            id,
            command: command.to_string(),
            started: Instant::now(),
            pid,
            shared: Arc::clone(&shared),
        });
        reg.jobs.push(job);
        reg.prune();
        id
    };
    let watched = Arc::clone(&shared);
    let started = std::thread::Builder::new()
        .name(format!("aivora-job-{id}-monitor"))
        .spawn(move || monitor(watched, child, confinement, pipes));
    if started.is_err() {
        // Without a monitor nothing can reap the child or read its pipes, so
        // the job would be a live process nobody can stop through us. End the
        // group and say so in the record rather than pretend it is running.
        eprintln!(
            "warning: job {id}: could not start its monitor; ending the command's process group"
        );
        kill_group(pid);
        *lock(&shared.status) = Status::Finished { code: None };
    }
    id
}

/// Keep a job's pipes, output and status up to date until the command is gone.
///
/// The confinement is dropped before the status is published, so once a caller
/// sees `Finished` there is nothing of the group left to outlive it.
fn monitor(shared: Arc<Shared>, child: Child, confinement: Confinement, pipes: Receiver<Vec<u8>>) {
    let status = watch(&shared, child, &pipes);
    // On Windows this drop is what closes the job object and reaps whatever the
    // command left behind, and it has to happen before `Finished` is published.
    // On Unix there is nothing to hand over, so the value is a unit struct and
    // the same `drop` is only there to keep one code path.
    #[cfg_attr(not(windows), allow(dropping_copy_types, clippy::drop_non_drop))]
    drop(confinement);
    *lock(&shared.status) = status;
}

/// Follow one child to its end: take its output, notice a stop request, and reap
/// it. Returns how it ended.
fn watch(shared: &Shared, mut child: Child, pipes: &Receiver<Vec<u8>>) -> Status {
    loop {
        while let Ok(chunk) = pipes.try_recv() {
            lock(&shared.captured).push(&chunk);
        }
        match child.try_wait() {
            Ok(Some(exit)) => {
                drain(&shared.captured, pipes);
                return Status::Finished { code: exit.code() };
            }
            Ok(None) => {}
            Err(error) => {
                // The wait itself failed; the command's own status is not
                // knowable, and guessing one would be a lie the model acts on.
                eprintln!("warning: job: waiting for the command failed: {error}");
                kill_tree(&mut child);
                drain(&shared.captured, pipes);
                return Status::Finished { code: None };
            }
        }
        if shared.stop.load(Ordering::SeqCst) {
            kill_tree(&mut child);
            // Reap before reporting: `job_stop` waits for this status, and what
            // it promises is that the process is gone.
            let _ = child.wait();
            drain(&shared.captured, pipes);
            return Status::Finished { code: None };
        }
        std::thread::sleep(POLL);
    }
}

/// Take what the pipes have already handed over, for at most [`DRAIN_WAIT`].
fn drain(captured: &Mutex<Captured>, pipes: &Receiver<Vec<u8>>) {
    let deadline = Instant::now() + DRAIN_WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match pipes.recv_timeout(left) {
            Ok(chunk) => lock(captured).push(&chunk),
            Err(_) => break,
        }
    }
}

/// Wait until the job is finished, or `within` runs out.
fn wait_finished(shared: &Shared, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if *lock(&shared.status) != Status::Running {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn find(id: u64) -> Result<Arc<Job>> {
    let reg = registry();
    reg.jobs
        .iter()
        .find(|job| job.id == id)
        .cloned()
        .ok_or_else(|| {
            let known: Vec<String> = reg.jobs.iter().map(|job| job.id.to_string()).collect();
            if known.is_empty() {
                anyhow!("no job {id}: nothing has outlived a shell timeout in this run yet")
            } else {
                anyhow!("no job {id}: this run's jobs are {}", known.join(", "))
            }
        })
}

/// `job_output`: what a job has produced so far, and where it is.
pub(crate) fn output(id: u64, since: Option<u64>) -> Result<String> {
    let job = find(id)?;
    let status = status_of(&job);
    let reading =
        lock(&job.shared.captured).read(since, budget::MAX_BYTES - 1024, budget::MAX_LINES - 8);
    let mut out = format!(
        "job {id}: {} (pid {})\ncommand: {}\n\n",
        describe(status),
        job.pid,
        one_line(&job.command)
    );
    if reading.text.trim().is_empty() {
        out.push_str(if reading.total == 0 {
            "(no output yet)"
        } else {
            "(nothing between those bytes)"
        });
    } else {
        out.push_str(reading.text.trim_end_matches('\n'));
    }
    out.push_str("\n\n");
    out.push_str(&note(id, status, &reading));
    Ok(out)
}

/// One line about the bytes this read covered and how to read past them.
fn note(id: u64, status: Status, reading: &Reading) -> String {
    let mut note = String::from("[job ");
    note.push_str(&id.to_string());
    if reading.gone > 0 {
        note.push_str(&format!(
            ": {} earlier bytes are no longer retained",
            reading.gone
        ));
    }
    note.push_str(&format!(
        ": bytes {}..{} of {}",
        reading.start, reading.next, reading.total
    ));
    if reading.next < reading.total {
        note.push_str(&format!(
            "; read on with job_output (id {id}, sinceByte {})",
            reading.next
        ));
    } else {
        match status {
            Status::Running => note.push_str("; the command is still writing"),
            Status::Finished { .. } => note.push_str("; that is all of it"),
        }
    }
    note.push(']');
    note
}

/// `job_list`: every job this run has, newest first.
pub(crate) fn list() -> Result<String> {
    let jobs: Vec<Arc<Job>> = {
        let reg = registry();
        reg.jobs.iter().rev().cloned().collect()
    };
    if jobs.is_empty() {
        return Ok("no jobs: nothing has outlived a shell timeout in this run".to_string());
    }
    let running = jobs
        .iter()
        .filter(|job| status_of(job) == Status::Running)
        .count();
    let mut out = format!(
        "{} job{}: {} running, {} finished\n",
        jobs.len(),
        if jobs.len() == 1 { "" } else { "s" },
        running,
        jobs.len() - running
    );
    for job in &jobs {
        out.push_str(&format!(
            "job {}: {} (pid {}, {})\n  {}\n",
            job.id,
            describe(status_of(job)),
            job.pid,
            elapsed(job.started.elapsed()),
            one_line(&job.command)
        ));
    }
    Ok(budget::truncate_head(
        &out,
        "job_list lists every job this run has; stop some with job_stop to forget them.",
    ))
}

/// `job_stop`: end a job's whole process group and wait for it to be gone.
pub(crate) fn stop(id: u64) -> Result<String> {
    let job = find(id)?;
    let before = status_of(&job);
    if let Status::Finished { code } = before {
        return Ok(format!(
            "job {id} had already finished{}; nothing was left to stop",
            match code {
                Some(code) => format!(" (exit {code})"),
                None => String::new(),
            }
        ));
    }
    job.shared.stop.store(true, Ordering::SeqCst);
    if !wait_finished(&job.shared, STOP_WAIT) {
        return Err(anyhow!(
            "job {id} did not stop within {} s; it is still running (pid {})",
            STOP_WAIT.as_secs(),
            job.pid
        ));
    }
    Ok(match status_of(&job) {
        Status::Finished { code: Some(code) } => format!(
            "job {id} had already finished with exit {code} before the stop reached it; \
             nothing was left to kill"
        ),
        _ => format!(
            "job {id} stopped: the command and the rest of its process group are gone (pid {})",
            job.pid
        ),
    })
}

/// Stop every job still running, and wait for them.
///
/// This is the run ending: nothing a turn started may outlive the session's
/// own exit, so a background command is ended here rather than orphaned.
pub fn stop_all_jobs() {
    let live: Vec<Arc<Job>> = {
        let reg = registry();
        reg.jobs
            .iter()
            .filter(|job| status_of(job) == Status::Running)
            .cloned()
            .collect()
    };
    if live.is_empty() {
        return;
    }
    for job in &live {
        job.shared.stop.store(true, Ordering::SeqCst);
    }
    let deadline = Instant::now() + STOP_WAIT;
    for job in &live {
        let left = deadline.saturating_duration_since(Instant::now());
        if !wait_finished(&job.shared, left) {
            eprintln!(
                "warning: job {} is still running (pid {}); its process group could not be ended",
                job.id, job.pid
            );
        }
    }
}

fn describe(status: Status) -> String {
    match status {
        Status::Running => "running".to_string(),
        Status::Finished { code: Some(code) } => format!("finished, exit {code}"),
        Status::Finished { code: None } => "stopped".to_string(),
    }
}

/// A duration the way a person reads it at a glance.
fn elapsed(duration: Duration) -> String {
    format!("{:.1}s", duration.as_secs_f64())
}

/// A command on one line, so a multi-line one cannot turn a job list into a
/// transcript.
fn one_line(command: &str) -> String {
    let mut lines = command.lines();
    let first = lines.next().unwrap_or("").trim();
    if lines.next().is_some() {
        format!("{first} …")
    } else {
        first.to_string()
    }
}

/// Kill the whole process tree, not just the shell: the process group on Unix;
/// on Windows `child.kill()` ends the shell and the Job Object
/// (`KILL_ON_JOB_CLOSE`) reaps the children when its handle drops.
pub(crate) fn kill_tree(child: &mut Child) {
    kill_group(child.id());
    let _ = child.kill();
}

/// Kill a whole group by the id of its leader.
fn kill_group(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc_kill(-(pid as i32), 9);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

#[cfg(unix)]
unsafe fn libc_kill(pid: i32, sig: i32) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // The answer is the syscall's, and a signal that could not be sent is not
    // something a kill-the-group path can do anything about.
    unsafe { kill(pid, sig) };
}

/// Put a suspended child in a Job Object with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so grandchildren (npm, cargo, ...)
/// cannot outlive the shell, then resume it.
///
/// Failing to set the limits or to assign the job is reported: the command
/// still runs, but its descendants may survive a cancel, and silently
/// pretending otherwise is how orphan processes get shipped.
#[cfg(windows)]
pub(crate) fn confine(child: &std::process::Child) -> anyhow::Result<Confinement> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    let job = unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            eprintln!("warning: shell: could not create a job object; descendants may outlive it");
            resume_suspended(child)?;
            return Ok(None);
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if set == 0 {
            eprintln!(
                "warning: shell: could not set kill-on-close on the job object ({}); \
                 descendants may outlive a cancel",
                std::io::Error::last_os_error()
            );
        }
        if AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 {
            eprintln!(
                "warning: shell: could not put the shell in a job object ({}); \
                 descendants may outlive a cancel",
                std::io::Error::last_os_error()
            );
            windows_sys::Win32::Foundation::CloseHandle(job);
            resume_suspended(child)?;
            return Ok(None);
        }
        job
    };
    resume_suspended(child)?;
    Ok(Some(JobHandle(job)))
}

/// Resume the one thread a `CREATE_SUSPENDED` child starts with. The standard
/// library does not hand out the thread handle, so find it by owner pid and
/// resume it.
#[cfg(windows)]
fn resume_suspended(child: &std::process::Child) -> anyhow::Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};
    let pid = child.id();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            anyhow::bail!("shell: could not enumerate threads to resume the shell");
        }
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut resumed = false;
        if Thread32First(snapshot, &mut entry) != 0 {
            loop {
                if entry.th32OwnerProcessID == pid {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !thread.is_null() {
                        resumed = ResumeThread(thread) != u32::MAX;
                        CloseHandle(thread);
                    }
                    break;
                }
                if Thread32Next(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        if !resumed {
            anyhow::bail!("shell: could not resume the suspended shell");
        }
    }
    Ok(())
}

/// A Job Object handle: closed — and so its whole group ended — when dropped.
#[cfg(windows)]
pub(crate) struct JobHandle(windows_sys::Win32::Foundation::HANDLE);

/// A kernel handle is usable from any thread: `CloseHandle` and
/// `TerminateJobObject` do not care which one calls them. The job object is
/// handed from the thread that starts a command to the monitor that owns it
/// for the rest of its life, which is the only reason this is needed.
#[cfg(windows)]
unsafe impl Send for JobHandle {}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}
