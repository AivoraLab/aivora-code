//! The console input flag the mouse needs cleared on Windows.

//!
//! Crossterm's `EnableMouseCapture` writes the whole console input mode, and a
//! console left in `ENABLE_VIRTUAL_TERMINAL_INPUT` decodes mouse reports itself
//! instead of handing them over: a click then reaches the app as typed keys, so
//! nothing on screen reacts. mistral-vibe clears the flag before capturing and
//! puts it back on the way out; this is that half.

use imp::{claim_utf8, restore_utf8};

/// The console's UTF-8 claim, held for as long as this value lives.
///
/// A guard rather than a pair of calls: a run leaves `main` through several doors
/// — a returned error, a finished `--print`, a Ctrl+C — and the code pages have
/// to be handed back through all of them without each door remembering to do it.
/// Dropping is the only exit that cannot be forgotten.
///
/// On a platform whose terminal already speaks UTF-8 the claim is nothing, and
/// this is an empty value that costs one branch.
pub struct Utf8Console {
    pages: Option<(u32, u32)>,
}

impl Utf8Console {
    /// Claim both code pages for UTF-8, or take nothing when there is no console
    /// to claim them from.
    pub fn claim() -> Self {
        Utf8Console {
            pages: claim_utf8(),
        }
    }
}

impl Drop for Utf8Console {
    fn drop(&mut self) {
        if let Some(pages) = self.pages.take() {
            restore_utf8(pages);
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::fs::{File, OpenOptions};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Console::{
        GetConsoleCP, GetConsoleMode, GetConsoleOutputCP, SetConsoleCP, SetConsoleMode,
        SetConsoleOutputCP, ENABLE_EXTENDED_FLAGS, ENABLE_MOUSE_INPUT,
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

    /// Claim both console code pages for UTF-8, and report the ones that were
    /// there so they can be handed back.
    ///
    /// A console has two code pages and a legacy default is not UTF-8, so every
    /// character outside it — the box-drawing glyphs, the arrows, every Vietnamese
    /// letter — is written as the bytes of that page and arrives as mojibake. The
    /// app writes UTF-8 to both streams; this makes the console read them that
    /// way, which is the half the app can do.
    ///
    /// Nothing here fails loudly: a console that refuses the call (a redirected
    /// stream, a host with no console at all) keeps the page it had, and the
    /// caller is told so by `None`.
    pub fn claim_utf8() -> Option<(u32, u32)> {
        const UTF8: u32 = 65001;
        // No console attached: there is nothing to claim, and setting the pages of
        // a console that is not there is a no-op worth skipping.
        let pages = code_page()?;
        // SAFETY: the only call here takes a plain integer.
        unsafe {
            // The output page decides whether a glyph arrives as itself, so it is
            // claimed first and its refusal is the claim's refusal. The input page
            // is best effort: a run whose input is a pipe has no console page to
            // set, and that must not cost the reader the output page.
            if SetConsoleOutputCP(UTF8) == 0 {
                return None;
            }
            let _ = SetConsoleCP(UTF8);
        }
        Some(pages)
    }

    /// The code pages the console is reading under right now.
    ///
    /// Read, not assumed: a test of the claim above asserts what the console
    /// really says, and a run that never had a console gets `None` rather than a
    /// pair of zeroes dressed up as an answer.
    pub fn code_page() -> Option<(u32, u32)> {
        // SAFETY: both calls return plain integers.
        unsafe {
            let out = GetConsoleOutputCP();
            let input = GetConsoleCP();
            (out != 0 || input != 0).then_some((out, input))
        }
    }

    /// Put the code pages back where they were, in the order they were taken.
    pub fn restore_utf8(pages: (u32, u32)) {
        let (out, input) = pages;
        // SAFETY: as above, and the values are the ones the console reported, so
        // restoring them cannot invent a page it never had.
        unsafe {
            if out != 0 {
                SetConsoleOutputCP(out);
            }
            if input != 0 {
                SetConsoleCP(input);
            }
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

    /// No code page to claim: a terminal that speaks UTF-8 already reads UTF-8,
    /// and the one page this file knows how to set belongs to the other platform.
    pub fn claim_utf8() -> Option<(u32, u32)> {
        None
    }

    pub fn restore_utf8(_pages: (u32, u32)) {}

    /// Nothing to read back: there is no page here to claim, so the only caller
    /// this has is a test asserting exactly that, and it is compiled only for
    /// one. Left here rather than moved into the tests because the Windows side
    /// has the same function with the same signature, and a test that reads the
    /// page on both platforms is what keeps the two sides honest.
    #[cfg(test)]
    pub fn code_page() -> Option<(u32, u32)> {
        None
    }
}

pub(crate) use imp::{disable_vt_input, input_mode, keep_mouse_mode, restore_vt_input};

#[cfg(test)]
mod tests {
    use super::imp::code_page;
    use super::*;

    /// The pages belong to the console, not to the test that claims them: two of
    /// these running at once each read the other's claim as the page that was
    /// there before, and the outer one then hands back UTF-8 to a console that
    /// started on something else. The lock makes them take turns.
    ///
    /// A poisoned lock still hands the console back: the assertion that fails is
    /// the one below, and a panic here would blame the wrong test.
    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        static TURN: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        TURN.get_or_init(|| std::sync::Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Claiming the pages makes the console read UTF-8, and dropping hands back
    /// the pair it found.
    ///
    /// The claim is process-wide, so this is the one place that asserts on it;
    /// a runner with no console attached skips rather than inventing an answer.
    #[test]
    fn claiming_utf8_sets_the_page_and_gives_it_back() {
        let _turn = one_at_a_time();
        let Some(before) = code_page() else {
            return;
        };
        {
            let _claim = Utf8Console::claim();
            assert_eq!(
                code_page().map(|(out, _)| out),
                Some(65001),
                "the output page is what a glyph is written under"
            );
        }
        assert_eq!(code_page(), Some(before), "the console got its page back");
    }

    /// Claiming twice and dropping in either order leaves the console on the page
    /// it started from: a guard that outlived another one must not hand back a
    /// page the second one still needs.
    #[test]
    fn a_nested_claim_restores_what_the_outer_one_found() {
        let _turn = one_at_a_time();
        let Some(before) = code_page() else {
            return;
        };
        let outer = Utf8Console::claim();
        let inner = Utf8Console::claim();
        drop(inner);
        assert_eq!(
            code_page().map(|(out, _)| out),
            Some(65001),
            "the inner guard restored the page the outer one needs"
        );
        drop(outer);
        assert_eq!(code_page(), Some(before));
    }
}
