//! Whether a process id is still running.
//!
//! A session lease records the pid of the process driving the session, and the
//! only thing that can tell a holder that crashed from one that is still thinking
//! is the operating system. Each platform answers it with one call: `OpenProcess`
//! plus `GetExitCodeProcess` on Windows, `kill(pid, 0)` on Unix.
//!
//! Both are declared here instead of being taken from a bindings crate. The
//! question is two function calls whose arguments are numbers, and a dependency in
//! this crate's graph would be a build cost on every platform for every user of it
//! to answer something the standard library does not expose and the kernel answers
//! for free.
//!
//! The answer is three-valued on purpose: `Some(true)` running, `Some(false)`
//! ended, `None` unknown. An unknown answer — a pid that was never valid, a process
//! belonging to another user that cannot even be opened — leaves the caller on the
//! slow path, because waiting out a stale lease costs a minute and taking a live
//! lease away from its holder costs that holder's work.

/// Whether `pid` is still running, or `None` when this cannot be told.
pub(crate) fn is_alive(pid: u32) -> Option<bool> {
    imp::is_alive(pid)
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    /// The least right that answers the question, so that a process of another
    /// user can still be asked whether it is there.
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    /// The exit code Windows reports for a process that has not ended.
    const STILL_ACTIVE: u32 = 259;
    /// No such process, which is what this cannot open for a pid that is gone.
    const ERROR_INVALID_PARAMETER: i32 = 87;
    /// There, and not ours to inspect.
    const ERROR_ACCESS_DENIED: i32 = 5;

    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(object: *mut c_void) -> i32;
    }

    pub(super) fn is_alive(pid: u32) -> Option<bool> {
        // The idle process is not a process anyone can hold a lease, and opening
        // pid 0 is a different system's state rather than a caller's.
        if pid == 0 {
            return None;
        }
        // SAFETY: the arguments are the ones both calls document — a pid, an access
        // mask, an out-parameter of the documented type — and the handle, when one
        // comes back, is closed exactly once before this returns.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return match std::io::Error::last_os_error().raw_os_error() {
                    // No such process: the pid is free, so whoever held the lease
                    // with it is gone.
                    Some(ERROR_INVALID_PARAMETER) => Some(false),
                    // It is there and belongs to somebody else. A running holder
                    // must not lose its lease to us.
                    Some(ERROR_ACCESS_DENIED) => Some(true),
                    _ => None,
                };
            }
            let mut code = 0u32;
            let read = GetExitCodeProcess(process, &mut code) != 0;
            CloseHandle(process);
            // A handle that could not be read is not a licence to take the lease:
            // unknown has to stay unknown.
            read.then_some(code == STILL_ACTIVE)
        }
    }
}

#[cfg(unix)]
mod imp {
    /// No such process.
    const ESRCH: i32 = 3;
    /// It exists, and is not this user's to signal.
    const EPERM: i32 = 1;

    extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }

    pub(super) fn is_alive(pid: u32) -> Option<bool> {
        // A pid that does not fit the syscall's argument is not one to guess about,
        // and 0 is the process group rather than a process.
        if pid == 0 || pid > i32::MAX as u32 {
            return None;
        }
        // SAFETY: signal 0 sends no signal and changes nothing; the call only asks
        // whether the process exists and whether this one may signal it.
        let sent = unsafe { kill(pid as i32, 0) };
        if sent == 0 {
            return Some(true);
        }
        match std::io::Error::last_os_error().raw_os_error() {
            Some(ESRCH) => Some(false),
            // There, and not ours to signal: the same answer Windows gives for a
            // process of another user.
            Some(EPERM) => Some(true),
            _ => None,
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    pub(super) fn is_alive(_pid: u32) -> Option<bool> {
        None
    }
}
