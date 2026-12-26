//! The process tree a stdio server drags in, on Windows.
//!
//! A server started as a child is not always one process. A launcher — a wrapper
//! script, a package runner, a Node entry point that starts a worker — spawns
//! children of its own, and stopping the child we hold ends the child and nothing
//! else: the grandchildren keep the port, the file handle or the pipe, and outlive
//! the session that started them. [`kill_on_drop`] and `start_kill` both mean one
//! process, because that is all a handle to one process can mean.
//!
//! The Windows answer is a Job Object, which is a container the kernel keeps track
//! of and kills as a unit. A process put into a job joins it for life, every process
//! it starts inherits the membership, and with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
//! the whole group is terminated when the last handle to the job closes. So the
//! handle is held for exactly as long as the server is meant to run: closing it is
//! the last thing [`crate::stdio::StdioTransport`] does, after the polite half of
//! the shutdown has had its grace.
//!
//! The calls are declared here rather than taken from a bindings crate, the way
//! [`aivora_runtime::pid`] declares its two: five functions whose arguments are
//! numbers and pointers, on one platform, for a crate every platform builds. A
//! binding crate in this graph would be a build cost for every user of it to answer
//! a question the kernel answers for free.
//!
//! Three things this cannot do, all of them left to the caller and written down
//! rather than hidden:
//!
//! - **Membership starts at the assignment.** A grandchild a launcher starts in the
//!   few milliseconds between the spawn and the assignment is in no job, so it is
//!   not reaped. Closing that window means starting the child suspended, which needs
//!   a `STARTUPINFOEX` and an attribute list — a great deal of machinery for a window
//!   this crate can narrow but not close.
//! - **A job this process is already inside may refuse the child.** Where the host
//!   puts `aivora` in a job that forbids breakaway (some runners do), the assignment
//!   fails and this reports no job rather than an error: a server that runs without
//!   one is the behaviour of every build before this, and better than a server that
//!   does not run at all.
//! - **It is Windows only.** On Unix the child is in this process's process group
//!   already, and nothing here is compiled.

#[cfg(windows)]
pub(crate) use imp::Job;

/// Standing in for the job on platforms that have none.
///
/// An uninhabited type, so [`Job::adopt`] cannot be handed one and the `Option` a
/// transport holds is provably always empty: there is nothing to close and nothing
/// that could be closed twice.
#[cfg(not(windows))]
pub(crate) use no_job::Job;

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::mem::size_of;

    /// Every process in the job is terminated when its last handle closes, which is
    /// what makes the handle's lifetime the tree's lifetime.
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    /// The information class that carries the limit flags.
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;

    /// What a process handle needs to be put in a job: quota on what the job may
    /// account to it, and the right to be terminated by it.
    const PROCESS_SET_QUOTA: u32 = 0x0100;
    const PROCESS_TERMINATE: u32 = 0x0001;

    /// `JOBOBJECT_BASIC_LIMIT_INFORMATION`, the part of the extended block that
    /// carries the flags.
    #[repr(C)]
    #[derive(Default)]
    struct BasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    /// `IO_COUNTERS`: written by the kernel, and zero here because no limit is set.
    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    /// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`: the block
    /// [`SetInformationJobObject`] is handed, sized by this struct rather than by a
    /// number copied from a header.
    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimitInformation {
        basic_limit_information: BasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            job: *mut c_void,
            class: i32,
            info: *mut c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn CloseHandle(object: *mut c_void) -> i32;
    }

    /// The extended-limit block this crate asks for: kill-on-close, and no limit of
    /// any other kind.
    ///
    /// A function of its own so the one thing that matters about it — that the flag
    /// is set and nothing else is — can be read and tested without a job object.
    fn limits() -> ExtendedLimitInformation {
        let mut limits = ExtendedLimitInformation::default();
        limits.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        limits
    }

    /// A job object holding one server's process tree, closed when it drops.
    ///
    /// The handle is kept as an integer rather than as a pointer so that the type is
    /// `Send` and `Sync` for free: an async transport that held a `*mut c_void`
    /// would be neither, and the future that drives a server would stop being
    /// spawnable. Nothing reads the number except the three calls below, each of
    /// which casts it back to the handle it was.
    pub(crate) struct Job(usize);

    impl Job {
        /// Start a job and put `pid` in it.
        ///
        /// `None` when there is no job to be had: creation failed, the limits were
        /// refused, the process could not be opened, or it refused to join. Every one
        /// of those leaves a server that runs exactly as one started before this
        /// existed, which is why none of them is an error.
        pub(crate) fn adopt(pid: u32) -> Option<Job> {
            // SAFETY: every call is given the arguments its documentation names —
            // null attributes and a null name to `CreateJobObjectW`, a struct of the
            // documented type and its own size to `SetInformationJobObject`, a handle
            // and a pid to the two process calls — and every handle this opens is
            // closed on the path that returns, once.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info = limits();
                let sized = SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    &mut info as *mut _ as *mut c_void,
                    size_of::<ExtendedLimitInformation>() as u32,
                );
                if sized == 0 {
                    CloseHandle(job);
                    return None;
                }
                let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if process.is_null() {
                    // Already gone, or not ours to touch: either way there is no tree
                    // left to keep together.
                    CloseHandle(job);
                    return None;
                }
                let assigned = AssignProcessToJobObject(job, process);
                CloseHandle(process);
                if assigned == 0 {
                    CloseHandle(job);
                    return None;
                }
                Some(Job(job as usize))
            }
        }
    }

    impl Drop for Job {
        /// Closing the last handle to the job is what kills what is left in it. Every
        /// path that ends a server reaches this once, through the transport's own
        /// `Drop`, so no handle is left open past the run that made it.
        fn drop(&mut self) {
            // SAFETY: the number is the handle `adopt` was given by the kernel, and
            // this is the one place that closes it — the struct cannot be copied and
            // is not handed out, so it is closed exactly once.
            unsafe {
                CloseHandle(self.0 as *mut c_void);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// The one flag that matters is set, and no other limit rides along: a job
        /// that capped memory or CPU would be a change to what a server may do, and
        /// this is only about what happens when the handle closes.
        #[test]
        fn the_job_asks_to_kill_on_close_and_nothing_else() {
            let limits = limits();
            assert_eq!(
                limits.basic_limit_information.limit_flags,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            );
            let basic = &limits.basic_limit_information;
            assert_eq!(basic.per_process_user_time_limit, 0);
            assert_eq!(basic.per_job_user_time_limit, 0);
            assert_eq!(basic.minimum_working_set_size, 0);
            assert_eq!(basic.maximum_working_set_size, 0);
            assert_eq!(basic.active_process_limit, 0);
            assert_eq!(basic.affinity, 0);
            assert_eq!(basic.priority_class, 0);
            assert_eq!(basic.scheduling_class, 0);
            assert_eq!(limits.process_memory_limit, 0);
            assert_eq!(limits.job_memory_limit, 0);
            assert_eq!(limits.io_info.read_operation_count, 0);
        }

        /// The block is handed to the kernel with its own size, so the size has to be
        /// the one the structure has — a struct the two sides disagree about is how a
        /// call succeeds while setting nothing.
        #[test]
        fn the_block_is_the_size_the_structure_is() {
            assert_eq!(
                size_of::<ExtendedLimitInformation>(),
                size_of::<BasicLimitInformation>()
                    + size_of::<IoCounters>()
                    + 4 * size_of::<usize>()
            );
            #[cfg(target_pointer_width = "64")]
            assert_eq!(
                size_of::<ExtendedLimitInformation>(),
                144,
                "the size Windows documents for the extended limit block on 64 bit"
            );
        }

        /// A job of one's own takes a process with it: the server this is used for
        /// cannot be checked for grandchildren here, but the half that matters — a
        /// member dies when the last handle closes — can.
        #[tokio::test]
        async fn a_process_in_a_job_dies_when_the_job_is_closed() {
            // A child that would outlive the test by a wide margin if nothing killed
            // it. `ping` is on every Windows install and does nothing but wait.
            let mut child = match tokio::process::Command::new("cmd")
                .args(["/C", "ping -n 60 127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(child) => child,
                // No `cmd` to start: nothing this test can say about jobs.
                Err(_) => return,
            };
            let pid = child.id().expect("a child that has just started");
            let job = Job::adopt(pid).expect("a job object on this machine");
            assert!(
                matches!(child.try_wait(), Ok(None)),
                "the child is running before the job is closed"
            );

            drop(job);

            let waited = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait());
            assert!(
                matches!(waited.await, Ok(Ok(_))),
                "closing the job ended the process in it"
            );
        }
    }
}

#[cfg(not(windows))]
mod no_job {
    /// No job object, because the child is already in this process's process group.
    pub(crate) enum Job {}

    impl Job {
        /// Never: there is no such thing here.
        pub(crate) fn adopt(_pid: u32) -> Option<Job> {
            None
        }
    }
}
