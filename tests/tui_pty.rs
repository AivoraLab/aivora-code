//! Smoke tests that drive the real `aivora` binary through a pseudo
//! terminal, so the surface is exercised the way a person runs it.
//!
//! The unit tests in `aivora-tui` render into a `TestBackend` and read the
//! frame back; they cannot see a terminal handshake, an alternate screen, a
//! resize or an exit. This file covers exactly that, and nothing else.
//!
//! Rules these tests keep:
//!
//! - **No fixed sleeps.** Every wait names what it waits for and fails at a
//!   deadline instead of guessing how long a redraw takes. The first wait gets
//!   [`STARTUP`] for the process to paint at all, every later one gets
//!   [`DEADLINE`], so a test cannot run past 14 seconds. See
//!   `docs/testing.md`.
//! - **The grid, not the byte stream.** Windows ConPTY renders the child's
//!   output into a screen of its own and re-emits that, so raw ANSI bytes are
//!   not a stable oracle. Assertions read cells and text.
//! - **Nothing real is touched.** The child gets a throwaway `USERPROFILE`
//!   (sessions, skills, hooks), a throwaway working directory (project
//!   telemetry) and an endpoint on the loopback interface that is never
//!   called: no turn is started, every command here is local.
//!
//! Windows only: the pseudo terminal comes from ConPTY, through the
//! `portable-pty` crate that `termlens` drives.

#![cfg(windows)]

use std::time::Duration;

use tempfile::TempDir;
use termlens::{Key, Screen, Terminal};

/// How long the child may take to paint its first frame. A full `cargo test
/// --workspace` loads many test binaries at once, and startup (config, store,
/// first draw) has been measured past three seconds under that load — and past
/// eight once the TUI grew a session list, so the first wait gets the room the
/// later ones do not need.
const STARTUP: Duration = Duration::from_secs(12);

/// The ceiling for every wait after startup: the UI answers those itself.
/// `STARTUP` plus three of these bounds a test at 18 seconds.
const DEADLINE: Duration = Duration::from_secs(2);

/// What a fresh run draws first: the splash. Its footer is the stable anchor
/// on that frame, because the art and the subtitle animate while the key hint
/// stays put.
const SPLASH: &str = "enter: skip";

/// What the page draws once the splash is gone, so a test waits for the UI
/// rather than for a duration. The wordmark is the one line of the banner that
/// is on it in every configuration: the greeting names the model when a session
/// opened on one, and says nothing about it when none did.
const WELCOME: &str = "AIVORA CODE";

/// The colour the banner paints the wordmark with (`CYAN` in `aivora-tui`).
const WORDMARK: termlens::Color = termlens::Color::Rgb(56, 214, 238);

/// A running `aivora` in a pseudo terminal, plus the temp home it owns.
struct App {
    terminal: Terminal,
    /// Dropped after the terminal: the child is reaped before the directory it
    /// sits in disappears.
    _home: TempDir,
}

impl App {
    /// Start the binary in a terminal, isolated from this machine's config.
    fn start() -> App {
        let home = TempDir::new().expect("a temp directory");
        let root = home.path().to_path_buf();
        let terminal = Terminal::builder()
            .size(100, 30)
            .timeout(STARTUP)
            // Redirect every user-scoped location the binary knows about, so a
            // real `~/.aivora` never takes part. The rest of the environment is
            // inherited on purpose: a Windows child needs `SystemRoot` and
            // friends to start at all.
            .env("USERPROFILE", &root)
            .env("HOME", &root)
            .env("APPDATA", &root)
            .env("LOCALAPPDATA", &root)
            // The one the binary reads first: its own variable beats every
            // home-directory lookup above, so redirecting the homes alone left a
            // real `~/.aivora` taking part — a workspace and a session row per
            // test, in the state directory of whoever ran the suite.
            .env("AIVORA_HOME", &root)
            .current_dir(&root)
            // An endpoint that is never called. The flags also win over any
            // `AIVORA_*` variable inherited from the shell.
            .arg("--base-url")
            .arg("http://127.0.0.1:9/v1")
            .arg("--api-key")
            .arg("smoke-test")
            .arg("--model")
            .arg("smoke-model")
            .spawn(env!("CARGO_BIN_EXE_aivora"))
            .expect("aivora starts in a pseudo terminal");
        App {
            terminal,
            _home: home,
        }
    }

    /// Wait for the frame to say something, then hand the screen back.
    fn wait_for(&mut self, needle: &str, timeout: Duration) -> Screen {
        self.terminal
            .wait_until_for(|screen| screen.contains(needle), timeout)
            .unwrap_or_else(|error| {
                panic!(
                    "the frame never showed {needle:?}: {error}\n{}",
                    self.terminal.screen()
                )
            });
        self.terminal.screen()
    }

    /// A run opens on the eight second splash. Enter leaves it for the page,
    /// which is what every test below wants to be looking at.
    fn skip_splash(&mut self) -> Screen {
        let splash = self.wait_for(SPLASH, STARTUP);
        assert!(
            splash.contains("enter: skip"),
            "the splash names the key that leaves it: {splash}"
        );
        self.terminal.send(Key::Enter).expect("skip the splash");
        self.wait_for(WELCOME, DEADLINE);
        // The splash dissolves into the page over ~650 ms, so the first frame
        // that carries the banner is still being scrambled cell by cell. Wait
        // for the picture to stop changing rather than guessing how long that
        // takes; the returned screen is the settled one.
        self.terminal
            .wait_stable_for(Duration::from_millis(150), DEADLINE)
            .expect("the page settles after the splash")
    }
}

/// The UI comes up on a real console: a splash, then a page with a banner and
/// a composer, and styles that reached the grid rather than being dropped.
#[test]
fn tui_starts_and_renders_welcome() {
    let mut app = App::start();
    let screen = app.skip_splash();

    assert_eq!(screen.size(), (100, 30), "the pty size is the grid size");

    // Two dimensions of content, not one stream of text: the banner sits at
    // the top of the page and the composer at the bottom.
    let (banner_row, _) = screen
        .find("AIVORA CODE")
        .unwrap_or_else(|| panic!("the banner is drawn: {screen}"));
    let composer_row = (0..screen.size().1)
        .find(|row| screen.row_text(*row).contains('❯'))
        .expect("the composer is drawn");
    assert!(
        banner_row < composer_row,
        "the banner sits above the composer: {screen}"
    );

    // The wordmark is painted, not merely present.
    let (row, col) = screen.find("AIVORA CODE").expect("the banner is drawn");
    let cell = screen.cell(row, col).expect("the first banner glyph");
    assert_eq!(
        cell.style().fg,
        WORDMARK,
        "the wordmark keeps its colour through ConPTY: {screen}"
    );
}

/// A slash command is served locally and written into the transcript, and a
/// resize neither kills the app nor leaves it unable to answer.
#[test]
fn tui_handles_slash_command_and_resize() {
    let mut app = App::start();
    app.skip_splash();

    app.terminal.send_str("/help").expect("type /help");
    app.terminal.send(Key::Enter).expect("submit it");
    // The run configured nothing, so it speaks the default language: the key
    // line under the command list is the English one.
    let screen = app.wait_for("keys: Enter sends", DEADLINE);
    assert!(
        screen.contains("/quit"),
        "the help lists the commands: {screen}"
    );

    // ConPTY applies a resize on its own thread and repaints from the old
    // layout, so what proves the app survived is a command answered after it,
    // never the size alone.
    app.terminal.resize(80, 24).expect("resize the pty");
    // An argument, because `/model` on its own is a panel the surface draws
    // rather than a line the binary answers: this test wants an answer after the
    // resize, and naming the model is the command that gives one.
    app.terminal
        .send_str("/model smoke-model")
        .expect("type /model");
    app.terminal.send(Key::Enter).expect("submit it");
    let screen = app.wait_for("model: smoke-model", DEADLINE);

    assert_eq!(screen.size(), (80, 24), "the grid follows the resize");
    assert!(
        !screen.contains("panicked"),
        "the resize is handled, not fatal: {screen}"
    );
}

/// A slash opens the palette on a real terminal: the popup lists what this
/// build can run, and `Esc` takes it away without touching the composer.
#[test]
fn tui_opens_the_palette_on_a_slash() {
    let mut app = App::start();
    app.skip_splash();

    app.terminal.send_str("/").expect("type a slash");
    // "this list" is the summary of `/help` in the popup: the banner names the
    // commands too, but not what they do.
    let screen = app.wait_for("this list", DEADLINE);
    assert!(
        screen.contains("/help"),
        "the popup lists the commands: {screen}"
    );

    app.terminal.send(Key::Esc).expect("put it away");
    app.terminal
        .wait_until_for(|screen| !screen.contains("this list"), DEADLINE)
        .expect("the popup closes without leaving the page");
}

/// Leaving is clean: the process ends on its own, and the terminal is closed
/// after the child is reaped so `ClosePseudoConsole` cannot block on a full
/// pipe.
#[test]
fn tui_exits_cleanly() {
    let mut app = App::start();
    app.skip_splash();

    app.terminal.send_str("/exit").expect("type /exit");
    app.terminal.send(Key::Enter).expect("submit it");
    let status = app
        .terminal
        .wait_exit_for(DEADLINE)
        .expect("the process ends within the deadline");
    assert!(status.success(), "a clean exit: {status}");

    // Dropping the terminal closes the master and reaps the child; doing it
    // here rather than implicitly at the end of the test keeps a failure
    // inside this assertion instead of inside a destructor.
    drop(app);
}
