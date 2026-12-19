//! The console input flag the mouse needs cleared on Windows.
//!
//! Crossterm's `EnableMouseCapture` writes the whole console input mode, and a
//! console left in `ENABLE_VIRTUAL_TERMINAL_INPUT` decodes mouse reports itself
//! instead of handing them over: a click then reaches the app as typed keys, so
//! nothing on screen reacts. mistral-vibe clears the flag before capturing and
//! puts it back on the way out; this is that half.

#[cfg(windows)]
mod imp {
    use std::fs::{File, OpenOptions};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, SetConsoleMode, ENABLE_EXTENDED_FLAGS, ENABLE_MOUSE_INPUT,
        ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_WINDOW_INPUT,
    };

    /// `CONIN$`, the console input crossterm reads even when stdin is piped.
    fn console_input() -> Option<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open("CONIN$")
            .ok()
    }

    /// Set or clear `flag`, keeping the rest of the mode; true when it changed.
    fn set_input_flag(handle: HANDLE, flag: u32, on: bool) -> bool {
        let mut mode = 0;
        // SAFETY: `handle` is a console input handle, `mode` a valid out-parameter.
        unsafe {
            GetConsoleMode(handle, &mut mode) != 0
                && (mode & flag != 0) != on
                && SetConsoleMode(handle, mode ^ flag) != 0
        }
    }

    fn set_vt_input(on: bool) -> bool {
        console_input().is_some_and(|input| {
            set_input_flag(input.as_raw_handle(), ENABLE_VIRTUAL_TERMINAL_INPUT, on)
        })
    }

    /// Turn VT input off; true when it had been on, so it can be restored.
    pub fn disable_vt_input() -> bool {
        set_vt_input(false)
    }

    /// The console input mode right now, for the mouse log.
    pub fn input_mode() -> Option<u32> {
        let input = console_input()?;
        let mut mode = 0;
        // SAFETY: `input` is a console input handle, `mode` a valid out-parameter.
        unsafe { (GetConsoleMode(input.as_raw_handle(), &mut mode) != 0).then_some(mode) }
    }

    /// Make sure the console still hands the mouse over and does not decode it.
    ///
    /// The console input mode belongs to the console, not to this process: a
    /// tool shell that turns VT input on — they inherit this console — turns
    /// every mouse report into typed keys for everybody, and from then on a
    /// click can never reach the app again. Recording the mode once at startup
    /// is not enough; it is re-asserted before each read, the way mistral-vibe
    /// re-clears the flag before every key record.
    pub fn keep_mouse_mode() -> bool {
        const MOUSE: u32 = ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS | ENABLE_WINDOW_INPUT;
        let Some(input) = console_input() else {
            return false;
        };
        let mut mode = 0;
        // SAFETY: as above.
        unsafe {
            if GetConsoleMode(input.as_raw_handle(), &mut mode) == 0 {
                return false;
            }
            let want = (mode & !ENABLE_VIRTUAL_TERMINAL_INPUT) | MOUSE;
            if want == mode {
                return false;
            }
            SetConsoleMode(input.as_raw_handle(), want) != 0
        }
    }

    /// Put VT input back, but only when this session is the one that took it.
    pub fn restore_vt_input(was_on: bool) {
        if was_on {
            set_vt_input(true);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn disable_vt_input() -> bool {
        false
    }

    pub fn restore_vt_input(_was_on: bool) {}

    pub fn input_mode() -> Option<u32> {
        None
    }

    pub fn keep_mouse_mode() -> bool {
        false
    }
}

pub(crate) use imp::{disable_vt_input, input_mode, keep_mouse_mode, restore_vt_input};
