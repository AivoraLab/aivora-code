//! Aivora Code terminal UI: intro, Kaiyo Shark, transcript.
//!
//! The live interface is four tiers, top to bottom: the transcript (the
//! banner scrolls away inside it), the line that says what is running, the
//! composer it feeds, and one line of where you are. Geometry lives in
//! [`layout`], the two thin bars in [`bottom_bar`]; this module owns the
//! scene, the state and the frame.
//!
//! Scene: a coral pixel "A" grows in, slides into place as the
//! first letter of AIVORA CODE (tui-big-text), a beach wave rolls
//! in below and crashes with spray under a corner moon, then the
//! sun rises and the sky brightens (half-block pixel canvas)
//! before the main interface coalesces in (tachyonfx), where the
//! chibi cat mascot appears. Enter skips, r replays,
//! q / Esc / Ctrl+C quits.

use ratatui::{
    crossterm::event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
        MouseButton, MouseEventKind,
    },
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation,
        ScrollbarState,
    },
    Frame,
};
use std::{
    io,
    sync::mpsc::{Receiver, Sender},
    time::{Duration, Instant},
};
use tachyonfx::{fx, EffectManager};
use tui_big_text::{BigText, PixelSize};
use unicode_width::UnicodeWidthStr;

mod bottom_bar;
pub mod commands;
mod composer_title;
// The two languages the surface speaks, and the words each one uses. The words
// live beside each other so a translation cannot go missing quietly, and the
// surface keeps its own [`Lang`] because this crate depends on no other crate in
// the workspace and the word a config file holds is translated at the seam.
pub mod lang;
pub use lang::Lang;
mod console;
pub use console::Utf8Console;
pub mod context_panel;
mod layout;
// The "MCP" dock: the panel the composer opens with `/mcp`, where each configured
// server is switched on or off, reloaded or written down.
pub mod mcp_panel;
// The "Select Model" dock: the panel the composer opens with `/model`, and the
// click target the model's name on the composer's border is.
pub mod model_panel;
// The mouse geography and the drag selection are written in parallel with this
// file. The frame fills the regions and paints the selection; the event loop
// that consumes the rest (`hit`, `WHEEL_STEP`, `Selection::text`, `copy`) is
// wired separately, so until it lands part of both modules reads as dead.
#[allow(
    dead_code,
    reason = "hit, WHEEL_STEP, Selection::text and copy are called from the event wiring"
)]
mod mouse;
pub mod palette;
mod palette_view;
// The plan panel: what a plan the agent offered is answered on — its words, its
// steps, and the three choices that run it, revise it or drop it.
pub mod plan_panel;
mod queue;
mod selection;
pub mod sessions;
mod sessions_view;
// What a finished turn cost: the dim line under it and the note the model is
// handed on the next one. Public because the binary composes that note from the
// same value the page draws, which is the only way the two can agree.
pub mod spend;
// The "Settings" dock: the panel the composer opens with `/settings`, where the
// language, the two switches a run keeps in its config file and the gate's posture
// are each one row away from their next value.
pub mod settings_panel;
// The "Skills" dock: the panel the composer opens with `/skills`, where each
// discovered pack is switched on or off and what the ones that are on cost.
pub mod skills_panel;
mod sticky;
mod transcript;

// The scene, the state and the frame: one surface, split across the
// modules that paint it and the ones that drive it. Every name it had
// stays reachable from here, so a caller of the crate sees no change.
mod app;
mod app_input;
mod app_mouse;
mod app_panels;
mod banner;
mod composer;
mod docks;
mod draw;
mod event_loop;
mod events;
// The chip that takes a reader who scrolled away back to the tail: drawn in the
// loading tier, above the composer's own rule.
mod jump;
mod splash;
mod state;
mod text;
mod theme;
// The plan bar: `≡ 3/7` and the step in hand, on the loading tier's first row,
// with the checklist a press on it opens.
mod todo_bar;

pub(crate) use banner::*;
pub(crate) use composer::*;
pub(crate) use docks::*;
pub(crate) use draw::*;
pub(crate) use splash::*;
pub(crate) use state::*;
pub(crate) use text::*;
pub(crate) use theme::*;

pub use event_loop::run;
pub use events::{ApprovalChoice, Decision, UiEvent, UiRequest};
pub use state::{Activity, HeaderInfo, Options, TodoItem, TodoStatus};

use bottom_bar::{FooterInput, Window};
use context_panel::ContextBreakdown;
use mouse::{Hover, Regions, Target, WHEEL_STEP};
use selection::Selection;
use transcript::{Entry, ToolResult};

#[cfg(test)]
mod stream_blocks;
