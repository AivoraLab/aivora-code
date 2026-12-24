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
mod console;
pub use console::Utf8Console;
pub mod context_panel;
mod layout;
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
mod queue;
mod selection;
pub mod sessions;
mod sessions_view;
// The "Skills" dock: the panel the composer opens with `/skills`, where each
// discovered pack is switched on or off and what the ones that are on cost.
pub mod skills_panel;
mod sticky;
mod transcript;

use bottom_bar::{FooterInput, Window};
use context_panel::ContextBreakdown;
use mouse::{Hover, Regions, Target, WHEEL_STEP};
use selection::Selection;
use transcript::{Entry, ToolResult};

const SPLASH_MS: u128 = 8000;
/// The most rows the palette lists before it scrolls: enough to see the
/// commands this build answers, short enough to leave the page readable.
const PALETTE_ROWS: usize = 8;
/// The `/context` dock's content: the title, the mark, the bar, six legend rows
/// and the keys — eleven rows of panel, plus the one row of padding the frame
/// spends at each end. `layout::context_rows` counts the border itself, so this
/// is what the panel gets to draw in.
const CONTEXT_CONTENT: u16 = 11 + 2;
const WAVE_START_MS: u128 = 2400;
const WAVE_END_MS: u128 = 4600;

#[derive(Clone, Copy, PartialEq)]
struct Rgb(u8, u8, u8);

impl Rgb {
    fn lerp(self, other: Rgb, t: f32) -> Rgb {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
        Rgb(
            mix(self.0, other.0),
            mix(self.1, other.1),
            mix(self.2, other.2),
        )
    }
    fn color(self) -> Color {
        Color::Rgb(self.0, self.1, self.2)
    }
}

const SKY_TOP: Rgb = Rgb(4, 8, 20);
const SKY_LOW: Rgb = Rgb(10, 42, 66);
const SEA_TOP: Rgb = Rgb(14, 116, 144);
const SEA_DEEP: Rgb = Rgb(6, 62, 96);
const SAND: Rgb = Rgb(232, 197, 141);
const SAND_DARK: Rgb = Rgb(196, 154, 96);
const FOAM: Rgb = Rgb(240, 253, 255);
const CORAL: Rgb = Rgb(255, 107, 74);
const CYAN: Rgb = Rgb(56, 214, 238);

// Transcript palette: one ocean family, so the whole surface reads as one
// scene instead of a pile of default terminal colours.
const USER_TEXT: Rgb = Rgb(226, 244, 255);
const ASSIST_TEXT: Rgb = Rgb(240, 249, 255);
const NOTE: Rgb = Rgb(148, 163, 184);
const TOOL_NAME: Rgb = Rgb(56, 214, 238);
const TOOL_DETAIL: Rgb = Rgb(148, 163, 184);
const OK: Rgb = Rgb(134, 239, 172);
const ERR: Rgb = Rgb(252, 165, 165);
const CODE_TEXT: Rgb = Rgb(165, 243, 252);
/// The prompt marker and the rule under it: warm, so a turn starts clearly.
const PROMPT: Rgb = Rgb(251, 146, 60);
/// The key a hint names, inside a sentence that is otherwise muted: a soft blue,
/// so the eye finds what to press without the sentence becoming a warning. Pale
/// enough to read on a dark page, and quieter than the cyan the tool names use.
const HINT_KEY: Rgb = Rgb(125, 211, 252);
const RULE: Rgb = Rgb(30, 64, 88);
/// The group summary line and its vertical bar: present, never loud.
const GROUP: Rgb = Rgb(148, 163, 184);
const GROUP_BAR: Rgb = Rgb(51, 85, 110);
/// Reasoning text, kept apart from the reply by being lighter and italic.
const THOUGHT_TEXT: Rgb = Rgb(125, 211, 252);
/// A drag-selection: deep sea behind the text, which is left bright enough to
/// read through the highlight.
const SELECT_BG: Rgb = Rgb(12, 74, 110);
const SELECT_TEXT: Rgb = Rgb(240, 249, 255);
fn hash(x: i32, y: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^ (h >> 16)
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Half-block pixel canvas: each terminal cell holds two pixels.
struct Canvas {
    w: usize,
    h: usize, // pixel rows = cell rows * 2
    px: Vec<Option<Rgb>>,
}

impl Canvas {
    fn new(w: u16, rows: u16) -> Self {
        Canvas {
            w: w as usize,
            h: rows as usize * 2,
            px: vec![Some(SKY_TOP); w as usize * rows as usize * 2],
        }
    }
    fn set(&mut self, x: i32, y: i32, c: Rgb) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            self.px[y as usize * self.w + x as usize] = Some(c);
        }
    }
    fn blend(&mut self, x: i32, y: i32, c: Rgb, a: f32) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            let i = y as usize * self.w + x as usize;
            self.px[i] = Some(self.px[i].unwrap_or(c).lerp(c, a));
        }
    }
    fn render(&self, frame: &mut Frame, area: Rect) {
        let buf = frame.buffer_mut();
        for row in 0..area.height {
            for col in 0..area.width {
                let top = self.px[(row as usize * 2) * self.w + col as usize];
                let bottom = self.px[(row as usize * 2 + 1) * self.w + col as usize];
                let cell = &mut buf[(area.x + col, area.y + row)];
                match (top, bottom) {
                    (Some(top), Some(bottom)) => {
                        cell.set_symbol("▀");
                        cell.set_fg(top.color());
                        cell.set_bg(bottom.color());
                    }
                    (Some(top), None) => {
                        cell.set_symbol("▀");
                        cell.set_fg(top.color());
                        cell.set_bg(Color::Reset);
                    }
                    (None, Some(bottom)) => {
                        cell.set_symbol("▄");
                        cell.set_fg(bottom.color());
                        cell.set_bg(Color::Reset);
                    }
                    (None, None) => {
                        cell.set_symbol(" ");
                        cell.set_bg(Color::Reset);
                    }
                }
            }
        }
    }

    /// The same pixels as one row of half-block spans per cell row.
    ///
    /// The splash paints straight into the buffer; the banner has to sit in a
    /// transcript line instead, so it takes the art as text.
    fn spans(&self) -> Vec<Vec<Span<'static>>> {
        let mut out = Vec::with_capacity(self.h / 2);
        for row in 0..self.h / 2 {
            let mut line = Vec::with_capacity(self.w);
            for col in 0..self.w {
                let top = self.px[(row * 2) * self.w + col];
                let bottom = self.px[(row * 2 + 1) * self.w + col];
                line.push(match (top, bottom) {
                    (Some(top), Some(bottom)) => {
                        Span::styled("▀", Style::default().fg(top.color()).bg(bottom.color()))
                    }
                    (Some(top), None) => Span::styled("▀", Style::default().fg(top.color())),
                    (None, Some(bottom)) => Span::styled("▄", Style::default().fg(bottom.color())),
                    (None, None) => Span::raw(" "),
                });
            }
            out.push(line);
        }
        out
    }
}

fn dawn_p(splash_ms: u128) -> f32 {
    ease_out(((splash_ms.saturating_sub(4500)) as f32 / 3300.0).clamp(0.0, 1.0))
}

fn sky_color(y: f32, horizon: f32, dawn: f32) -> Rgb {
    let top = SKY_TOP.lerp(Rgb(96, 165, 250), dawn);
    let low = SKY_LOW.lerp(Rgb(254, 215, 170), dawn);
    top.lerp(low, (y / horizon).clamp(0.0, 1.0))
}

/// Paint sky, sea, sand, rolling waves, the big crash and spray.
fn paint_beach(cv: &mut Canvas, t: f32, splash_ms: u128) {
    let w = cv.w as i32;
    let h = cv.h as i32;
    let horizon = (h as f32 * 0.66) as i32;
    let shore_base = h as f32 * 0.86;
    let dawn = dawn_p(splash_ms);

    // Sky + stars + moon.
    for y in 0..h {
        for x in 0..w {
            cv.set(x, y, sky_color(y as f32, horizon as f32, dawn));
        }
    }
    for i in 0..38 {
        let x = (hash(i, 7) % cv.w as u32) as i32;
        let y = (hash(i, 13) % (horizon.max(1) as u32)) as i32;
        let twinkle = ((t * 2.0 + i as f32).sin() * 0.5 + 0.5) * 0.45 * (1.0 - dawn);
        cv.blend(x, y, FOAM, twinkle);
    }
    // Crescent moon in the top-left corner, fading as dawn comes.
    if dawn < 0.85 {
        let orbit = dawn * 0.9 + splash_ms as f32 / 8000.0 * 0.35;
        let (mx, my, mr) = (10.0f32 + orbit * 4.0, 8.0f32 + orbit * 9.0, 5.0f32);
        for y in 0..30 {
            for x in 0..26 {
                let d = ((x as f32 - mx).powi(2) + ((y as f32 - my) * 1.35).powi(2)).sqrt();
                let cut = ((x as f32 - mx - 2.3 * orbit.cos()).powi(2)
                    + ((y as f32 - my + 1.2 - orbit.sin() * 2.0) * 1.35).powi(2))
                .sqrt();
                if d < mr && cut > mr * 0.78 {
                    cv.blend(x, y, Rgb(254, 243, 199), (1.0 - dawn / 0.85) * 0.95);
                }
            }
        }
    }
    // Sun rising on the right during the long dawn segment.
    if dawn > 0.0 {
        let sx = w as f32 * 0.86;
        let sy = horizon as f32 + 9.0 - dawn * 27.0;
        for y in 0..horizon {
            for x in 0..w {
                let dx = x as f32 - sx;
                let dy = (y as f32 - sy) * 1.35;
                let d = (dx * dx + dy * dy).sqrt();
                if d < 6.0 {
                    cv.set(x, y, Rgb(253, 224, 71));
                } else if d < 30.0 {
                    // Glow plus twelve slowly rotating light rays.
                    let ang = dy.atan2(dx);
                    let ray = (ang * 6.0 + t * 0.5).sin().abs();
                    let ray_a = if ray > 0.86 {
                        (ray - 0.86) / 0.14 * 0.30
                    } else {
                        0.0
                    };
                    let glow = (1.0 - (d - 6.0) / 24.0).max(0.0);
                    cv.blend(
                        x,
                        y,
                        Rgb(251, 191, 36),
                        (glow * glow * 0.38 + ray_a * glow) * dawn,
                    );
                }
            }
        }
    }
    // Big wave envelope: builds, crashes around 62%, recedes.
    let wave_p = if splash_ms < WAVE_START_MS {
        0.0
    } else {
        ((splash_ms - WAVE_START_MS) as f32 / (WAVE_END_MS - WAVE_START_MS) as f32).clamp(0.0, 1.0)
    };
    let crash = (wave_p * std::f32::consts::PI).sin().max(0.0); // 0 -> 1 -> 0
    let wave_cx = w as f32 * 0.58;
    let wave_h = crash * (h as f32 * 0.22);

    for x in 0..w {
        let xf = x as f32;
        // Shoreline: gentle diagonal curve.
        let shore = shore_base + (xf / w as f32) * 4.0 + (xf * 0.05 + t * 0.7).sin() * 0.8;
        // Rolling small crests.
        let roll = (xf * 0.16 - t * 3.2).sin() * 1.1 + (xf * 0.045 - t * 1.4).sin() * 1.6;
        // The big wave: gaussian hump travelling toward shore.
        let dx = (xf - wave_cx) / (w as f32 * 0.20);
        let hump = wave_h * (-dx * dx).exp();
        let sea_top = horizon as f32 + roll - hump;

        for y in 0..h {
            let yf = y as f32;
            if yf >= shore {
                // Sand with a wet band near the waterline.
                let depth = ((yf - shore) / (h as f32 - shore).max(1.0)).clamp(0.0, 1.0);
                let mut c = SAND
                    .lerp(SAND_DARK, depth)
                    .lerp(Rgb(254, 230, 180), dawn * 0.45);
                if yf - shore < 1.5 {
                    c = c.lerp(SEA_TOP, 0.18);
                }
                if hash(x, y).is_multiple_of(23) {
                    c = c.lerp(SAND_DARK, 0.5);
                }
                cv.set(x, y, c);
            } else if yf >= sea_top {
                let depth = ((yf - sea_top) / (shore - sea_top).max(1.0)).clamp(0.0, 1.0);
                let mut c = SEA_TOP
                    .lerp(SEA_DEEP, depth)
                    .lerp(Rgb(45, 212, 191), dawn * 0.35);
                // Foam cap on the big wave and on rolling crests.
                let foam_band = if hump > 3.0 { 2.6 } else { 1.2 };
                if yf - sea_top < foam_band && !hash(x, y / 2).is_multiple_of(3) {
                    c = c.lerp(FOAM, 0.8 * (1.0 - (yf - sea_top) / foam_band));
                }
                // Sparkle.
                if hash(x, y + (t * 6.0) as i32).is_multiple_of(131) {
                    c = c.lerp(FOAM, 0.7);
                }
                // Sunlight glitter path on the water.
                if dawn > 0.0 {
                    let sun_x = w as f32 * 0.86;
                    let spread = 4.0 + depth * 14.0;
                    if (xf - sun_x).abs() < spread
                        && hash(x, y + (t * 9.0) as i32).is_multiple_of(5)
                    {
                        c = c.lerp(Rgb(253, 224, 71), 0.55 * dawn);
                    }
                }
                cv.set(x, y, c);
            }
        }
        // Foam wash running up the sand after the crash.
        if wave_p > 0.55 {
            let wash = ((wave_p - 0.55) / 0.45 * std::f32::consts::PI).sin() * 3.0;
            let mut y = shore as i32;
            while (y as f32) < shore + wash {
                if !hash(x, y).is_multiple_of(4) {
                    cv.blend(x, y, FOAM, 0.55);
                }
                y += 1;
            }
        }
    }

    // Spray: particles burst off the crest as it breaks.
    if wave_p > 0.42 {
        let age = (wave_p - 0.42) / 0.58; // 0..1 since break
        for i in 0..130 {
            let seed = hash(i, 99);
            let ox = wave_cx + ((seed % 100) as f32 / 100.0 - 0.5) * w as f32 * 0.34;
            let vx = ((seed >> 8) % 100) as f32 / 100.0 * 26.0 - 6.0;
            let vy = -(((seed >> 16) % 100) as f32) / 100.0 * 30.0 - 10.0;
            let life = age * 1.15;
            let px = ox + vx * life;
            let py = (horizon as f32 - wave_h * 0.92) + vy * life + 34.0 * life * life;
            let fade = (1.0 - age).clamp(0.0, 1.0);
            if fade > 0.05 {
                cv.blend(px as i32, py as i32, FOAM, fade);
                cv.blend(px as i32 + 1, py as i32, CYAN, fade * 0.6);
            }
        }
    }
}

/// The opening "A": the exact font8x8 glyph tui-big-text renders
/// the wordmark with, scaled up and shrunk back into place, so it
/// is the same font at every size. `scale` 1.0 = one glyph cell
/// per bitmap pixel; `mix` morphs coral into the wordmark gradient.
#[allow(clippy::too_many_arguments)]
fn draw_font_a(
    cv: &mut Canvas,
    cx: f32,
    cy: f32,
    scale: f32,
    alpha: f32,
    mix: f32,
    dawn: f32,
    word_width: f32,
    px_h: f32,
) {
    use font8x8::UnicodeFonts;
    let glyph = font8x8::BASIC_FONTS.get('A').unwrap_or([0; 8]);
    for (row, bits) in glyph.iter().enumerate() {
        for col in 0..8 {
            if bits & (1 << col) == 0 {
                continue;
            }
            // Same per-column gradient the wordmark letters get.
            let gx = col as f32 / word_width.max(1.0);
            let cyan = CYAN.lerp(Rgb(8, 145, 178), dawn);
            let mid = Rgb(255, 255, 255).lerp(Rgb(71, 85, 105), dawn);
            let grad = cyan.lerp(mid, gx * 2.0);
            let c = CORAL.lerp(grad, mix);
            let x0 = cx + (col as f32 - 4.0) * scale;
            let y0 = cy + (row as f32 - 4.0) * px_h * scale;
            for yy in y0 as i32..(y0 + px_h * scale).ceil() as i32 {
                for xx in x0 as i32..(x0 + scale).ceil() as i32 {
                    if alpha >= 0.99 {
                        cv.set(xx, yy, c);
                    } else {
                        cv.blend(xx, yy, c, alpha);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------
// Kaiyo Shark mascot: 18x10 pixel bitmap, six states, half-block.
// ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
#[allow(
    dead_code,
    reason = "Done and Sleeping are drawn but not yet picked by App::shark"
)]
enum SharkState {
    Idle,
    Thinking,
    Working,
    Done,
    Error,
    Sleeping,
}

fn draw_shark(cv: &mut Canvas, ox: i32, oy: i32, state: SharkState, t: f32) {
    // B body, D dark fin/tail, W belly. Eye drawn per state.
    const SHARK: [&str; 10] = [
        "       DD         ",
        "      DBD         ",
        "    BBBBB      D  ",
        "  BBBBBBBBB   BB  ",
        " BBBBBBBBBBBB B   ",
        "BBBBBBBBBBBBBBB BB",
        " BBBBBBBBBBBB   D ",
        "  BBWWWWWWBBB     ",
        "   BWWWWWW        ",
        "                  ",
    ];
    let body = Rgb(56, 189, 248);
    let dark_fin = Rgb(2, 132, 199);
    let belly = Rgb(224, 242, 254);
    let swim = ((t * 2.4).sin() * 1.0).round() as i32;
    for (row, line) in SHARK.iter().enumerate() {
        for (col, ch) in line.chars().enumerate() {
            let c = match ch {
                'B' => body,
                'D' => dark_fin,
                'W' => belly,
                _ => continue,
            };
            cv.set(ox + col as i32 + swim, oy + row as i32, c);
        }
    }
    let eye = Rgb(8, 47, 73);
    match state {
        SharkState::Working | SharkState::Sleeping => {
            for dx in 3..6 {
                cv.set(ox + dx + swim, oy + 5, eye);
            }
        }
        SharkState::Done => {
            cv.set(ox + 4 + swim, oy + 5, eye);
            cv.set(ox + 7 + swim, oy + 4, eye);
            cv.set(ox + 7 + swim, oy + 6, eye);
        }
        SharkState::Error => cv.set(ox + 4 + swim, oy + 5, Rgb(248, 113, 113)),
        _ => cv.set(ox + 4 + swim, oy + 5, eye),
    }
    // State accessories.
    match state {
        SharkState::Thinking => {
            for i in 0..3 {
                let rise = ((t * 1.6 + i as f32 * 0.33) % 1.0 * 3.0) as i32;
                cv.set(ox + 4 + i * 3, oy - rise, belly);
            }
        }
        SharkState::Working => {
            for (i, len) in [3, 4, 3].iter().enumerate() {
                let x0 = ox + 19 + ((t * 6.0 + i as f32) as i32 % 2);
                for dx in 0..*len {
                    if x0 + dx < ox + 24 {
                        cv.set(x0 + dx, oy + 2 + i as i32 * 2, belly);
                    }
                }
            }
        }
        SharkState::Done => {
            let spark = Rgb(251, 191, 36);
            let (sx, sy) = (ox + 1, oy - 1);
            for (dx, dy) in [(0, -1), (-1, 0), (0, 0), (1, 0), (0, 1)] {
                cv.set(sx + dx, sy + dy, spark);
            }
        }
        SharkState::Error => {
            cv.set(ox + 3, oy - 2, Rgb(248, 113, 113));
            cv.set(ox + 3, oy - 1, Rgb(248, 113, 113));
            cv.set(ox + 3, oy + 1, Rgb(248, 113, 113));
        }
        SharkState::Sleeping => {
            for i in 0..3 {
                let zx = ox + 17 + i * 2;
                let zy = oy - i;
                for dx in 0..3 {
                    cv.set(zx + dx, zy, belly);
                }
                cv.set(zx + 1, zy + 1, belly);
            }
        }
        SharkState::Idle => {}
    }
}

fn title_area(area: Rect) -> Rect {
    let height = if area.height >= 30 { 8 } else { 4 };
    Rect {
        x: area.x,
        y: area.y + (area.height * 14 / 100).max(1),
        width: area.width,
        height,
    }
}

fn draw_splash(frame: &mut Frame, version: &str, ms: u128, t: f32) {
    let area = frame.area();
    let ta = title_area(area);
    let wide = area.width >= 96;
    // The opening A becomes the first letter of the wordmark: it
    // grows center stage, then slides left and shrinks into place
    // while IVORA CODE unfolds out of it.
    let rest = if wide { "IVORA CODE" } else { "IVORA" };
    let glyph_w = 8u16;
    let total_w = glyph_w * (rest.len() as u16 + 1);
    let text_left = area.x + area.width.saturating_sub(total_w) / 2;
    let rest_left = text_left + glyph_w;
    let rest_w = glyph_w * rest.len() as u16;
    let a_target = (text_left as f32 + 4.0, (ta.y * 2 + ta.height) as f32);
    let px_h = if ta.height >= 8 { 2.0 } else { 1.0 };
    // (cx, cy, scale, color mix) along the A's journey.
    let a_at = |ms: u128| -> (f32, f32, f32, f32) {
        if ms < 900 {
            let p = ease_out(ms as f32 / 900.0);
            (area.width as f32 / 2.0, a_target.1, 0.5 + p * 1.4, 0.0)
        } else if ms < 1700 {
            let p = ease_out((ms - 900) as f32 / 800.0);
            let cx = area.width as f32 / 2.0 + (a_target.0 - area.width as f32 / 2.0) * p;
            let cy = a_target.1 - (p * std::f32::consts::PI).sin() * 4.0;
            (cx, cy, 1.9 - 0.9 * p, p)
        } else {
            (a_target.0, a_target.1, 1.0, 1.0)
        }
    };

    let mut cv = Canvas::new(area.width, area.height);
    paint_beach(&mut cv, t, ms);
    // Motion ghosts trailing the A as it slides into place.
    if (900..1700).contains(&ms) {
        for (back, alpha) in [(110u128, 0.08f32), (220, 0.04)] {
            let (gx, gy, gs, gm) = a_at(ms.saturating_sub(back));
            draw_font_a(&mut cv, gx, gy, gs, alpha, gm, 0.0, total_w as f32, px_h);
        }
    }
    let (ax, ay, asc, am) = a_at(ms);
    draw_font_a(
        &mut cv,
        ax,
        ay,
        asc,
        1.0,
        am,
        dawn_p(ms),
        total_w as f32,
        px_h,
    );
    cv.render(frame, area);

    // IVORA CODE unfolds left to right, starting as the A lands.
    if ms >= 1600 {
        let p = ease_out(((ms - 1600) as f32 / 900.0).clamp(0.0, 1.0));
        let size = if area.height >= 30 {
            PixelSize::Full
        } else {
            PixelSize::HalfHeight
        };
        let wordmark = BigText::builder()
            .pixel_size(size)
            .style(Style::default().fg(Color::White))
            .alignment(Alignment::Left)
            .lines(vec![Line::from(rest)])
            .build();
        frame.render_widget(
            wordmark,
            Rect {
                x: rest_left,
                y: ta.y,
                width: rest_w,
                height: ta.height,
            },
        );
        let reveal_x = rest_left + (rest_w as f32 * p) as u16;
        let horizon = area.height as f32 * 0.66;
        let buf = frame.buffer_mut();
        for y in ta.y..ta.y + ta.height {
            for x in rest_left..rest_left + rest_w {
                let cell = &mut buf[(x, y)];
                if x > reveal_x {
                    let c = sky_color((y - area.y) as f32 * 2.0, horizon * 2.0, dawn_p(ms));
                    cell.set_symbol(" ");
                    cell.set_fg(c.color());
                    cell.set_bg(c.color());
                } else if cell.symbol() == "█" {
                    let gx = (x - text_left) as f32 / total_w.max(1) as f32;
                    let dawn = dawn_p(ms);
                    let cyan = CYAN.lerp(Rgb(8, 145, 178), dawn);
                    let mid = Rgb(255, 255, 255).lerp(Rgb(71, 85, 105), dawn);
                    let coral = CORAL.lerp(Rgb(234, 88, 12), dawn);
                    let mut c = if gx < 0.5 {
                        cyan.lerp(mid, gx * 2.0)
                    } else {
                        mid.lerp(coral, (gx - 0.5) * 2.0)
                    };
                    if reveal_x - x <= 2 && p < 1.0 {
                        c = Rgb(255, 255, 255); // sparkle at the reveal edge
                    }
                    cell.set_fg(c.color());
                }
            }
        }

        // Subtitle fades in under the wordmark.
        let sub_p = ease_out((ms.saturating_sub(2300) as f32 / 700.0).clamp(0.0, 1.0));
        if sub_p > 0.0 {
            let c = SKY_LOW
                .lerp(Rgb(186, 230, 253), sub_p)
                .lerp(Rgb(51, 65, 85), dawn_p(ms));
            let sub = Paragraph::new(format!("AI coding agent  ·  v{version}"))
                .alignment(Alignment::Center)
                .style(
                    Style::default().fg(c.color()).bg(sky_color(
                        (ta.y + ta.height + 1) as f32 * 2.0,
                        area.height as f32 * 1.32,
                        dawn_p(ms),
                    )
                    .color()),
                );
            frame.render_widget(
                sub,
                Rect {
                    x: area.x + area.width.saturating_sub(26) / 2,
                    y: ta.y + ta.height + 1,
                    width: 26,
                    height: 1,
                },
            );
        }
    }

    // Quiet hint, bottom-left over the sand.
    let hint = Paragraph::new("enter: skip   q: quit").style(
        Style::default()
            .fg(Rgb(120, 84, 48).color())
            .bg(SAND.color()),
    );
    frame.render_widget(
        hint,
        Rect {
            x: area.x + 2,
            y: area.y + area.height - 1,
            width: 21,
            height: 1,
        },
    );
}

// ---------------------------------------------------------------------
// Live interface: real agent events over channels, no demo script.
// ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ApprovalChoice {
    Once,
    Always,
    Deny,
}

/// What the surface asks the binary for while the Sessions page is open.
///
/// The TUI is the last crate in the chain and reads no store, so everything the
/// page shows travels one way and every question travels the other.
pub enum UiRequest {
    /// Send the stored sessions: the page was opened, or refreshed.
    List,
    /// Send the stored conversation of `id` for the page's right column.
    Preview(String),
    /// Open `id` here, or start a fresh session when the id is empty.
    Open(String),
    /// Put `id` in the drawer, or take it out: the store keeps the timestamp.
    Archive { id: String, archived: bool },
    /// Give `id` the reader's own name, which the store must remember so a
    /// title taken from its first message cannot win over it later.
    Rename { id: String, name: String },
    /// Mark `id` read or unread, for the `●` the list shows.
    Read { id: String, read: bool },
    /// Send the breakdown of the window for the `/context` panel: what the four
    /// fixed parts hold, what is spent on the conversation, and the reserve the
    /// agent compacts at.
    Context,
    /// Send the configured models, with the profile the session is running, for
    /// the `/model` panel.
    Models,
    /// Run the profile `id` in this session; `save` writes the choice to the
    /// config file, and `false` keeps it for this session only.
    ApplyModel {
        id: String,
        thinking: model_panel::Thinking,
        save: bool,
    },
    /// State `id`'s context window, or drop the override with `None`.
    SetContext { id: String, window: Option<u64> },
    /// Set `id`'s thinking level.
    SetThinking {
        id: String,
        thinking: model_panel::Thinking,
    },
    /// Add a profile from the panel's form.
    AddModel {
        id: String,
        model: String,
        base_url: String,
        api_key_env: String,
        context: Option<u64>,
        thinking: model_panel::Thinking,
    },
    /// Write the panel's form over the profile the file already holds: `original`
    /// is the table the edit was filled from and `id` is what it is called
    /// afterwards, because an edit can rename it.
    UpdateModel {
        id: String,
        original: String,
        model: String,
        base_url: String,
        api_key_env: String,
        context: Option<u64>,
        thinking: model_panel::Thinking,
    },
    /// Remove profile `id` from the config file.
    DeleteModel { id: String },
    /// Ask the endpoint at `base_url` what models it lists, authorised with the
    /// key `api_key_env` names. The surface resolves neither a URL nor an
    /// environment variable: both are the binary's, and the answer comes back as
    /// [`UiEvent::ModelsFetched`].
    FetchModels {
        base_url: String,
        api_key_env: String,
    },
    /// Send the discovered skills, with the one switch that decides whether each
    /// rides in the system prompt, for the `/skills` panel.
    Skills,
    /// Switch `name` on or off. `save` writes the decision to the config file,
    /// and `false` keeps it for this session only — the prompt still changes
    /// either way, which is what makes the row's tokens worth reading.
    SetSkill { name: String, on: bool, save: bool },
    /// Set the gate's posture to `mode`, spelled the way the config file spells
    /// it: `ask`, `plan`, `accept-edits`, `full-access`, `read-only`.
    ///
    /// The surface cannot set it itself: the gate belongs to the agent, and the
    /// agent belongs to the binary. It says which word it wants and the binary
    /// answers with the one now in force as [`UiEvent::Mode`] — a title that
    /// named a posture the gate never took would be worse than no title.
    SetMode { mode: String },
}

pub enum UiEvent {
    /// A user message, as the agent received it: the prompt that opened the
    /// turn, or one steered in while it ran.
    User(String),
    Line(String),
    Thought(String),
    Assistant(String),
    /// A tool call (`ok: None`, `detail` is the raw arguments object) or its
    /// result (`ok: Some`, `detail` is the full output, summarized at draw).
    Tool {
        name: String,
        detail: String,
        ok: Option<bool>,
    },
    Usage {
        input: u64,
        output: u64,
    },
    Status(String),
    Approval {
        tool: String,
        arguments: String,
        reply: Sender<ApprovalChoice>,
    },
    /// The model answering changed, so the title over the composer can say
    /// which one it is now: `/model` used to leave the old name on screen.
    Model(String),
    /// The stored sessions, newest first, for the page's folder and list
    /// columns.
    Sessions(Vec<sessions::Row>),
    /// The stored conversation of one session, for the page's right column.
    SessionPreview(sessions::Preview),
    /// Where the model's window went, for the `/context` panel.
    Context(ContextBreakdown),
    /// The configured models, and the profile this session is running: the
    /// panel marks that row, and the title over the composer reads it.
    Models {
        models: Vec<model_panel::Model>,
        current: String,
    },
    /// What the binary did with one of the panel's asks. `note` is the one line
    /// the panel prints back — what was written, or why it was refused — and
    /// the [`UiEvent::Models`] that follows carries whatever the write changed.
    ModelsApplied {
        id: String,
        note: Option<String>,
    },
    /// What the endpoint listed when the form asked: the model ids, each with the
    /// context window the endpoint stated for it, and the one line to print when
    /// there is something to say instead of a list — a missing key, an endpoint
    /// that does not offer the listing, a timeout, a body that is not a listing.
    ModelsFetched {
        ids: Vec<(String, Option<u32>)>,
        note: Option<String>,
    },
    /// The window the gauge and `/context` measure against, when the panel
    /// changed it: the footer cannot keep measuring a window nobody uses.
    ContextWindow(u64),
    /// The discovered skills, each with the switch that decides whether it
    /// rides in the system prompt, for the `/skills` panel.
    Skills {
        skills: Vec<skills_panel::Skill>,
    },
    /// What the binary did with the `/skills` panel's last ask. `note` is the
    /// one line the panel prints back — what was written, or why it was refused
    /// — and the [`UiEvent::Skills`] before it carries the new switches.
    SkillsApplied {
        note: Option<String>,
    },
    /// What the run is doing that deserves a number: the todo list and the
    /// background jobs, both as the binary reads them.
    Activity(Activity),
    /// A line the page says back, such as why an open was refused.
    PageNotice(String),
    /// One session's name, read after the list was sent: the page opens
    /// naming only the rows it could afford to read, and fills in the rest as
    /// they land.
    SessionName {
        id: String,
        name: String,
    },
    /// The agent moved to another session: the surface starts its page over
    /// with this header, because the conversation it was showing is not this
    /// session's any more.
    Session(HeaderInfo),
    /// The stored conversation of the session that just opened, so the reader
    /// sees where they are instead of an empty page. Sent right after
    /// [`UiEvent::Session`], in the same kinds the preview uses.
    SessionReplay(Vec<sessions::PreviewLine>),
    /// The thinking level the run is really at, after [`UiRequest::SetThinking`]
    /// named no profile: there is no table for a list to read it back from, so
    /// the binary says what the session's next request will send.
    Thinking(String),
    /// The posture the gate is really in, after [`UiRequest::SetMode`] — which
    /// is not always the one asked for: a turn that owns the gate keeps the
    /// posture it started with, and the title has to say so.
    Mode(String),
    TurnDone,
}

/// What the run is doing that is worth a number on the status row.
///
/// Only what the binary really holds: a session whose agent never wrote a todo
/// list has `None`, and a run with no command in the background says nothing at
/// all rather than `0 jobs`. The surface draws these and invents nothing, so an
/// empty row means an empty run — not a build that forgot to ask.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Activity {
    /// `(finished, total)` from the last todo list the agent wrote.
    pub todos: Option<(usize, usize)>,
    /// Commands still running that outlived the `shell` timeout that started
    /// them.
    pub jobs: usize,
}

impl Activity {
    /// The summary the status row carries, or empty when there is nothing to
    /// say: `todos 3/7 · 2 jobs`.
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some((done, total)) = self.todos {
            parts.push(format!("todos {done}/{total}"));
        }
        match self.jobs {
            0 => {}
            1 => parts.push("1 job".to_string()),
            jobs => parts.push(format!("{jobs} jobs")),
        }
        parts.join(" · ")
    }
}

#[derive(Clone, Default)]
pub struct HeaderInfo {
    pub version: String,
    pub model: String,
    /// The profile this run selected, by the id the config lists it under, or
    /// empty when the run named a model rather than a profile.
    ///
    /// The name on the border is the model — what answers — and this is the
    /// table a change to its thinking level has to reach. The two are different
    /// strings, and sending the first where the second belongs was a change that
    /// could only miss.
    pub profile: String,
    /// How much the running profile thinks: `low`, `medium`, `high`, or empty
    /// for a profile that sends no effort at all. It rides beside the model's
    /// name on the composer's border.
    pub thinking: String,
    pub mode: String,
    pub cwd: String,
    pub worktree: String,
    pub branch: String,
    pub issue_pr: String,
    /// The session this surface is driving: the row the page marks `◉`, and the
    /// one an open is a no-op for.
    pub session: String,
}

/// What the surface needs from config, beyond the header.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Pin the prompt that opens the section over the top of the page while the
    /// reader is scrolled up. On unless `enable_sticky_prompt = false`.
    pub sticky_prompt: bool,
    /// The model's window in tokens, as the binary settled it: zero means
    /// nobody knows it, which hides the context gauge instead of inventing a
    /// limit. The binary resolves the window from four tiers before the screen
    /// opens, so this is the number compaction measures against.
    pub context_limit: u64,
}

impl Default for Options {
    fn default() -> Self {
        // A surface that was handed nothing still pins and still says nothing
        // about a window it was not told about.
        Options {
            sticky_prompt: true,
            context_limit: 0,
        }
    }
}

/// The postures `Shift+Tab`, the mode label and `/plan` turn through, in the
/// order a reader walks them.
///
/// The default gate comes first the way a session starts, then the posture that
/// plans without touching anything — one step from the default, because it is
/// the change a reader makes most often mid-task — then the two that let more
/// through, and the strictest last: a full circle should be a deliberate trip,
/// not one keystroke away from the default.
const MODES: [&str; 5] = ["ask", "plan", "accept-edits", "full-access", "read-only"];

/// The posture after `mode`; the first of the ring when this build does not know
/// the word the binary reported.
///
/// A word nobody here recognises is not a reason to stay put: the label has to
/// answer a press with something, and landing on the default is the one answer
/// that never widens what the gate lets through by accident.
fn next_mode(mode: &str) -> &'static str {
    match MODES.iter().position(|word| *word == mode) {
        Some(at) => MODES[(at + 1) % MODES.len()],
        None => MODES[0],
    }
}

struct App {
    header: HeaderInfo,
    /// What config asked for: the pin, and the window the gauge measures.
    options: Options,
    /// The transcript in arrival order. Wrapping happens at draw time, so
    /// the scroll arithmetic and the wrapping agree on the line count.
    entries: Vec<Entry>,
    input: String,
    busy: bool,
    tokens_in: u64,
    tokens_out: u64,
    status: String,
    approval: Option<(String, String, Sender<ApprovalChoice>, usize)>,
    shark_error_until: Option<Instant>,
    /// The streamed entry still receiving fragments, when the last one is.
    /// Consecutive deltas append to it instead of opening a line per chunk.
    open_block: Option<OpenBlock>,
    /// First transcript line on screen, and how many the last frame could
    /// show. Only meaningful while `follow` is off.
    top: usize,
    viewport: usize,
    total: usize,
    /// Follow the tail until the reader scrolls away from it.
    follow: bool,
    /// Action groups folded down to their summary, keyed by the index of the
    /// group's first entry. A finished turn folds; Ctrl+E opens them again.
    folded: std::collections::BTreeSet<usize>,
    /// Items folded inside an open group, keyed by their entry index.
    folded_items: std::collections::BTreeSet<usize>,
    /// How long each finished turn's activity took, keyed by the entry that
    /// opens it, so its summary line can end with `· 12s`.
    durations: std::collections::BTreeMap<usize, std::time::Duration>,
    /// When the running turn started, so the loading line can say how long it
    /// has been going. `None` while nothing runs.
    busy_since: Option<Instant>,
    /// Mouse regions from the last frame: what was drawn is what a click can
    /// land on, so the two can never disagree.
    regions: Regions,
    /// The drag-selection the reader is making, painted over the finished
    /// frame so it reads on top of whatever it covers.
    selection: Option<Selection>,
    /// Screen row of each header from the last frame, and what it does.
    /// Every block on screen, as `(first row, last row, what a click does)`.
    headers: Vec<(u16, u16, transcript::Header)>,
    /// The chat area and the text on it, kept from the frame that was drawn so
    /// a released drag copies exactly what the reader saw.
    chat_area: Rect,
    chat_rows: Vec<String>,
    /// Where the mouse went down, so a release on the same header is a click
    /// and a drag is not.
    pressed: Option<(u16, u16)>,
    /// Every slash command and skill the run can offer, fixed at start-up.
    commands: Vec<palette::Item>,
    /// The popup, while the composer holds a command being typed.
    palette: Option<palette::Palette>,
    /// The last request's usage, which is what the context gauge measures: the
    /// totals beside it are the session's, and a window is not filled by them.
    last_usage: Option<(u64, u64)>,
    /// Whether the turn in progress has already shown the prompt that opened
    /// it. A user message after that was steered into the turn, not asked
    /// before it.
    turn_opened: bool,
    /// The pin drawn over the last frame: the entry it stands for and where it
    /// landed, so a click can act on what the reader pointed at.
    sticky: Option<(usize, Rect)>,
    /// Page row of each prompt on the last frame, so a click on the pin scrolls
    /// to the question it names.
    prompt_rows: Vec<(usize, usize)>,
    /// The `← sessions` hint on the last frame, when it was painted.
    sessions_link: Option<Rect>,
    /// The `ctx` gauge on the last frame, when it painted one: a click there
    /// asks for the `/context` panel the way typing the command does.
    ctx_link: Option<Rect>,
    /// The model's name on the composer's top border, when the last frame drew
    /// one: the other way into the `/model` panel, and the only thing a reader
    /// can click to change which model answers.
    model_link: Option<Rect>,
    /// The `[high]` bracket beside that name, when the frame drew one: a press
    /// walks the thinking level, and the name keeps opening the panel.
    thinking_link: Option<Rect>,
    /// The gate's posture at the right of that border, when the frame drew one:
    /// a press turns the ring the way `Shift+Tab` does.
    mode_link: Option<Rect>,
    /// The `Ctrl+C huỷ` button on the running line, while a turn runs. A press
    /// there stops the turn, which is what a reader reaching for the line with a
    /// pointer means.
    cancel_link: Option<Rect>,
    /// Messages typed while a turn ran, oldest first. Nothing is injected into a
    /// running turn behind the reader's back any more: the turn finishes, then
    /// the queue has its say.
    queue: queue::Queue,
    /// Where the queue strip drew its two buttons and its rows on the last
    /// frame, so a press lands on the cells the reader pointed at.
    queue_hits: Vec<(Rect, queue::Slot)>,
    /// A press asked to stop the turn. The press is answered deep inside the
    /// surface, where the channel that stops a turn is not in reach, so it
    /// leaves a flag and the event loop makes the same request `Ctrl+C` does.
    cancel_requested: bool,
    /// A press asked to send the head of the queue into the running turn: the
    /// same flag, for the same reason, and the same door as `Enter` on an empty
    /// composer.
    steer_queued: bool,
    /// The "Select Model" dock, while it is open over the composer.
    models: Option<model_panel::Panel>,
    /// The dock's model rows on the last frame, so a click selects the one the
    /// reader pointed at — or opens the form, when the row it landed on is the
    /// line that adds one.
    model_rows: Vec<(u16, model_panel::Hit)>,
    /// The dock's foot and form targets on the last frame: each button's cells
    /// on screen and what a press there does. The panel says where they are and
    /// what they mean; this module only turns a pointer into one of them.
    model_hits: Vec<(Rect, model_panel::Act)>,
    /// Where the `/context` dock drew its one button, while it is open.
    context_hits: Vec<Rect>,
    /// The "Skills" dock, while it is open over the composer.
    skills: Option<skills_panel::Panel>,
    /// The dock's skill rows and foot buttons on the last frame, so a click
    /// lands where the frame drew: the row under the pointer, and the button
    /// whose cells it fell in.
    skill_rows: Vec<(u16, skills_panel::Hit)>,
    /// Each button of the dock's foot on screen and what a press there asks for.
    skills_hits: Vec<(Rect, skills_panel::Act)>,
    /// The screen column the `●`/`○` stands on, while the dock drew one: the
    /// mark is a button of its own, so a press there toggles at once instead of
    /// taking the choosing press the rest of the row needs.
    skills_mark: Option<u16>,
    /// The switches this dock has made since it opened, by name: what `Enter`
    /// and `s` write down. A filter can hide the row that changed, so the
    /// decisions cannot be read back off the frame that is on screen.
    skill_pending: std::collections::BTreeMap<String, bool>,
    /// Where the model's window went, while the panel is open. The numbers are
    /// the binary's: the surface draws them and asks nothing else.
    context: Option<ContextBreakdown>,
    /// The todo list and the background jobs the status row sums up.
    activity: Activity,
    /// What the pointer is over, if it is over something that answers a click.
    /// Only a change here asks for a frame: a mouse crossing the screen would
    /// otherwise repaint the whole page for every cell it passed.
    hovered: Option<Hover>,
    /// A command the surface itself asked for — a click on a link — waiting for
    /// the event loop to hand it over as if it had been typed.
    pending_line: Option<String>,
    /// The Sessions page, while it is open over the conversation.
    page: Option<sessions::Page>,
    /// What the page painted last frame: the session rows and the folder rows
    /// a click can land on, and where the preview stood.
    page_rows: Vec<(u16, usize)>,
    page_folders: Vec<(u16, usize)>,
    page_folders_area: Rect,
    page_list: Rect,
    page_preview: Rect,
    /// The preview's conversation rows: the only part of the page a drag can
    /// select, and the only part whose rows are a click target.
    page_preview_text: Rect,
    /// The way back to the binary: the page's questions travel this channel,
    /// because the surface reads no store.
    requests: Option<Sender<UiRequest>>,
    /// The preview the surface last asked for, so a held key on one row cannot
    /// queue the same question twice.
    preview_asked: Option<String>,
}

/// Which stream a run of deltas belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenBlock {
    Assistant,
    Thought,
}

impl App {
    /// Every line of the transcript at `width`, with a blank line before a
    /// new user turn and before a reply so the blocks stay legible.
    fn transcript(&self, width: usize, pulse: char) -> transcript::Rendered {
        let durations = self.durations();
        transcript::transcript_lines(
            &self.entries,
            width,
            &self.folded,
            &self.folded_items,
            self.live(pulse),
            &durations,
        )
    }

    /// Recorded durations, plus the one still running, which grows until the
    /// turn ends and then stays put.
    fn durations(&self) -> std::collections::BTreeMap<usize, std::time::Duration> {
        let mut durations = self.durations.clone();
        if let (Some(since), Some(start)) = (self.busy_since, self.turn_start()) {
            durations.insert(start, since.elapsed());
        }
        durations
    }

    /// The entry that opens the turn in progress: the first one after the last
    /// prompt, which is also the key its group summary folds on.
    fn turn_start(&self) -> Option<usize> {
        self.entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::User { .. }))
            .map(|index| index + 1)
    }

    /// The turn still being written: which entries belong to it, which one is
    /// arriving, and the pulse glyph due this frame. Nothing while idle.
    fn live(&self, pulse: char) -> Option<transcript::Live> {
        if !self.busy {
            return None;
        }
        let turn_from = self
            .entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::User { .. }))
            .map(|index| index + 1)
            .unwrap_or(0);
        let entry = match self.entries.last() {
            Some(Entry::Thought(_)) => self.entries.len().checked_sub(1),
            Some(Entry::Tool { result: None, .. }) => self.entries.len().checked_sub(1),
            _ => None,
        };
        Some(transcript::Live {
            turn_from,
            entry,
            glyph: pulse,
        })
    }

    fn max_top(&self) -> usize {
        self.total.saturating_sub(self.viewport)
    }

    /// Scroll by `delta` lines; positive is older. Leaves follow mode, and
    /// returns to it when the tail comes back into view.
    fn scroll_by(&mut self, delta: i32) {
        if self.follow {
            self.top = self.max_top();
            self.follow = false;
        }
        let max = self.max_top() as i32;
        self.top = (self.top as i32 - delta).clamp(0, max) as usize;
        if self.top >= self.max_top() {
            self.follow = true;
        }
    }

    fn scroll_to_top(&mut self) {
        self.follow = false;
        self.top = 0;
    }
    fn scroll_to_end(&mut self) {
        self.follow = true;
        self.top = self.max_top();
    }

    /// How long the running turn has been going, for the loading line.
    fn busy_elapsed(&self) -> Option<Duration> {
        self.busy_since.map(|started| started.elapsed())
    }

    /// Hand the composer's text over, and say whether there was any.
    ///
    /// Nothing is drawn here: the transcript's prompt block comes from the
    /// `user_message` event, so a message appears once, where it reached the
    /// agent. While a turn runs the text is steering, and the busy clock of the
    /// turn that is already running must not be restarted.
    fn submit(&mut self) -> Option<String> {
        let text = self.input.trim().to_string();
        self.input.clear();
        if text.is_empty() {
            return None;
        }
        if !self.busy {
            self.begin_turn();
        }
        Some(text)
    }

    /// A press: inside the transcript it starts a selection, and the release
    /// turns that into a copy or, if the hand never moved, a click on a block
    /// header.
    fn press(&mut self, x: u16, y: u16) {
        if self.page.is_some() {
            // On the page, only the conversation in the preview is text to
            // select; the columns are places to click, and a press there is a
            // click waiting for its release.
            self.pressed = Some((x, y));
            self.selection =
                mouse::contains(self.page_preview_text, x, y).then(|| Selection::new(x, y));
            return;
        }
        // The panel and the popup are painted over the page, so a press there
        // must not start a selection or reach the block underneath them. The
        // `/context` dock answers on one button and nowhere else, so a press
        // anywhere else in it is not a click waiting at all.
        if self.context.is_some() {
            let on_foot = self
                .context_hits
                .iter()
                .any(|rect| mouse::contains(*rect, x, y));
            self.pressed = on_foot.then_some((x, y));
            self.selection = None;
            return;
        }
        // The model dock is a list and a foot: a press on it is a click waiting
        // for its release, and the release says what the cell it landed on
        // means — a model row, a button, or a cell of the form.
        if self.models.is_some() {
            self.pressed = Some((x, y));
            self.selection = None;
            return;
        }
        // The skills dock is a list and a foot too: a press on it is a click
        // waiting for its release, and the release says what the cell it landed
        // on means — a row, its mark, or a button of the foot.
        if self.skills.is_some() {
            self.pressed = Some((x, y));
            self.selection = None;
            return;
        }
        if self.palette.is_some() {
            self.pressed = None;
            self.selection = None;
            return;
        }
        self.pressed = Some((x, y));
        // The pin is painted over the page's first rows, so a press on it is a
        // click on the question it names, never the start of a selection over
        // text it covers.
        let on_pin = self
            .sticky
            .is_some_and(|(_, rect)| mouse::contains(rect, x, y));
        let in_chat = !on_pin && matches!(self.regions.hit(x, y), Some(Target::Chat));
        self.selection = in_chat.then(|| Selection::new(x, y));
    }

    /// A drag, clamped to the transcript so the highlight cannot spill over
    /// the composer or the footer.
    fn drag_to(&mut self, x: u16, y: u16) {
        let area = if self.page.is_some() {
            self.page_preview_text
        } else {
            self.chat_area
        };
        let Some(selection) = &mut self.selection else {
            return;
        };
        selection.extend(
            x.clamp(area.x, area.right().saturating_sub(1)),
            y.clamp(area.y, area.bottom().saturating_sub(1)),
        );
    }

    /// A release. A hand that barely moved is a click on a block header; a
    /// real drag copies the text it covered and says how much.
    fn release(&mut self, x: u16, y: u16) {
        let pressed = self.pressed.take();
        let moved = pressed.is_some_and(|(px, py)| px.abs_diff(x) > 2 || py != y);
        let selection = self.selection.take();
        if self.models.is_some() {
            // The dock covers the composer: a click there is the model list, a
            // button of its foot or a cell of its form, and a drag over it
            // selects nothing.
            if !moved {
                if let Some((px, py)) = pressed {
                    self.model_click(px, py);
                }
            }
            return;
        }
        if self.skills.is_some() {
            // The dock covers the composer: a click there is a skill row, its
            // mark or a button of the foot, and a drag over it selects nothing.
            if !moved {
                if let Some((px, py)) = pressed {
                    self.skills_click(px, py);
                }
            }
            return;
        }
        if self.context.is_some() {
            // The one thing the dock answers: its foot, which closes it. The rest
            // of the panel is a reading, and a click there is nothing at all.
            if !moved {
                if let Some((px, py)) = pressed {
                    let on_foot = self
                        .context_hits
                        .iter()
                        .any(|rect| mouse::contains(*rect, px, py));
                    if on_foot {
                        self.close_context();
                    }
                }
            }
            return;
        }
        if self.page.is_some() {
            if !moved {
                if let Some((px, py)) = pressed {
                    self.page_click(px, py);
                }
                return;
            }
            let Some(selection) = selection else {
                return;
            };
            let rows = self.page_preview_lines();
            let text = selection.text(&rows, self.page_preview_text.y);
            if text.trim().is_empty() {
                return;
            }
            let lines = text.lines().count();
            let notice = if selection::copy(&text) {
                format!("đã copy {lines} dòng")
            } else {
                "chưa copy được: không có clipboard".to_string()
            };
            if let Some(page) = self.page.as_mut() {
                page.set_notice(Some(notice));
            }
            return;
        }
        if !moved {
            if let Some((px, py)) = pressed {
                if self.click_link(px, py) {
                    return;
                }
                self.toggle_header_at(py);
            }
            return;
        }
        let Some(selection) = selection else {
            return;
        };
        let text = selection.text(&self.chat_rows, self.chat_area.y);
        if text.trim().is_empty() {
            // Nothing was covered: this was a click with a wobble, not a drag
            // over text. Open the block it landed on.
            if let Some((_, py)) = pressed {
                self.toggle_header_at(py);
            }
            return;
        }
        let lines = text.lines().count();
        self.status = if selection::copy(&text) {
            format!("đã copy {lines} dòng")
        } else {
            "chưa copy được: không có clipboard".to_string()
        };
    }

    /// Open or fold the block whose header sits on screen row `y`: the group's
    /// summary line, or one of the items inside it.
    fn toggle_header_at(&mut self, y: u16) {
        // Items sit inside their turn, so the spans nest: the tightest one that
        // covers the row is the thing the reader pointed at.
        let Some(header) = self
            .headers
            .iter()
            .filter(|(first, last, _)| *first <= y && y <= *last)
            .min_by_key(|(first, last, _)| last.saturating_sub(*first))
            .map(|(_, _, header)| *header)
        else {
            return;
        };
        // Group summaries and their items fold on different sets, so folding
        // one item cannot fold the group that holds it.
        let set = if header.group {
            &mut self.folded
        } else {
            &mut self.folded_items
        };
        if !set.remove(&header.key) {
            set.insert(header.key);
        }
    }

    /// Put a stored conversation back on the page.
    ///
    /// A session that is switched to is one the reader asked to be in, and an
    /// empty page would be a lie about a conversation that exists: the prompt,
    /// the answer and the steps are drawn the way they were drawn when they
    /// were live. A step and the answer to it arrive as two lines and become
    /// one tool block, because that is what they were.
    fn replay(&mut self, lines: Vec<sessions::PreviewLine>) {
        use sessions::Kind;
        self.entries.clear();
        self.durations.clear();
        self.folded.clear();
        self.folded_items.clear();
        self.open_block = None;
        let mut at = 0;
        while at < lines.len() {
            let line = &lines[at];
            at += 1;
            match line.kind {
                Kind::User => self.entries.push(Entry::user(line.text.clone())),
                // A message that landed inside a running turn comes back as a
                // steer, so a reopened session shows the same `↳` the live
                // page did.
                Kind::Steer => self.entries.push(Entry::steer(line.text.clone())),
                Kind::Agent => self.entries.push(Entry::Assistant(line.text.clone())),
                Kind::Note => self.entries.push(Entry::Note(line.text.clone())),
                Kind::Tool => {
                    // The line after a step is its answer, when it has one.
                    let answer = lines
                        .get(at)
                        .filter(|next| next.kind == Kind::ToolResult)
                        .map(|next| {
                            at += 1;
                            next.text.clone()
                        });
                    self.entries.push(Entry::Tool {
                        name: line.text.clone(),
                        detail: String::new(),
                        result: Some(transcript::ToolResult {
                            // The store keeps what a tool answered, not whether
                            // it failed: a replay shows the output plainly
                            // rather than inventing a verdict.
                            ok: true,
                            text: answer.unwrap_or_default(),
                        }),
                    });
                }
                Kind::ToolResult => self.entries.push(Entry::Tool {
                    name: String::new(),
                    detail: String::new(),
                    result: Some(transcript::ToolResult {
                        ok: true,
                        text: line.text.clone(),
                    }),
                }),
            }
        }
        self.top = 0;
        self.scroll_to_end();
    }

    /// Open the Sessions page over the conversation.
    ///
    /// Nothing about the turn in progress is touched: the page is another view
    /// of the same app, so every event that arrives while it is up still lands
    /// in the transcript underneath, and coming back shows all of it.
    fn open_page(&mut self) {
        self.page = Some(sessions::Page::new(Vec::new(), &self.header.session));
        self.preview_asked = None;
        self.hovered = None;
        self.ask(UiRequest::List);
    }

    /// Ask the binary where the window went, which opens the `/context` panel
    /// when the answer lands.
    ///
    /// The surface holds no agent, so it cannot count a window itself; asking
    /// keeps one number in one place, and a panel that never opened is better
    /// than a panel of guesses.
    fn open_context(&mut self) {
        self.ask(UiRequest::Context);
    }

    /// Open the "Select Model" dock over the composer.
    ///
    /// The panel starts empty and asks for the list: the models live in the
    /// config file, and this surface reads no file. An empty panel that fills
    /// in when the answer lands is better than a panel of guesses — the same
    /// bargain `/context` makes.
    fn open_models(&mut self) {
        self.models = Some(model_panel::Panel::new(Vec::new(), ""));
        self.model_rows.clear();
        self.model_hits.clear();
        self.hovered = None;
        self.ask(UiRequest::Models);
    }

    /// Close the dock. The composer behind it never moved, so there is nothing
    /// to restore — and a click target left behind would point at a frame that
    /// is no longer on the screen.
    fn close_models(&mut self) {
        self.models = None;
        self.model_rows.clear();
        self.model_hits.clear();
        self.hovered = None;
    }

    /// Take the list the binary answered with.
    ///
    /// The panel keeps the chosen row by name and clears the note it was
    /// showing, because both described the list this answer just replaced.
    fn take_models(&mut self, models: Vec<model_panel::Model>, current: &str) {
        if let Some(panel) = self.models.as_mut() {
            panel.set_models(models.clone(), current);
        }
        if let Some(model) = models.iter().find(|model| model.id == current) {
            self.header.thinking = model.thinking.label().to_string();
        }
    }

    /// Take the ids the endpoint listed. They land in the dock's form, where the
    /// reader asked for them; a dock that has already closed has no list to fill,
    /// and the one line about why there is none is worth keeping — it goes to the
    /// transcript, which is the only place left.
    fn take_fetched(&mut self, ids: Vec<(String, Option<u32>)>, note: Option<String>) {
        match self.models.as_mut() {
            Some(panel) => panel.set_fetched(ids, note),
            None => {
                if let Some(note) = note {
                    self.push_entry(Entry::Note(note));
                }
            }
        }
    }

    /// The composer's own commands: the ones that open a view instead of
    /// sending a line to the binary. Returns whether `text` was one of them.
    ///
    /// `/model` with an id is not one of these: naming the model is a change
    /// the binary makes, so it leaves the surface the way a prompt does. `/plan`
    /// is one of them because it is one press with no argument, the same bargain
    /// `Shift+Tab` makes: the surface says which posture it wants and the binary
    /// answers with the one the gate took.
    fn composer_command(&mut self, text: &str) -> bool {
        match text {
            "/sessions" => self.open_page(),
            "/context" => self.open_context(),
            "/model" => self.open_models(),
            "/skills" => self.open_skills(),
            "/plan" => self.toggle_plan(),
            _ => return false,
        }
        self.input.clear();
        true
    }

    /// Ask for the next posture in the ring: what `Shift+Tab` and a press on the
    /// label do.
    ///
    /// The label is deliberately left alone until the answer lands. The gate
    /// belongs to the binary, and a title that renamed itself first would claim a
    /// posture the next tool call was not decided under — for a frame, or for a
    /// whole turn when one owns the gate.
    fn turn_mode(&mut self) {
        let next = next_mode(&self.header.mode);
        self.ask(UiRequest::SetMode {
            mode: next.to_string(),
        });
    }

    /// `/plan`: into the posture that plans, or back out to the default one.
    ///
    /// A toggle rather than a ring step, because it is typed with a purpose: a
    /// reader who types `/plan` twice meant to leave, not to end up in
    /// `accept-edits`.
    fn toggle_plan(&mut self) {
        let next = if self.header.mode == "plan" {
            "ask"
        } else {
            "plan"
        };
        self.ask(UiRequest::SetMode {
            mode: next.to_string(),
        });
    }

    /// Walk the thinking level of the model that answers: `off`, `low`,
    /// `medium`, `high`, then round again.
    ///
    /// The bracket on the border is the shortcut and the `/model` panel is the
    /// long way round; both send the same request, and the binary owns what it
    /// writes. With no model named on the border there is nothing to walk.
    fn turn_thinking(&mut self) {
        // Nothing on the border means nothing to walk: a session that named
        // neither a profile nor a model has no level for this to describe.
        if self.header.model.is_empty() {
            return;
        }
        let next = match self.header.thinking.trim() {
            "low" => model_panel::Thinking::Medium,
            "medium" => model_panel::Thinking::High,
            "high" => model_panel::Thinking::Off,
            _ => model_panel::Thinking::Low,
        };
        // The profile's id, not the model's name: the level lives in that
        // profile's table, and an id the config does not hold is a request the
        // binary can only refuse. A run that named no profile sends an empty id,
        // which asks for the level to change on the session that is running —
        // there is no table to write, but the next request can still think less.
        self.ask(UiRequest::SetThinking {
            id: self.header.profile.clone(),
            thinking: next,
        });
    }

    /// Put the composer's text in the queue instead of the turn, and say whether
    /// there was any.
    ///
    /// This is the whole of the change from steering: while a turn runs, what the
    /// reader types is theirs to spend, in the order they typed it. The line
    /// leaves the box the moment it is queued, so the same cells are free for the
    /// next thing they want to say.
    fn queue_input(&mut self) -> bool {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return false;
        }
        self.input.clear();
        self.queue.push(text);
        true
    }

    /// Which cell of the queue strip the pointer is on, if any: the strip tints
    /// one slot at a time, and it needs the slot rather than a cell.
    fn queue_hovered(&self) -> Option<queue::Slot> {
        match self.hovered {
            Some(Hover::QueueSteer) => Some(queue::Slot::Steer),
            Some(Hover::QueueDrop) => Some(queue::Slot::Drop),
            Some(Hover::QueueRow(at)) => Some(queue::Slot::Row(at as usize)),
            _ => None,
        }
    }

    /// What `Ctrl+C` spends before it cancels anything: the last line the
    /// reader queued.
    ///
    /// Returns whether there was one. A message waiting its turn has been sent
    /// nowhere, so it is the only thing here that can be taken back whole — the
    /// running turn is what is left to stop once the queue is empty.
    fn drop_queued(&mut self) -> bool {
        self.queue.pop_last().is_some()
    }

    /// Enter, on whatever the composer holds.
    ///
    /// Three answers, in the order the reader means them: a command opens a view
    /// or turns the gate; a line typed while a turn runs waits its turn in the
    /// queue rather than being injected into a turn whose end the reader cannot
    /// see; an empty box spends the head of that queue. Nothing here sends
    /// anything — the caller owns the channel — so this is where the bargain can
    /// be read and tested.
    fn submit_composer(&mut self) -> Submission {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            // An empty box is the reader reaching for the queue: its head goes
            // on, and a turn that is not running starts its clock here.
            return match self.queue.take_first() {
                Some(next) => {
                    if !self.busy {
                        self.begin_turn();
                    }
                    Submission::Line(next)
                }
                None => Submission::Nothing,
            };
        }
        if self.composer_command(&text) {
            return Submission::Handled;
        }
        if self.busy {
            self.queue_input();
            return Submission::Handled;
        }
        match self.submit() {
            Some(line) => Submission::Line(line),
            None => Submission::Nothing,
        }
    }

    /// Start the clock of a turn the queue is opening.
    ///
    /// The three fields `submit` sets for a typed prompt, kept apart so a message
    /// that leaves the queue opens its turn the same way a typed one does — the
    /// line has to say how long this turn has been going, not the one before it.
    fn begin_turn(&mut self) {
        self.busy = true;
        self.busy_since = Some(Instant::now());
        self.status = "working".into();
    }

    /// Point the hover at a cell, and report whether that changed anything.
    ///
    /// `false` is the answer that matters: the caller can then read the next
    /// event without painting, and a pointer travelling inside one region — or
    /// across the transcript — costs nothing at all.
    fn hover(&mut self, x: u16, y: u16) -> bool {
        let next = self.hover_target(x, y);
        if next == self.hovered {
            return false;
        }
        self.hovered = next;
        true
    }

    /// What a pointer at this cell is over, if it is over something a click
    /// answers. The page owns the frame while it is open, so it is asked first
    /// and nothing behind it is hoverable.
    fn hover_target(&self, x: u16, y: u16) -> Option<Hover> {
        if self.page.is_some() {
            if mouse::contains(self.page_folders_area, x, y) {
                return self
                    .page_folders
                    .iter()
                    .find(|(row, _)| *row == y)
                    .map(|(row, _)| Hover::Folder(*row));
            }
            if mouse::contains(self.page_preview_text, x, y) {
                return Some(Hover::Preview(y));
            }
            if mouse::contains(self.page_list, x, y) {
                return self
                    .page_rows
                    .iter()
                    .find(|(row, _)| *row == y)
                    .map(|(row, _)| Hover::Session(*row));
            }
            return None;
        }
        // The docks are drawn over the composer's row, so they are asked before
        // anything behind them — and they answer only about what they drew: a
        // foot's button, a row of the form, or the one button `/context` has.
        if let Some(at) = self
            .model_hits
            .iter()
            .position(|(rect, _)| mouse::contains(*rect, x, y))
        {
            return Some(Hover::PanelKey(u8::try_from(at).unwrap_or(u8::MAX)));
        }
        if let Some(at) = self
            .skills_hits
            .iter()
            .position(|(rect, _)| mouse::contains(*rect, x, y))
        {
            return Some(Hover::SkillsKey(u8::try_from(at).unwrap_or(u8::MAX)));
        }
        if self
            .context_hits
            .iter()
            .any(|rect| mouse::contains(*rect, x, y))
        {
            return Some(Hover::ContextClose);
        }
        if let Some((_, rect)) = self.sticky {
            if mouse::contains(rect, x, y) {
                return Some(Hover::Pin);
            }
        }
        if self
            .sessions_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::SessionsLink);
        }
        if self
            .ctx_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::Gauge);
        }
        if self
            .model_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::ModelTitle);
        }
        if self
            .thinking_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::ThinkingTitle);
        }
        if self
            .mode_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::ModeTitle);
        }
        if self
            .cancel_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            return Some(Hover::CancelRun);
        }
        // The queue strip is asked last and before nothing: it is drawn where
        // the loading tier is, above the composer, and its own rows are the only
        // things there that answer a press.
        for (rect, slot) in &self.queue_hits {
            if mouse::contains(*rect, x, y) {
                return Some(match slot {
                    queue::Slot::Steer => Hover::QueueSteer,
                    queue::Slot::Drop => Hover::QueueDrop,
                    queue::Slot::Row(at) => Hover::QueueRow(u8::try_from(*at).unwrap_or(u8::MAX)),
                });
            }
        }
        None
    }

    /// Close the panel. The conversation behind it never moved, so there is
    /// nothing to restore.
    fn close_context(&mut self) {
        self.context = None;
        self.context_hits.clear();
        self.hovered = None;
    }

    /// Whether the panel took this key. It is modal while it is up — the page
    /// behind it is a reading, not something to type into — and the keys it
    /// answers are the ones it says it does: `Esc`, and `q` for the reader who
    /// learned the splash's habit.
    fn panel_key(&mut self, code: KeyCode, ctrl: bool) -> bool {
        if self.models.is_some() {
            self.models_key(code, ctrl);
            return true;
        }
        if self.skills.is_some() {
            self.skills_key(code);
            return true;
        }
        if self.context.is_none() {
            return false;
        }
        if matches!(code, KeyCode::Esc | KeyCode::Char('q')) {
            self.close_context();
        }
        true
    }

    /// One key for the "Select Model" dock.
    ///
    /// The panel turns a key into the one thing it wants done and the surface
    /// carries it out as a question for the binary, which owns the config file
    /// and the running provider. Nothing here writes anything: the answer comes
    /// back as a list and a note.
    ///
    /// The one key that never reaches the panel is `Ctrl+F`: the fetch is a
    /// command, not a letter, and the letter has to stay typeable in the form's
    /// cells — model ids are words, and `flash` is one of them.
    fn models_key(&mut self, code: KeyCode, ctrl: bool) {
        let fetch = ctrl && matches!(code, KeyCode::Char('f') | KeyCode::Char('F'));
        let action = if fetch {
            self.models.as_mut().and_then(|panel| panel.fetch())
        } else {
            self.models.as_mut().and_then(|panel| panel.key(code))
        };
        if let Some(action) = action {
            self.model_action(action);
        }
    }

    /// The one thing the panel asked for, carried out.
    ///
    /// A key and a press are two ways to say the same thing, so they leave by one
    /// door: the panel says what it wants done, and this turns it into a question
    /// for the binary that owns the config file and the running provider.
    fn model_action(&mut self, action: model_panel::Action) {
        match action {
            model_panel::Action::Apply { id, thinking, save } => {
                self.ask(UiRequest::ApplyModel { id, thinking, save });
            }
            model_panel::Action::SetContext { id, window } => {
                self.ask(UiRequest::SetContext { id, window });
            }
            model_panel::Action::SetThinking { id, thinking } => {
                self.ask(UiRequest::SetThinking { id, thinking });
            }
            model_panel::Action::Add {
                id,
                model,
                base_url,
                api_key_env,
                context,
                thinking,
            } => {
                self.ask(UiRequest::AddModel {
                    id,
                    model,
                    base_url,
                    api_key_env,
                    context,
                    thinking,
                });
            }
            model_panel::Action::Close => self.close_models(),
            model_panel::Action::Update {
                id,
                original,
                model,
                base_url,
                api_key_env,
                context,
                thinking,
            } => {
                self.ask(UiRequest::UpdateModel {
                    id,
                    original,
                    model,
                    base_url,
                    api_key_env,
                    context,
                    thinking,
                });
            }
            model_panel::Action::Delete { id } => self.ask(UiRequest::DeleteModel { id }),
            // The form's `f`: the request travels and nothing else. The panel has
            // already said it is waiting, and the answer arrives as a list or as
            // the line that says why there is none.
            model_panel::Action::FetchModels {
                base_url,
                api_key_env,
            } => self.ask(UiRequest::FetchModels {
                base_url,
                api_key_env,
            }),
        }
    }

    /// A click inside the dock.
    ///
    /// The foot and the form answer first: their cells are their own, so a press
    /// on a button runs the key it names and a press on a cell of the form takes
    /// the caret there. Anywhere else the click is about the list, and the panel
    /// decides which of its three things it was — choose a row, apply the chosen
    /// one, or open the form. Either way the surface only carries out what the
    /// panel says, as a question for the binary that owns the config.
    fn model_click(&mut self, x: u16, y: u16) {
        let pushed = self
            .model_hits
            .iter()
            .find(|(rect, _)| mouse::contains(*rect, x, y))
            .map(|(_, act)| *act);
        if let Some(act) = pushed {
            let action = self.models.as_mut().and_then(|panel| panel.press(act));
            if let Some(action) = action {
                self.model_action(action);
            }
            return;
        }
        let rows = self.model_rows.clone();
        let clicked = self.models.as_mut().and_then(|panel| panel.click(y, &rows));
        match clicked {
            Some(model_panel::Click::Apply { id, thinking }) => {
                self.ask(UiRequest::ApplyModel {
                    id,
                    thinking,
                    save: true,
                });
            }
            Some(model_panel::Click::Add) => {
                if let Some(panel) = self.models.as_mut() {
                    panel.open_form();
                }
            }
            // A click that only moved the marker has said everything it has to
            // say; the frame on the next pass is the answer.
            Some(model_panel::Click::Select(_)) | None => {}
        }
    }

    /// Open the "Skills" dock over the composer.
    ///
    /// The panel starts empty and asks for the list: a skill is a directory on
    /// disk and the switch that decides whether it rides in the prompt lives in
    /// the config file, and this surface reads neither. An empty panel that
    /// fills in when the answer lands is better than a panel of guesses — the
    /// same bargain `/model` makes.
    fn open_skills(&mut self) {
        self.skills = Some(skills_panel::Panel::new(Vec::new()));
        self.skill_rows.clear();
        self.skills_hits.clear();
        self.skills_mark = None;
        self.skill_pending.clear();
        self.hovered = None;
        self.ask(UiRequest::Skills);
    }

    /// Close the dock, and forget the decisions it had not written down: the
    /// panel is gone, and a switch nobody committed is not a switch.
    fn close_skills(&mut self) {
        self.skills = None;
        self.skill_rows.clear();
        self.skills_hits.clear();
        self.skills_mark = None;
        self.skill_pending.clear();
        self.hovered = None;
    }

    /// Take the list the binary answered with.
    ///
    /// The panel keeps the chosen row by name and clears the note it was
    /// showing, because both described the list this answer just replaced. The
    /// switches the reader made are left alone: they are still waiting to be
    /// written down, and an answer about a toggle that has already landed says
    /// nothing about the toggle after it.
    fn take_skills(&mut self, skills: Vec<skills_panel::Skill>) {
        if let Some(panel) = self.skills.as_mut() {
            panel.set_skills(skills);
        }
    }

    /// The one line the binary said back about a switch.
    ///
    /// The panel's own line belongs where the reader asked for something, so the
    /// dock takes it. An answer about a dock that has already closed still
    /// reaches the transcript, which is the only place left — a write that was
    /// refused must not disappear with the frame.
    fn take_skills_applied(&mut self, note: Option<String>) {
        match self.skills.as_mut() {
            Some(panel) => panel.set_note(note),
            None => {
                if let Some(note) = note {
                    self.push_entry(Entry::Note(note));
                }
            }
        }
    }

    /// One key for the "Skills" dock.
    ///
    /// The panel turns a key into the one thing it wants done — flip a row,
    /// write the set down, keep it for this session, or go away — and this
    /// carries it out as a question for the binary, which owns the skill
    /// directories, the config file and the prompt.
    fn skills_key(&mut self, code: KeyCode) {
        let Some(action) = self.skills.as_mut().and_then(|panel| panel.key(code)) else {
            return;
        };
        self.skill_action(action);
    }

    /// The one thing the dock asked for, carried out. A key and a press are two
    /// ways to say the same thing, so they leave by one door.
    fn skill_action(&mut self, action: skills_panel::Action) {
        match action {
            // Applied to this session at once: the reader watched the count in
            // the title move, and the prompt the next turn builds is what they
            // are reading about. `Enter` is what writes it down.
            skills_panel::Action::Toggle { name } => {
                let on = self.skill_on(&name);
                self.skill_pending.insert(name.clone(), on);
                self.ask(UiRequest::SetSkill {
                    name,
                    on,
                    save: false,
                });
            }
            skills_panel::Action::Save => self.skill_commit(true),
            skills_panel::Action::SessionOnly => self.skill_commit(false),
            skills_panel::Action::Close => self.close_skills(),
        }
    }

    /// The state `name` was just flipped to.
    ///
    /// The panel carries the new answer in its own copy before it says what
    /// happened, so the surface reads it back instead of assuming the opposite of
    /// what it last sent: a `●` the reader clicked twice is where the click left
    /// it, not where the arithmetic says it should be.
    fn skill_on(&self, name: &str) -> bool {
        self.skills.as_ref().is_some_and(|panel| {
            panel
                .view()
                .rows
                .iter()
                .any(|row| row.name == name && row.enabled)
        })
    }

    /// Write the switches this panel made down, and close it: `Enter` saves them
    /// to the config file and `s` keeps them for this session only.
    ///
    /// Only the rows that changed are sent, so a save touches the names the
    /// reader moved and no others. The panel closes on the way out — the
    /// decision is made — and whatever the binary says back lands in the
    /// transcript when there is no dock left to say it in.
    fn skill_commit(&mut self, save: bool) {
        let pending: Vec<(String, bool)> = std::mem::take(&mut self.skill_pending)
            .into_iter()
            .collect();
        for (name, on) in pending {
            self.ask(UiRequest::SetSkill { name, on, save });
        }
        self.close_skills();
    }

    /// A click inside the dock.
    ///
    /// The foot answers first, because its buttons are their own cells: a press
    /// on one runs the key it names. The `●`/`○` answers next — it stands in the
    /// same column on every row, and a press there flips that row at once. Any
    /// other cell of a row only chooses it, and a second click on the row it
    /// chose flips it, which is the pair the model dock makes.
    fn skills_click(&mut self, x: u16, y: u16) {
        let pushed = self
            .skills_hits
            .iter()
            .find(|(rect, _)| mouse::contains(*rect, x, y))
            .map(|(_, act)| *act);
        if let Some(act) = pushed {
            let action = self.skills.as_mut().and_then(|panel| panel.press(act));
            if let Some(action) = action {
                self.skill_action(action);
            }
            return;
        }
        let rows = self.skill_rows.clone();
        let landed = rows.iter().find(|(row, _)| *row == y).map(|(_, hit)| *hit);
        if let (Some(mark), Some(skills_panel::Hit::Row(row))) = (self.skills_mark, landed) {
            if x == mark {
                let action = self
                    .skills
                    .as_mut()
                    .and_then(|panel| panel.press(skills_panel::Act::Toggle { row }));
                if let Some(action) = action {
                    self.skill_action(action);
                }
                return;
            }
        }
        let clicked = self.skills.as_mut().and_then(|panel| panel.click(y, &rows));
        if let Some(action) = clicked {
            self.skill_action(action);
        }
    }

    /// Close the page and put the reader back at the tail of the conversation.
    fn close_page(&mut self) {
        self.page = None;
        self.hovered = None;
        self.page_rows.clear();
        self.preview_asked = None;
        self.scroll_to_end();
    }

    /// A question for the binary: the surface reads no store, so the list, the
    /// previews and a switch all leave this way.
    fn ask(&mut self, request: UiRequest) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(request);
        }
    }

    /// Ask for the preview of the row under the cursor, once per row: a held
    /// key must not queue the same question on every repeat.
    fn ask_preview(&mut self) {
        let wanted = self
            .page
            .as_ref()
            .and_then(sessions::Page::wants_preview)
            .map(str::to_string);
        if wanted.is_none() || wanted == self.preview_asked {
            return;
        }
        self.preview_asked = wanted.clone();
        if let Some(id) = wanted {
            self.ask(UiRequest::Preview(id));
        }
    }

    /// One key for the page, which has all of them while it is open.
    fn page_key(&mut self, key: ratatui::crossterm::event::KeyEvent) {
        // Whatever the page last said back was about the action before this
        // one: a refusal the reader has moved on from must not stay on screen.
        if let Some(page) = self.page.as_mut() {
            page.set_notice(None);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let searching = self.page.as_ref().is_some_and(sessions::Page::searching);
        if searching {
            match key.code {
                KeyCode::Esc => {
                    if let Some(page) = self.page.as_mut() {
                        page.end_search();
                    }
                    self.ask_preview();
                }
                KeyCode::Backspace => {
                    if let Some(page) = self.page.as_mut() {
                        page.backspace_search();
                    }
                    self.ask_preview();
                }
                KeyCode::Enter => {
                    if let Some(page) = self.page.as_mut() {
                        page.end_search();
                    }
                    self.ask_preview();
                }
                KeyCode::Char(character) if !ctrl => {
                    if let Some(page) = self.page.as_mut() {
                        page.type_search(character);
                    }
                    self.ask_preview();
                }
                _ => {}
            }
            return;
        }
        // The help screen and the rename field take the keys while they are
        // up: the page behind them is not being driven.
        if self.page.as_ref().is_some_and(sessions::Page::help) {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('?')) {
                if let Some(page) = self.page.as_mut() {
                    page.toggle_help();
                }
            }
            return;
        }
        if self
            .page
            .as_ref()
            .is_some_and(|page| page.rename_input().is_some())
        {
            match key.code {
                KeyCode::Enter => {
                    if let Some((id, name)) =
                        self.page.as_mut().and_then(sessions::Page::take_rename)
                    {
                        if let Some(page) = self.page.as_mut() {
                            page.apply_rename(&id, name.clone());
                        }
                        self.ask(UiRequest::Rename { id, name });
                    }
                }
                KeyCode::Esc => {
                    if let Some(page) = self.page.as_mut() {
                        page.cancel_rename();
                    }
                }
                KeyCode::Backspace => {
                    if let Some(page) = self.page.as_mut() {
                        page.backspace_rename();
                    }
                }
                KeyCode::Char(character) if !ctrl => {
                    if let Some(page) = self.page.as_mut() {
                        page.type_rename(character);
                    }
                }
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Esc => self.close_page(),
            KeyCode::Up | KeyCode::Char('k') => self.page_step(-1),
            KeyCode::Down | KeyCode::Char('j') => self.page_step(1),
            KeyCode::PageUp => self.page_scroll_preview(-5),
            KeyCode::PageDown => self.page_scroll_preview(5),
            KeyCode::Left => {
                if let Some(page) = self.page.as_mut() {
                    page.to_folders();
                }
            }
            KeyCode::Right => {
                let folders = self
                    .page
                    .as_ref()
                    .is_some_and(|page| page.column() == sessions::Column::Folders);
                if folders {
                    if let Some(page) = self.page.as_mut() {
                        page.enter_folder();
                    }
                    self.ask_preview();
                } else {
                    self.open_selected();
                }
            }
            KeyCode::Enter => {
                let folders = self
                    .page
                    .as_ref()
                    .is_some_and(|page| page.column() == sessions::Column::Folders);
                if folders {
                    if let Some(page) = self.page.as_mut() {
                        page.enter_folder();
                    }
                    self.ask_preview();
                } else {
                    self.open_selected();
                }
            }
            KeyCode::Char('/') => {
                if let Some(page) = self.page.as_mut() {
                    page.begin_search();
                }
            }
            KeyCode::Char('s') => self.filter_page(|page| page.toggle_sort()),
            KeyCode::Char('.') => self.filter_page(|page| page.toggle_archived()),
            KeyCode::Char('c') => self.filter_page(|page| page.toggle_this_folder()),
            KeyCode::Char('g') => self.filter_page(|page| page.toggle_gone()),
            KeyCode::Char('n') => self.ask(UiRequest::Open(String::new())),
            KeyCode::Char('?') => {
                if let Some(page) = self.page.as_mut() {
                    page.toggle_help();
                }
            }
            KeyCode::Char(' ') => {
                if let Some(page) = self.page.as_mut() {
                    page.fold_children();
                }
            }
            // The model refuses what cannot be acted on — the session this
            // process is driving, and one another process holds — and says why;
            // only what it allows reaches the store.
            KeyCode::Char('a') => {
                let waiting = self.approval.is_some();
                if let Some((id, archived)) = self
                    .page
                    .as_mut()
                    .and_then(|page| page.toggle_archive(waiting))
                {
                    self.ask(UiRequest::Archive { id, archived });
                }
            }
            KeyCode::Char('r') => {
                if let Some(page) = self.page.as_mut() {
                    page.begin_rename();
                }
            }
            KeyCode::Char('u') => {
                if let Some((id, unread)) =
                    self.page.as_mut().and_then(sessions::Page::toggle_unread)
                {
                    self.ask(UiRequest::Read { id, read: !unread });
                }
            }
            _ => {}
        }
    }

    /// Change a filter and follow it with the consequences: the list is cut
    /// differently, so the row under the cursor is a different session and its
    /// conversation has to be asked for again.
    fn filter_page(&mut self, change: impl FnOnce(&mut sessions::Page)) {
        if let Some(page) = self.page.as_mut() {
            change(page);
        }
        self.preview_asked = None;
        self.ask_preview();
    }

    /// Move the selection in whichever column has the keys.
    fn page_step(&mut self, by: isize) {
        if let Some(page) = self.page.as_mut() {
            page.step(by);
        }
        self.ask_preview();
    }

    /// Scroll the preview, which is the one part of the page the selection does
    /// not move.
    fn page_scroll_preview(&mut self, by: isize) {
        if let Some(page) = self.page.as_mut() {
            page.scroll_preview(by);
        }
    }

    /// Open the row under the cursor. The session already being driven here
    /// just closes the page; anything else is a question for the binary, which
    /// knows whether a turn is running and whether another process holds the
    /// lease.
    fn open_selected(&mut self) {
        let Some(page) = self.page.as_ref() else {
            return;
        };
        let Some(row) = page.selected_row() else {
            return;
        };
        if row.id == self.header.session {
            self.close_page();
            return;
        }
        let id = row.id.clone();
        self.ask(UiRequest::Open(id));
    }

    /// A wheel over the page: over the preview it scrolls the conversation, over
    /// the list it moves the selection, and neither touches the turn behind it.
    fn page_wheel(&mut self, x: u16, y: u16, by: isize) {
        if mouse::contains(self.page_preview, x, y) {
            self.page_scroll_preview(by);
            return;
        }
        self.page_step(by.signum());
    }

    /// The preview's conversation as plain text, from the row it is scrolled to:
    /// what a drag over it copies. A folded run of steps copies as its summary,
    /// which is what the frame shows.
    fn page_preview_lines(&self) -> Vec<String> {
        let Some(page) = self.page.as_ref() else {
            return Vec::new();
        };
        page.preview_rows()
            .into_iter()
            .skip(page.preview_top())
            .map(|row| match row {
                sessions::PreviewRow::Line { kind, text } => match kind {
                    sessions::Kind::User => format!("> {text}"),
                    sessions::Kind::Steer => format!("↳ {text}"),
                    // The frame indents the two tones that are not somebody
                    // speaking; a copy must carry the same text it shows.
                    // The blank row that sets a steered message apart is page
                    // furniture, not something anybody said: a copy leaves it out.
                    sessions::Kind::Note if text.trim().is_empty() => String::new(),
                    sessions::Kind::Tool | sessions::Kind::Note => format!("  {text}"),
                    _ => text,
                },
                sessions::PreviewRow::Steps { count, open, .. } => {
                    let mark = if open { '▾' } else { '▸' };
                    format!("{mark} Đã chạy {count} bước")
                }
            })
            .collect()
    }

    /// A click on the page: a folder row filters the list, a session row
    /// selects it, and a second click on the selected row opens it.
    fn page_click(&mut self, x: u16, y: u16) -> bool {
        // The columns share screen rows, so the click is placed by its column
        // before its row is looked up: row 4 is a folder on the left and a
        // session in the middle at the same time.
        if mouse::contains(self.page_folders_area, x, y) {
            let Some(at) = self
                .page_folders
                .iter()
                .find(|(row, _)| *row == y)
                .map(|(_, at)| *at)
            else {
                return false;
            };
            if let Some(page) = self.page.as_mut() {
                page.click_folder(at);
            }
            self.preview_asked = None;
            self.ask_preview();
            return true;
        }
        if mouse::contains(self.page_preview_text, x, y) {
            // The conversation's rows are where a click folds a run of steps.
            let row = usize::from(y.saturating_sub(self.page_preview_text.y))
                + self
                    .page
                    .as_ref()
                    .map(sessions::Page::preview_top)
                    .unwrap_or(0);
            return self
                .page
                .as_mut()
                .is_some_and(|page| page.click_preview(row));
        }
        if !mouse::contains(self.page_list, x, y) {
            return false;
        }
        let Some(index) = self
            .page_rows
            .iter()
            .find(|(row, _)| *row == y)
            .map(|(_, at)| *at)
        else {
            return false;
        };
        // A click selects the row; a second click on the row that is already
        // selected goes in, the way it does in Vibe.
        let again = self
            .page
            .as_mut()
            .is_some_and(|page| page.click_session(index));
        if again {
            self.open_selected();
            return true;
        }
        self.ask_preview();
        true
    }

    /// A click on something the frame painted that is not a block of the page:
    /// the pin, or the `← sessions` hint. Answers whether it took the click, so
    /// a plain press does not also fold whatever sits under it.
    fn click_link(&mut self, x: u16, y: u16) -> bool {
        if let Some((index, rect)) = self.sticky {
            if mouse::contains(rect, x, y) {
                self.scroll_to_prompt(index);
                return true;
            }
        }
        if self
            .sessions_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            self.open_page();
            return true;
        }
        if self
            .ctx_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The gauge is the second way in, and it leaves the same way a
            // typed line does: one path out of the surface for both.
            self.pending_line = Some("/context".to_string());
            return true;
        }
        if self
            .model_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The name on the border opens the panel directly: it is a view the
            // surface owns, not a command the binary has to run.
            self.open_models();
            return true;
        }
        if self
            .thinking_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The bracket beside the name is the shortcut round the panel, and
            // it walks the level the way the panel's `t` does.
            self.turn_thinking();
            return true;
        }
        if self
            .mode_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The label says what the gate will let through, so it is also the
            // place to change it: one press, one step round the ring.
            self.turn_mode();
            return true;
        }
        if self
            .cancel_link
            .is_some_and(|rect| mouse::contains(rect, x, y))
        {
            // The word on the running line is the same request `Ctrl+C` makes,
            // and it leaves through the same door: the caller sees the flag.
            self.cancel_requested = true;
            return true;
        }
        // The queue's buttons and rows. A row is the one message it shows, so a
        // press drops that one; the two buttons spend the ends of the queue.
        let hit = self
            .queue_hits
            .iter()
            .find(|(rect, _)| mouse::contains(*rect, x, y))
            .map(|(_, slot)| *slot);
        match hit {
            Some(queue::Slot::Steer) => {
                self.steer_queued = true;
                return true;
            }
            Some(queue::Slot::Drop) => {
                self.queue.pop_last();
                return true;
            }
            Some(queue::Slot::Row(at)) => {
                self.queue.remove(at);
                return true;
            }
            None => {}
        }
        false
    }

    /// Bring a prompt back under the top edge.
    ///
    /// The scroll lands on the prompt's own first row, where the pin has
    /// nothing left to cover — so the message comes back whole instead of
    /// hidden behind the line that stands for it.
    fn scroll_to_prompt(&mut self, index: usize) {
        if let Some((_, row)) = self.prompt_rows.iter().find(|(at, _)| *at == index) {
            self.follow = false;
            self.top = *row;
        }
    }

    /// Fold every group: the page becomes one line per thing the agent did.
    ///
    /// A block is keyed by the entry that opens it, and a turn has two of them
    /// (its reasoning and its tool list), so every action entry is a key.
    fn fold_all_groups(&mut self) {
        for (index, entry) in self.entries.iter().enumerate() {
            if matches!(entry, Entry::Thought(_) | Entry::Tool { .. }) {
                self.folded.insert(index);
                self.folded_items.insert(index);
            }
        }
    }

    /// Fold every group and every item, or open all of it when anything is
    /// closed.
    fn toggle_all_groups(&mut self) {
        if self.folded.is_empty() && self.folded_items.is_empty() {
            self.fold_all_groups();
            self.folded_items = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| matches!(entry, Entry::Thought(_) | Entry::Tool { .. }))
                .map(|(index, _)| index)
                .collect();
        } else {
            self.folded.clear();
            self.folded_items.clear();
        }
    }

    fn push_entry(&mut self, entry: Entry) {
        self.open_block = None;
        let index = self.entries.len();
        let folds = matches!(entry, Entry::Thought(_) | Entry::Tool { .. });
        self.entries.push(entry);
        // A turn arrives folded, and so does the group holding it: what it did
        // is one line until the reader asks for more. The first index of a run
        // is the key its summary writes, so both sets carry it.
        if folds {
            self.folded.insert(index);
            self.folded_items.insert(index);
        }
    }

    /// Re-derive the popup from the composer's text.
    ///
    /// A line that opens with `/` is a command being typed, so the popup opens
    /// and filters; anything else closes it. Called after every edit, so the
    /// marker and the popup cannot disagree with the text.
    fn refresh_palette(&mut self) {
        if palette::Palette::query_of(&self.input).is_none() {
            self.palette = None;
            return;
        }
        if self.palette.is_none() {
            let mut open = palette::Palette::new(self.commands.clone());
            open.set_height(PALETTE_ROWS);
            self.palette = Some(open);
        }
        let stay = self
            .palette
            .as_mut()
            .is_some_and(|open| open.sync(&self.input));
        if !stay {
            self.palette = None;
        }
    }

    /// Move the highlight, clamped at both ends of the filtered list.
    fn palette_step(&mut self, forward: bool) {
        if let Some(open) = self.palette.as_mut() {
            open.set_height(PALETTE_ROWS);
            if forward {
                open.select_next();
            } else {
                open.select_previous();
            }
        }
    }

    /// `Tab`: type the highlighted entry into the composer and close the popup.
    fn palette_complete(&mut self) {
        if let Some(done) = self.palette.as_ref().and_then(palette::Palette::completion) {
            self.input = done;
            self.palette = None;
        }
    }

    /// `Enter` with the popup open: type the entry, then answer whether it can
    /// run as it stands.
    ///
    /// A built-in runs when it takes no arguments — Enter on `/help` should
    /// answer — or when the reader has already typed it in full, which is how
    /// `/model` asks for the current model without a second keypress. A
    /// half-typed command, and every skill, is a name to build on: it lands in
    /// the composer for the reader to finish.
    fn palette_enter(&mut self) -> bool {
        let Some(item) = self.palette.as_ref().and_then(|open| open.selected_item()) else {
            // Nothing matched, so there is no popup on screen and no entry to
            // type: Enter is the composer's again, and the line goes out as
            // written. Swallowing it left the reader pressing a key at a popup
            // they could not see.
            self.palette = None;
            return true;
        };
        let typed = palette::Palette::query_of(&self.input).unwrap_or("");
        let exact = typed.trim_end() == item.name;
        let runnable = item.source == palette::Source::Builtin && (item.args.is_empty() || exact);
        self.palette_complete();
        self.input = self.input.trim_end().to_string();
        runnable
    }

    /// Append streamed text to the entry of that kind when it is still open,
    /// opening one only at the start of a run. A delta is a fragment of a
    /// message, not a new message.
    fn push_streamed(&mut self, kind: OpenBlock, text: &str) {
        if self.open_block == Some(kind)
            && self
                .entries
                .last_mut()
                .is_some_and(|entry| entry.append(text))
        {
            return;
        }
        let entry = match kind {
            OpenBlock::Assistant => Entry::Assistant(text.to_string()),
            OpenBlock::Thought => Entry::Thought(text.to_string()),
        };
        let index = self.entries.len();
        self.open_block = Some(kind);
        self.entries.push(entry);
        if kind == OpenBlock::Thought {
            self.folded.insert(index);
            self.folded_items.insert(index);
        }
    }

    /// Attach a result to the tool call it answers, if one is still open.
    fn finish_tool(&mut self, name: &str, text: String, ok: bool) {
        self.open_block = None;
        for entry in self.entries.iter_mut().rev() {
            if let Entry::Tool {
                name: call, result, ..
            } = entry
            {
                if result.is_none() && call == name {
                    *result = Some(ToolResult { ok, text });
                    return;
                }
            }
        }
        // No matching call: keep the output rather than drop it on the floor.
        self.entries.push(Entry::Note(text));
    }
    fn shark(&self) -> SharkState {
        if self.shark_error_until.is_some_and(|t| Instant::now() < t) {
            SharkState::Error
        } else if self.approval.is_some() {
            SharkState::Thinking
        } else if self.busy {
            SharkState::Working
        } else {
            SharkState::Idle
        }
    }
}

/// Run the TUI on the calling thread. User submissions go out on
/// `input_tx`; agent events arrive on `event_rx`. Approval requests
/// carry their own reply channel, so the gate in the agent remains
/// the only path a tool call can take.
pub fn run(
    header: HeaderInfo,
    options: Options,
    request_tx: Sender<UiRequest>,
    input_tx: Sender<String>,
    event_rx: Receiver<UiEvent>,
    cancel_tx: Sender<()>,
    commands: Vec<palette::Item>,
) -> io::Result<()> {
    let mut terminal = ratatui::init();
    // The app takes the mouse, so a click can open a block and the wheel can
    // scroll three lines at a time. Selecting text stays possible: terminals
    // keep Shift+drag for themselves even while an app reports the mouse.
    // Before capture, which writes the whole console input mode: a console
    // still in VT input mode decodes mouse reports itself, so a click never
    // reaches the app and nothing on screen opens.
    let vt_input = console::disable_vt_input();
    // The tab this app is in says which app it is, and says it only while it is
    // running: the title is pushed before it is set, so a terminal that keeps a
    // title stack hands the shell's own back on the way out instead of leaving
    // our name over a prompt.
    let _ = ratatui::crossterm::execute!(
        io::stdout(),
        ratatui::crossterm::style::Print("\u{1b}[22;0t"),
        ratatui::crossterm::style::Print(format!("\u{1b}]0;{WINDOW_TITLE}\u{7}")),
    );
    let _ = ratatui::crossterm::execute!(io::stdout(), EnableMouseCapture);
    // On Windows crossterm's capture is a console-mode call only: it writes no
    // terminal sequences at all, so Windows Terminal never hears that the app
    // wants the mouse and keeps it for text selection. Ask in VT terms too:
    // press and release, drag, and SGR coordinates.
    if cfg!(windows) {
        let _ = ratatui::crossterm::execute!(
            io::stdout(),
            ratatui::crossterm::style::Print("[?1006h")
        );
        // What the console input mode actually is, once, for the log.
        trace_mode();
    }
    let result = run_inner(
        &mut terminal,
        header,
        options,
        request_tx,
        input_tx,
        event_rx,
        cancel_tx,
        commands,
    );
    let _ = ratatui::crossterm::execute!(io::stdout(), DisableMouseCapture);
    console::restore_vt_input(vt_input);
    if cfg!(windows) {
        let _ = ratatui::crossterm::execute!(
            io::stdout(),
            ratatui::crossterm::style::Print("[?1006l")
        );
    }
    // Pop the title before the screen goes back: the sequence restores the one
    // the emulator held, and a terminal with no title stack ignores it, so the
    // worst case is the name staying rather than something being left broken.
    let _ = ratatui::crossterm::execute!(
        io::stdout(),
        ratatui::crossterm::style::Print("\u{1b}[23;0t")
    );
    ratatui::restore();
    result
}

/// Record the console input mode when `AIVORA_TUI_MOUSE_LOG` names a file: the
/// mouse lives or dies on two bits (mouse input set, VT input clear).
fn trace_mode() {
    let Some(path) = std::env::var_os("AIVORA_TUI_MOUSE_LOG") else {
        return;
    };
    let mode = match console::input_mode() {
        Some(mode) => format!("0x{mode:04x}"),
        None => "unknown".to_string(),
    };
    let line = format!("capture: console input mode {mode}\n");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| io::Write::write_all(&mut file, line.as_bytes()));
}

/// Record every mouse event when `AIVORA_TUI_MOUSE_LOG` names a file, with the
/// region it landed in and the header rows of the frame it landed on. A click
/// that looks dead is either an event that never arrived or a hit that missed,
/// and this tells the two apart without guessing.
fn trace_mouse(app: &App, mouse: &ratatui::crossterm::event::MouseEvent) {
    let Some(path) = std::env::var_os("AIVORA_TUI_MOUSE_LOG") else {
        return;
    };
    let region = match app.regions.hit(mouse.column, mouse.row) {
        Some(Target::Chat) => "chat",
        Some(Target::Composer) => "composer",
        Some(Target::Approval) => "approval",
        Some(Target::Completion) => "completion",
        None => "none",
    };
    let header = app
        .headers
        .iter()
        .filter(|(first, last, _)| *first <= mouse.row && mouse.row <= *last)
        .min_by_key(|(first, last, _)| last.saturating_sub(*first))
        .map(|(_, _, header)| format!("key={} group={}", header.key, header.group))
        .unwrap_or_else(|| "-".to_string());
    let line = format!(
        "{:?} col={} row={} region={region} header={header}\n",
        mouse.kind, mouse.column, mouse.row
    );
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| io::Write::write_all(&mut file, line.as_bytes()));
}

#[allow(
    clippy::too_many_arguments,
    reason = "the surface is handed its channels once, at start-up"
)]
fn run_inner(
    terminal: &mut ratatui::DefaultTerminal,
    header: HeaderInfo,
    options: Options,
    request_tx: Sender<UiRequest>,
    input_tx: Sender<String>,
    event_rx: Receiver<UiEvent>,
    cancel_tx: Sender<()>,
    commands: Vec<palette::Item>,
) -> io::Result<()> {
    let start = Instant::now();
    let mut intro_done = false;
    // Whether this turn already asked to be cancelled: a second Ctrl+C
    // leaves the app instead of asking again.
    let mut cancel_sent = false;
    let mut fx: EffectManager<()> = EffectManager::default();
    let mut last = Instant::now();
    let mut app = App {
        header,
        options,
        entries: Vec::new(),
        input: String::new(),
        busy: false,
        tokens_in: 0,
        tokens_out: 0,
        status: "ready".into(),
        approval: None,
        shark_error_until: None,
        open_block: None,
        top: 0,
        viewport: 0,
        total: 0,
        follow: true,
        folded: std::collections::BTreeSet::new(),
        folded_items: std::collections::BTreeSet::new(),
        durations: std::collections::BTreeMap::new(),
        busy_since: None,
        regions: Regions::default(),
        selection: None,
        headers: Vec::new(),
        chat_area: Rect::default(),
        chat_rows: Vec::new(),
        pressed: None,
        commands,
        palette: None,
        last_usage: None,
        turn_opened: false,
        sticky: None,
        prompt_rows: Vec::new(),
        sessions_link: None,
        ctx_link: None,
        model_link: None,
        thinking_link: None,
        mode_link: None,
        cancel_link: None,
        queue: queue::Queue::default(),
        queue_hits: Vec::new(),
        cancel_requested: false,
        steer_queued: false,
        models: None,
        model_rows: Vec::new(),
        model_hits: Vec::new(),
        context_hits: Vec::new(),
        skills: None,
        skill_rows: Vec::new(),
        skills_hits: Vec::new(),
        skills_mark: None,
        skill_pending: std::collections::BTreeMap::new(),
        context: None,
        activity: Activity::default(),
        hovered: None,
        pending_line: None,
        page: None,
        page_rows: Vec::new(),
        page_folders: Vec::new(),
        page_folders_area: Rect::default(),
        page_list: Rect::default(),
        page_preview: Rect::default(),
        page_preview_text: Rect::default(),
        requests: Some(request_tx),
        preview_asked: None,
    };

    // Whether the next round owes the terminal a frame. A pointer moving inside
    // one region sets nothing here: the frame it would paint is the frame
    // already on screen.
    let mut skip_draw = false;
    loop {
        // A click on a link asks for a command. It leaves the surface the same
        // way a typed line does, so there is one path out.
        if let Some(line) = app.pending_line.take() {
            if input_tx.send(line).is_err() {
                return Ok(());
            }
        }
        // A press on the stop button asks for what `Ctrl+C` asks for, and a press
        // on the queue's own button does what `Enter` on an empty composer does.
        // The press itself is answered deep inside the surface, where neither
        // channel is in reach, so it leaves a flag and the request is made here.
        if app.cancel_requested {
            app.cancel_requested = false;
            if app.busy && !cancel_sent {
                cancel_sent = true;
                app.status = "cancelling…".into();
                let _ = cancel_tx.send(());
            }
        }
        if app.steer_queued {
            app.steer_queued = false;
            if let Some(next) = app.queue.take_first() {
                if !app.busy {
                    app.begin_turn();
                }
                if input_tx.send(next).is_err() {
                    return Ok(());
                }
            }
        }
        let ms = start.elapsed().as_millis();
        let t = start.elapsed().as_secs_f32();
        let delta = last.elapsed();
        last = Instant::now();
        if !intro_done && ms >= SPLASH_MS {
            intro_done = true;
            fx.add_effect(fx::coalesce(650));
        }

        while let Ok(ev) = event_rx.try_recv() {
            match ev {
                UiEvent::User(text) => {
                    // The first prompt of a turn asks the question; anything
                    // after it was steered into the turn that question opened.
                    // The agent sends both as user messages, in the order they
                    // reached the conversation.
                    let entry = if app.turn_opened {
                        Entry::steer(text)
                    } else {
                        app.turn_opened = true;
                        Entry::user(text)
                    };
                    app.push_entry(entry);
                    app.scroll_to_end();
                }
                UiEvent::Line(text) => app.push_entry(Entry::Note(text)),
                UiEvent::Thought(text) => app.push_streamed(OpenBlock::Thought, &text),
                UiEvent::Assistant(text) => app.push_streamed(OpenBlock::Assistant, &text),
                UiEvent::Tool { name, detail, ok } => match ok {
                    None => {
                        let summary = transcript::compact_args(&name, &detail);
                        app.push_entry(Entry::Tool {
                            name,
                            detail: summary,
                            result: None,
                        });
                    }
                    Some(ok) => {
                        if !ok {
                            app.shark_error_until = Some(Instant::now() + Duration::from_secs(2));
                        }
                        app.finish_tool(&name, detail, ok);
                    }
                },
                UiEvent::Usage { input, output } => {
                    app.tokens_in += input;
                    app.tokens_out += output;
                    // The window is filled by the last request, not by the
                    // session: summing every turn would report a context
                    // several times the size of the one being sent.
                    app.last_usage = Some((input, output));
                }
                UiEvent::Status(s) => app.status = s,
                UiEvent::Model(model) => app.header.model = model,
                UiEvent::Sessions(rows) => {
                    if let Some(page) = app.page.as_mut() {
                        page.set_rows(rows, &app.header.session);
                    }
                    // The list arrived: the row under the cursor still needs
                    // its conversation.
                    app.ask_preview();
                }
                UiEvent::SessionPreview(preview) => {
                    if let Some(page) = app.page.as_mut() {
                        page.set_preview(preview);
                    }
                }
                UiEvent::SessionName { id, name } => {
                    if let Some(page) = app.page.as_mut() {
                        page.rename(&id, name);
                    }
                }
                UiEvent::Context(breakdown) => app.context = Some(breakdown),
                UiEvent::Models { models, current } => app.take_models(models, &current),
                UiEvent::ModelsApplied { id, note } => {
                    // The note is the panel's own line: it belongs where the
                    // reader asked for something, not in the conversation. An
                    // answer about a profile the dock no longer shows still
                    // reaches the transcript, which is the only place left.
                    match app.models.as_mut() {
                        Some(panel) => panel.set_note(note),
                        None => {
                            if let Some(note) = note {
                                app.push_entry(Entry::Note(note));
                            } else if !id.is_empty() {
                                app.status = format!("model: {id}");
                            }
                        }
                    }
                }
                UiEvent::ContextWindow(window) => app.options.context_limit = window,
                UiEvent::ModelsFetched { ids, note } => app.take_fetched(ids, note),
                UiEvent::Skills { skills } => app.take_skills(skills),
                UiEvent::SkillsApplied { note } => app.take_skills_applied(note),
                UiEvent::Activity(activity) => app.activity = activity,
                UiEvent::Thinking(level) => app.header.thinking = level,
                UiEvent::Mode(mode) => {
                    // The posture the gate is really in, which is not always the
                    // one asked for: a turn that owns the gate keeps the posture
                    // it started with. The title carries the answer, so a press
                    // that changed nothing leaves the label alone instead of
                    // naming a gate the next call is not decided under.
                    app.header.mode = mode;
                }
                UiEvent::PageNotice(text) => {
                    if let Some(page) = app.page.as_mut() {
                        page.set_notice(Some(text));
                    }
                    // The answer that never came was a preview as often as not:
                    // let the next frame ask again instead of leaving the right
                    // column empty for good.
                    app.preview_asked = None;
                }
                UiEvent::SessionReplay(lines) => {
                    app.replay(lines);
                }
                UiEvent::Session(header) => {
                    // A different conversation: the page closes, because the
                    // reader asked to be in that session and the point of being
                    // there is its conversation, and everything that described
                    // the old one goes with it.
                    app.page = None;
                    app.page_rows.clear();
                    app.preview_asked = None;
                    app.header = header;
                    app.entries.clear();
                    app.durations.clear();
                    app.folded.clear();
                    app.folded_items.clear();
                    app.open_block = None;
                    app.approval = None;
                    app.selection = None;
                    app.sticky = None;
                    app.prompt_rows.clear();
                    app.busy = false;
                    app.busy_since = None;
                    app.tokens_in = 0;
                    app.tokens_out = 0;
                    app.last_usage = None;
                    app.turn_opened = false;
                    app.top = 0;
                    app.scroll_to_end();
                }
                UiEvent::Approval {
                    tool,
                    arguments,
                    reply,
                } => {
                    app.approval = Some((tool, arguments, reply, 0));
                }
                UiEvent::TurnDone => {
                    if let (Some(since), Some(start)) = (app.busy_since, app.turn_start()) {
                        app.durations.insert(start, since.elapsed());
                    }
                    app.busy = false;
                    app.busy_since = None;
                    app.open_block = None;
                    // A turn that ended while a question was open (cancel, run
                    // budget) must not leave the box behind: nobody is waiting
                    // for its answer any more.
                    app.approval = None;
                    cancel_sent = false;
                    // The next prompt opens a turn of its own.
                    app.turn_opened = false;
                    // The turn ended while the Sessions page was up: the reader
                    // was looking somewhere else, so its session has news they
                    // have not seen. Opening it again marks it read.
                    if app.page.is_some() && !app.header.session.is_empty() {
                        app.ask(UiRequest::Read {
                            id: app.header.session.clone(),
                            read: false,
                        });
                    }
                    // Nothing folds here: what it did is already one line per
                    // item, and the reader closes it with a click if they want.
                    app.status = "ready".into();
                    // The queue has its say now that the turn it waited for is
                    // over: the next line opens a turn of its own, and the clock
                    // starts with it.
                    if let Some(next) = app.queue.take_first() {
                        app.begin_turn();
                        let _ = input_tx.send(next);
                    }
                }
            }
        }

        if !skip_draw {
            terminal.draw(|frame| {
                if !intro_done {
                    draw_splash(frame, &app.header.version, ms, t);
                } else {
                    draw_app(frame, &mut app, t);
                    let area = frame.area();
                    fx.process_effects(delta.into(), frame.buffer_mut(), area);
                }
            })?;
        }
        skip_draw = false;

        // The console mode is shared: re-assert it before every read, or a
        // child process that touched it silently kills the mouse.
        console::keep_mouse_mode();
        if event::poll(Duration::from_millis(16))? {
            let ev = event::read()?;
            if let Event::Mouse(mouse) = ev {
                // A pointer crossing the frame is news only when it arrives
                // somewhere new: inside one target, or over nothing, the frame
                // already on screen is the right one, and repainting it would
                // cost a whole page for every cell the mouse passed over.
                if mouse.kind == MouseEventKind::Moved && !app.hover(mouse.column, mouse.row) {
                    skip_draw = true;
                    continue;
                }
                if app.page.is_some() {
                    // On the page the wheel moves the list and a click picks a
                    // row; the conversation underneath takes no mouse at all.
                    match mouse.kind {
                        MouseEventKind::ScrollUp => app.page_wheel(mouse.column, mouse.row, -3),
                        MouseEventKind::ScrollDown => app.page_wheel(mouse.column, mouse.row, 3),
                        MouseEventKind::Down(MouseButton::Left) => {
                            app.press(mouse.column, mouse.row)
                        }
                        MouseEventKind::Drag(MouseButton::Left) => {
                            app.drag_to(mouse.column, mouse.row);
                        }
                        MouseEventKind::Up(MouseButton::Left) => {
                            app.release(mouse.column, mouse.row);
                        }
                        _ => {}
                    }
                    continue;
                }
                trace_mouse(&app, &mouse);
                match mouse.kind {
                    MouseEventKind::ScrollUp => app.scroll_by(WHEEL_STEP),
                    MouseEventKind::ScrollDown => app.scroll_by(-WHEEL_STEP),
                    MouseEventKind::Down(MouseButton::Left) => app.press(mouse.column, mouse.row),
                    MouseEventKind::Drag(MouseButton::Left) => app.drag_to(mouse.column, mouse.row),
                    MouseEventKind::Up(MouseButton::Left) => app.release(mouse.column, mouse.row),
                    _ => {}
                }
                continue;
            }
            if let Event::Key(key) = ev {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                    // The tail of the queue is the nearest thing to an undo: it is
                    // the last line typed and the only one that has been sent
                    // nowhere yet. Cancelling the turn is what is left once the
                    // queue is empty.
                    if app.drop_queued() {
                        continue;
                    }
                    if app.busy && !cancel_sent {
                        cancel_sent = true;
                        app.status = "cancelling…".into();
                        let _ = cancel_tx.send(());
                    } else {
                        return Ok(());
                    }
                    continue;
                }
                // The page has every key while it is open: nothing meant for
                // it may reach the composer underneath, and Esc is the way out.
                // Scrollback: positive is older. End returns to the tail.
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                let shift = key.modifiers.contains(KeyModifiers::SHIFT);
                match key.code {
                    KeyCode::PageUp => app.scroll_by(10),
                    KeyCode::PageDown => app.scroll_by(-10),
                    KeyCode::Char('u') if ctrl => app.scroll_by(10),
                    KeyCode::Char('d') if ctrl => app.scroll_by(-10),
                    KeyCode::Up if shift || app.input.is_empty() => app.scroll_by(1),
                    KeyCode::Down if shift || app.input.is_empty() => app.scroll_by(-1),
                    KeyCode::Home => app.scroll_to_top(),
                    KeyCode::End => app.scroll_to_end(),
                    KeyCode::Char('e') if ctrl => app.toggle_all_groups(),
                    _ => {}
                }
                if !intro_done {
                    match key.code {
                        KeyCode::Enter => {
                            intro_done = true;
                            fx.add_effect(fx::coalesce(650));
                        }
                        KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                        _ => {}
                    }
                    continue;
                }
                if app.approval.is_some() {
                    let mut done: Option<ApprovalChoice> = None;
                    if let Some((_, _, _, sel)) = &mut app.approval {
                        match key.code {
                            KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                            KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(2),
                            KeyCode::Char('1') => done = Some(ApprovalChoice::Once),
                            KeyCode::Char('2') => done = Some(ApprovalChoice::Always),
                            KeyCode::Char('3') | KeyCode::Esc => done = Some(ApprovalChoice::Deny),
                            KeyCode::Enter => {
                                done = Some(match *sel {
                                    0 => ApprovalChoice::Once,
                                    1 => ApprovalChoice::Always,
                                    _ => ApprovalChoice::Deny,
                                })
                            }
                            _ => {}
                        }
                    }
                    if let Some(choice) = done {
                        if let Some((_, _, reply, _)) = app.approval.take() {
                            let _ = reply.send(choice);
                        }
                    }
                    continue;
                }
                // The page has the keys while it is open — after the gate's
                // question, never before it: a tool waiting on an approval must
                // not be buried under a page the reader is browsing.
                if app.page.is_some() {
                    app.page_key(key);
                    continue;
                }
                // The panel owns the keyboard while it is up, and the turn
                // behind it keeps streaming: it is a reading of the window, not
                // a place to type into.
                if app.panel_key(key.code, ctrl) {
                    continue;
                }
                // The palette owns the keys that steer it, before the page
                // sees them: Up/Down (and Ctrl+P/Ctrl+N) move the highlight,
                // Tab types the entry, Esc closes the popup without touching
                // the input or the running turn.
                if app.palette.is_some() {
                    let up = key.code == KeyCode::Up || (ctrl && key.code == KeyCode::Char('p'));
                    let down =
                        key.code == KeyCode::Down || (ctrl && key.code == KeyCode::Char('n'));
                    if up {
                        app.palette_step(false);
                        continue;
                    }
                    if down {
                        app.palette_step(true);
                        continue;
                    }
                    match key.code {
                        KeyCode::Tab => {
                            app.palette_complete();
                            continue;
                        }
                        KeyCode::Esc => {
                            app.palette = None;
                            continue;
                        }
                        // A command that takes no arguments runs as it
                        // stands; anything else is typed for the reader to
                        // finish, so the keypress ends here.
                        KeyCode::Enter if !app.palette_enter() => continue,
                        _ => {}
                    }
                }
                // Shift+Tab turns the gate's posture. It sits after the docks
                // and the page, because both own their keys first: the model
                // form walks its fields backwards on the same keystroke.
                if key.code == KeyCode::BackTab {
                    app.turn_mode();
                    continue;
                }
                match key.code {
                    // The footer says `← sessions`, so the key does what it
                    // says — the same page the link opens, and only while the
                    // composer is empty: with text in it, `←` belongs to the
                    // cursor.
                    KeyCode::Left if app.input.is_empty() => app.open_page(),
                    KeyCode::Enter => {
                        // Leaving is the loop's own affair: it returns, it does
                        // not send.
                        let text = app.input.trim().to_string();
                        if text == "/quit" || text == "/exit" {
                            return Ok(());
                        }
                        if let Submission::Line(line) = app.submit_composer() {
                            if input_tx.send(line).is_err() {
                                return Ok(());
                            }
                        }
                    }
                    KeyCode::Backspace => {
                        app.input.pop();
                        app.refresh_palette();
                    }
                    KeyCode::Char(c) => {
                        app.input.push(c);
                        app.refresh_palette();
                    }
                    KeyCode::Esc => return Ok(()),
                    _ => {}
                }
            }
        }
    }
}

/// What the tab and the window are called while this app is in them.
///
/// Set on the terminal's own title channel as the surface opens and popped as it
/// closes, so a reader with a dozen tabs can tell which one is running an agent —
/// and so the name is not left behind over a plain shell prompt.
const WINDOW_TITLE: &str = "Aivora Code";

/// The columns the shark takes, and the margin before it.
///
/// The margin is two cells of the art's own: the logo used to start in the first
/// column of the page and read as if it had been clipped by the frame.
const SHARK_ART: usize = 18;
const SHARK_MARGIN: usize = 2;
/// Between the art and the words beside it.
const SHARK_GAP: usize = 2;

/// The banner the transcript opens with: the shark, which build this is, which
/// model answers, and the one key that explains the rest.
///
/// One blank row in front of the art, so the shark does not start against the
/// frame's own top edge, and exactly three rows beside it. It used to carry a row
/// per command and spill whatever did not fit under the shark, which pushed the
/// art down a narrow page and read as a wall of text; `/help` is one keystroke
/// away and says more than a banner can.
///
/// It is the page's first item rather than a fixed block, so it scrolls off the
/// top like any other line and the frame stops paying seven rows for a hello.
fn banner_lines(app: &App, width: usize, t: f32) -> Vec<Line<'static>> {
    // One row of air before the art.
    let mut out: Vec<Line<'static>> = vec![Line::default()];
    let words = banner_words(app);
    let beside = SHARK_MARGIN + SHARK_ART + SHARK_GAP;
    // Under the art plus room to say something, the words carry the banner alone,
    // which beats half a mascot; every row is cut to the width it is given so a
    // long greeting wraps into nothing.
    if width < beside + 24 {
        out.extend(
            words
                .into_iter()
                .map(|line| bottom_bar::clip_line(&line, width)),
        );
        return out;
    }
    let mut cv = Canvas::new(SHARK_ART as u16, 5);
    cv.px.iter_mut().for_each(|pixel| *pixel = None);
    draw_shark(&mut cv, 0, 0, app.shark(), t);
    let room = width - beside;
    for (row, art) in cv.spans().into_iter().enumerate() {
        let mut line: Vec<Span<'static>> = vec![Span::raw(" ".repeat(SHARK_MARGIN))];
        line.extend(art);
        line.push(Span::raw(" ".repeat(SHARK_GAP)));
        if let Some(extra) = words.get(row) {
            // Cut here rather than at draw time: a row that wraps would land
            // under the shark and push it up a line.
            line.extend(bottom_bar::clip_line(extra, room).spans.iter().cloned());
        }
        out.push(Line::from(line));
    }
    out
}

/// The three rows that ride beside the shark: the build, who is answering, and
/// where to read the rest.
fn banner_words(app: &App) -> Vec<Line<'static>> {
    let title = if app.header.version.is_empty() {
        "AIVORA CODE".to_string()
    } else {
        format!("AIVORA CODE v{}", app.header.version)
    };
    // The model answering, when the run names one: a session that opened on a
    // profile should say which, and the greeting alone said nothing about it.
    // Both forms are short on purpose — this is a banner beside a mascot, not a
    // sentence, and a line long enough to be cut reads worse than a short one.
    let greeting = if app.header.model.is_empty() {
        "Chào cậu · Kaiyo Shark trông chừng".to_string()
    } else {
        format!("Chào cậu · {}", app.header.model)
    };
    vec![
        Line::from(Span::styled(
            title,
            Style::default()
                .fg(CYAN.color())
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            greeting,
            Style::default().fg(ASSIST_TEXT.color()),
        )),
        Line::from(vec![
            Span::styled("Gõ ", Style::default().fg(NOTE.color())),
            Span::styled("/help", Style::default().fg(PROMPT.color())),
            Span::styled(" để xem danh sách lệnh", Style::default().fg(NOTE.color())),
        ]),
    ]
}

/// The composer: a clean border around the input.
///
/// The working directory and the branch used to sit on that border as a title;
/// they now live in the footer, so nothing crowds the box the reader types
/// into and the border is just a border.
///
/// Returns the cells the model's name occupies on the top border, when it was
/// drawn: that name is the way into the "Select Model" panel, and a link has to
/// name the columns it owns or a click on the mode beside it would open it too.
fn draw_composer(frame: &mut Frame, app: &App, area: Rect, t: f32) -> TitleLinks {
    // The caret blinks on the frame clock, like the rest of the animation.
    let caret = if (t * 1.6) as i32 % 2 == 0 {
        "▌"
    } else {
        " "
    };
    let mut lines = composer_lines(
        composer_body(&app.input),
        area.width,
        app.input.starts_with('/'),
    );
    let style = Style::default().fg(USER_TEXT.color());
    if let Some(last) = lines.last_mut() {
        last.spans.push(Span::styled(caret, style));
    }
    // A prompt longer than the cap keeps its caret line on screen instead of
    // scrolling the box back to the line the reader has moved on from.
    let visible = area.height.saturating_sub(layout::COMPOSER_BORDER) as usize;
    let scroll = lines.len().saturating_sub(visible) as u16;
    // Two thin rules, no sides: the box used to close the composer in on both
    // flanks, which read as a second panel beside a page that has none. The
    // rules are what the eye needs — where typing starts and where it stops.
    // A muted grey rather than the sea's cyan: two full-width rules in a lit
    // colour were the loudest thing on a page of quiet text, and the box only has
    // to say where typing starts and stops.
    let mut block = Block::default()
        .borders(Borders::TOP | Borders::BOTTOM)
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(NOTE.color()));
    // Which model answers, how much it thinks and how the gate is set, on the
    // box's own edge, so the footer below it can be spent on where you are and
    // how full the window is. All three answer a press, and each answers it
    // differently, so each needs the cells it really owns — the title says where
    // they are, and this turns that into screen rectangles.
    let mut links = TitleLinks::default();
    if let Some((mut title, parts)) = composer_title::title_parts(
        &app.header.model,
        &app.header.thinking,
        &app.header.mode,
        area.width,
    ) {
        // The title is right-aligned on the border's last cell, so the line
        // starts where the border stops being empty.
        let start = area.right().saturating_sub(title.width() as u16);
        for (part, column, width) in parts {
            let (hovered, rect) = match part {
                composer_title::Part::Model => {
                    (app.hovered == Some(Hover::ModelTitle), &mut links.model)
                }
                composer_title::Part::Thinking => (
                    app.hovered == Some(Hover::ThinkingTitle),
                    &mut links.thinking,
                ),
                composer_title::Part::Mode => {
                    (app.hovered == Some(Hover::ModeTitle), &mut links.mode)
                }
            };
            // The tint every other link takes under the pointer: the part's own
            // cells brighten, and the rest of the border keeps its tone.
            if hovered {
                tint_at(&mut title, column, mouse::hover_accent());
            }
            *rect = Some(Rect {
                x: start.saturating_add(column).min(area.right()),
                y: area.y,
                width: width.min(area.width),
                height: 1,
            });
        }
        block = block.title(title).title_alignment(Alignment::Right);
    }
    frame.render_widget(Paragraph::new(lines).scroll((scroll, 0)).block(block), area);
    links
}

/// What Enter on the composer asked for.
///
/// The distinction is the whole point of the queue: a line either goes to the
/// binary now, waits in the queue behind one that is still running, or was never
/// a line at all because the surface answered it itself.
#[derive(Debug, PartialEq, Eq)]
enum Submission {
    /// Nothing to send: an empty box and an empty queue, or an empty box.
    Nothing,
    /// A line for the binary: a new turn, or a steer into the running one.
    Line(String),
    /// A view or a posture, already answered here — nothing leaves the surface.
    Handled,
}

/// The three places on the composer's top border that answer a press, when the
/// frame drew them: the model's name, its thinking level, and the gate's
/// posture. Empty fields are `None`, because a target nobody drew would be a
/// click that opens a panel from a cell that says something else.
#[derive(Default)]
struct TitleLinks {
    model: Option<Rect>,
    thinking: Option<Rect>,
    mode: Option<Rect>,
}

/// The column and width of the running line's stop button.
///
/// The button is drawn as two spans — the key that names it and the words that
/// say what it does — so its cells are the key's plus the words' beside it, found
/// through the strings the line itself used. Reading it back from the drawing is
/// what keeps the target on the cells a pointer can see, whatever the status word
/// or the clock did to the columns before them.
fn stop_cell(line: &Line<'static>) -> Option<(u16, u16)> {
    let (column, key) = span_cell(line, bottom_bar::STOP_KEY)?;
    let words = span_cell(line, bottom_bar::STOP_WORDS).map_or(0, |(_, width)| width);
    Some((column, key + words))
}

/// Repaint the span of `line` that starts at `column`, which is where a part of
/// the title was reported to begin.
///
/// The parts are found by column rather than by span index: the ladder above
/// drops and cuts spans depending on the width, so an index that held the name
/// on a wide box holds the separator on a narrow one. A column that starts no
/// span tints nothing, which is the honest answer for a part that was not drawn.
fn tint_at(line: &mut Line<'static>, column: u16, style: Style) -> bool {
    let mut at = 0u16;
    for span in &mut line.spans {
        if at == column {
            span.style = style;
            return true;
        }
        at = at.saturating_add(UnicodeWidthStr::width(span.content.as_ref()) as u16);
    }
    false
}

/// The composer's text as it is drawn.
///
/// In command mode the leading `/` is the prompt marker, so it is not printed
/// twice: `/ help`, never `/ /help`. The wrapping, the box height and the caret
/// all work from this text, so the box stays as tall as what it holds.
fn composer_body(input: &str) -> &str {
    input.strip_prefix('/').unwrap_or(input)
}

/// The input as drawn: the marker on the first line, four columns of hanging
/// indent after it, and the same wrapping [`layout::input_rows`] counted, so
/// the box is exactly as tall as the text it holds.
fn composer_lines(text: &str, width: u16, command: bool) -> Vec<Line<'static>> {
    let body = width.saturating_sub(layout::COMPOSER_MARKER).max(1) as usize;
    let marker = Style::default().fg(PROMPT.color());
    let mut out = Vec::new();
    for (index, raw) in text.split('\n').enumerate() {
        for (piece_index, piece) in transcript::wrap(raw, body).into_iter().enumerate() {
            // The marker says which mode the composer is in: a prompt, or the
            // slash that opened one. The caller has already dropped the input's
            // own slash, so exactly one reaches the line.
            //
            // It sits in the first column, on the same edge the rule above and
            // the footer's `← sessions` start from: two cells of indent left the
            // box visibly inset from the rest of the frame.
            let head = if index == 0 && piece_index == 0 {
                if command {
                    "/ "
                } else {
                    "❯ "
                }
            } else {
                "  "
            };
            out.push(Line::from(vec![
                Span::styled(head, marker),
                Span::styled(piece, Style::default().fg(USER_TEXT.color())),
            ]));
        }
    }
    out
}

/// The question the permission gate is asking, laid out for the slot the
/// composer would have used: the answer belongs where the prompt goes, not on
/// top of the page it is about.
fn approval_lines(
    tool: &str,
    arguments: &str,
    selected: usize,
    width: usize,
) -> Vec<Line<'static>> {
    let options = ["Cho phép một lần", "Cho phép luôn (session)", "Từ chối"];
    let mut lines = vec![
        Line::from(Span::styled(
            format!("  {tool}"),
            Style::default()
                .fg(TOOL_NAME.color())
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            format!("  {}", truncate(arguments, width.saturating_sub(4))),
            Style::default().fg(TOOL_DETAIL.color()),
        )),
        Line::default(),
    ];
    for (index, option) in options.iter().enumerate() {
        let style = if index == selected {
            Style::default()
                .fg(Rgb(4, 18, 31).color())
                .bg(CYAN.color())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        lines.push(Line::from(Span::styled(
            format!("  [{}] {option}", index + 1),
            style,
        )));
    }
    lines.push(Line::from(Span::styled(
        "  ↑↓ chọn · Enter xác nhận · Esc từ chối",
        Style::default().fg(NOTE.color()),
    )));
    lines
}

fn draw_app(frame: &mut Frame, app: &mut App, t: f32) {
    let area = frame.area();

    // The page covers the whole screen. The conversation underneath is still
    // arriving — events land in `entries` whatever is on top — so closing the
    // page shows everything that happened while it was open.
    if app.page.is_some() {
        let current = app.header.session.clone();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_secs() as i64)
            .unwrap_or(0);
        let busy = app.busy;
        if let Some(page) = app.page.as_mut() {
            // A question the gate is waiting on is the reader's to answer, and
            // the page says so with `◎` on the session that asked it.
            page.set_waiting(app.approval.is_some());
            let here = sessions_view::Here { id: &current, busy };
            let layout = sessions_view::draw(frame, area, page, here, now, app.hovered);
            app.page_rows = layout.rows;
            app.page_folders = layout.folders;
            app.page_folders_area = layout.folders_area;
            app.page_list = layout.list;
            app.page_preview = layout.preview;
            app.page_preview_text = layout.preview_text;
        }
        // The gate's question is drawn over the page, because a tool blocked on
        // an approval is the one thing on screen that cannot wait: answering it
        // is how the turn the page is browsing around keeps going.
        if let Some((tool, arguments, _, selected)) = app.approval.as_ref() {
            let rows = layout::APPROVAL_ROWS.min(area.height);
            let rect = Rect {
                y: area.bottom().saturating_sub(rows),
                height: rows,
                ..area
            };
            frame.render_widget(Clear, rect);
            frame.render_widget(
                Paragraph::new(approval_lines(
                    tool,
                    arguments,
                    *selected,
                    rect.width as usize,
                ))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(Style::default().fg(Rgb(251, 191, 36).color()))
                        .title(" ? Agent hỏi cậu "),
                ),
                rect,
            );
        }
        app.sessions_link = None;
        app.ctx_link = None;
        app.model_link = None;
        app.thinking_link = None;
        app.mode_link = None;
        app.cancel_link = None;
        app.queue_hits.clear();
        app.sticky = None;
        return;
    }

    // Four tiers, top to bottom: the transcript, what is running, the composer
    // it feeds, and one line of where you are. The approval panel borrows the
    // composer's slot, so the two never share a frame.
    let loading = bottom_bar::loading_lines(
        app.busy,
        &app.status,
        app.busy_elapsed(),
        !app.follow,
        bottom_bar::spinner_frame(t),
        app.hovered == Some(Hover::CancelRun),
    );
    // What waits its turn sits under what is running: the same tier, because
    // both are about the turn and neither belongs to the composer the reader is
    // typing into.
    let strip = app.queue.strip(area.width, app.queue_hovered());
    let strip_rows = strip.len() as u16;
    // One blank row between the page and the running line. The status sits under
    // the last thing the turn wrote, and without the gap the two read as one
    // paragraph; the row is only spent when there is something to separate.
    let air = u16::from(!loading.is_empty() || !strip.is_empty());
    let loading_rows = (loading.len() as u16 + strip_rows + air).max(1);
    // The gate's question needs its own height, and it is never shown beside
    // the composer, so the slot simply takes whichever of the two is asking.
    let approval = app
        .approval
        .as_ref()
        .map(|(tool, arguments, _, selected)| (tool.clone(), arguments.clone(), *selected));
    // The model dock, when it is open: its own height, decided once here so the
    // slot and the frame it draws into are the same plan.
    let dock = app
        .models
        .as_ref()
        .map(|panel| model_dock_rows(panel, area.width, area.height))
        .or_else(|| {
            app.skills
                .as_ref()
                .map(|panel| skills_dock_rows(panel, area.width, area.height))
        });
    let input_rows = if approval.is_some() {
        layout::APPROVAL_ROWS
    } else if app.context.is_some() {
        layout::context_rows(area.height, CONTEXT_CONTENT)
    } else if let Some(rows) = dock {
        rows
    } else {
        layout::composer_height(composer_body(&app.input), area.width, area.height)
    };
    let tiers = layout::tiers(area, loading_rows, input_rows);

    // The page: the banner, then the transcript. The last column is only given
    // up to the scrollbar once the page actually overflows, which needs a
    // second pass because dropping that column changes the wrapping.
    // The pulse: a filled square, then a hollow one, four times a second, so a
    // running block breathes without the page moving.
    let pulse = if ((t * 4.0) as u64).is_multiple_of(2) {
        transcript::PULSE_SOLID
    } else {
        transcript::PULSE_HOLLOW
    };
    let mut width = tiers.chat.width as usize;
    let mut banner = banner_lines(app, width, t);
    let mut page = app.transcript(width, pulse);
    if banner.len() + page.lines.len() > tiers.chat.height as usize && width > 8 {
        width -= 1;
        banner = banner_lines(app, width, t);
        page = app.transcript(width, pulse);
    }
    let transcript::Rendered {
        lines: body,
        headers,
        prompts,
    } = page;
    // The pin is chosen from page rows, and the page opens with the banner, so
    // the transcript's own rows move down by however tall it is.
    let banner_len = banner.len();
    let prompts: Vec<transcript::Prompt> = prompts
        .into_iter()
        .map(|prompt| transcript::Prompt {
            first: prompt.first + banner_len,
            last: prompt.last + banner_len,
            ..prompt
        })
        .collect();
    let mut lines = banner;
    lines.extend(body);
    let overflow = lines.len() > tiers.chat.height as usize;

    app.total = lines.len();
    app.viewport = tiers.chat.height as usize;
    let max = app.max_top();
    if app.follow {
        app.top = max;
    } else {
        app.top = app.top.min(max);
        if app.top >= max {
            app.follow = true;
        }
    }
    // Where each block landed on screen, banner offset and scroll included, so
    // a click anywhere in it finds it.
    let height = tiers.chat.height as usize;
    app.headers = headers
        .iter()
        .filter_map(|block| {
            let first = (block.first + banner_len).checked_sub(app.top)?;
            let last = (block.last + banner_len).checked_sub(app.top)?;
            if first >= height {
                return None;
            }
            let last = last.min(height.saturating_sub(1));
            Some((
                tiers.chat.y + first as u16,
                tiers.chat.y + last as u16,
                block.header,
            ))
        })
        .collect();
    // The question over the top of the page, once its own text has gone: only
    // while the reader is scrolled up, and only on a page tall enough to spare
    // the rows it takes.
    let pin = sticky::measure(
        &prompts,
        sticky::Viewport {
            top: app.top,
            height: tiers.chat.height,
            at_tail: app.follow,
            enabled: app.options.sticky_prompt,
        },
    );
    app.prompt_rows = prompts
        .iter()
        .map(|prompt| (prompt.index, prompt.first))
        .collect();
    let pin_lines = pin.map(|pin| {
        let text = app
            .entries
            .get(pin.index)
            .and_then(transcript::Entry::prompt_text)
            .unwrap_or("");
        let steer = pin
            .steer
            .and_then(|at| app.entries.get(at))
            .and_then(transcript::Entry::prompt_text);
        // The page gave up its last column to the scrollbar when it overflowed,
        // which is the only state a pin exists in: the pin takes the same
        // width, or it would paint over the bar the reader is using.
        sticky::lines(text, steer, width as u16)
    });
    let offset = app.top.min(u16::MAX as usize) as u16;
    app.chat_area = tiers.chat;
    app.chat_rows = lines
        .iter()
        .skip(app.top)
        .take(tiers.chat.height as usize)
        .map(line_text)
        .collect();
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(Color::Reset))
            .scroll((offset, 0)),
        tiers.chat,
    );
    // Thin, dim, and only there when there is something to scroll.
    if overflow {
        let mut bar = ScrollbarState::new(app.total)
            .viewport_content_length(app.viewport)
            .position(app.top);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_symbol("▐")
                .track_symbol(Some("│"))
                .begin_symbol(None)
                .end_symbol(None)
                .thumb_style(Style::default().fg(CYAN.color()))
                .track_style(Style::default().fg(RULE.color())),
            tiers.chat,
            &mut bar,
        );
    }

    // The pin is painted over the page, never inserted into it: opening and
    // closing it must not move the answer underneath. It is cleared first, so a
    // shorter pin row cannot let the text behind it through.
    app.sticky = None;
    if let (Some(pin), Some(pin_lines)) = (pin, pin_lines) {
        let shown = usize::from(pin.shown).min(pin_lines.len());
        let hidden = pin_lines.len().saturating_sub(shown);
        let rect = Rect {
            width: width as u16,
            height: shown as u16,
            ..tiers.chat
        };
        if rect.height > 0 {
            frame.render_widget(Clear, rect);
            let mut visible: Vec<Line<'static>> = pin_lines.into_iter().skip(hidden).collect();
            if app.hovered == Some(Hover::Pin) {
                // The pin is a link back to the prompt it replaces, so it takes
                // the tint a link takes — the arrow keeping the accent.
                for line in visible.iter_mut() {
                    for (index, span) in line.spans.iter_mut().enumerate() {
                        span.style = if index == 0 {
                            mouse::hover_accent()
                        } else {
                            mouse::hover_style()
                        };
                    }
                }
            }
            frame.render_widget(
                Paragraph::new(visible.clone()).style(Style::default().bg(Color::Reset)),
                rect,
            );
            // A drag copies what the frame shows, so the pin's own rows stand
            // in for the ones it covers.
            for (row, line) in visible.iter().enumerate() {
                if let Some(slot) = app.chat_rows.get_mut(row) {
                    *slot = line_text(line);
                }
            }
            app.sticky = Some((pin.index, rect));
        }
    }

    // The palette sits over the bottom of the page, so opening it never
    // reflows the transcript the reader is looking at.
    if let Some(open) = &app.palette {
        let view = open.view();
        let rows = (view.rows.len() as u16).saturating_add(2);
        if !view.rows.is_empty() && rows >= 3 && tiers.chat.height >= rows {
            let area = Rect {
                y: tiers.chat.y + tiers.chat.height - rows,
                height: rows,
                ..tiers.chat
            };
            frame.render_widget(Paragraph::new(palette_view::block(&view, area)), area);
        }
    }

    // The loading tier: nothing at all while idle, so the line stays quiet —
    // and at its right end, the counts the run is actually holding.
    let loading = with_summary(loading, &app.activity.summary(), tiers.loading.width);
    app.cancel_link = None;
    let top = tiers.loading.y + air;
    if !loading.is_empty() {
        frame.render_widget(
            Paragraph::new(loading.clone()),
            Rect {
                y: top,
                height: loading.len() as u16,
                ..tiers.loading
            },
        );
        // The stop button is a target, and its cells are read back from the line
        // that was drawn rather than measured a second time: a longer status or
        // a clock that reached three digits moves the word, and the target moves
        // with it.
        app.cancel_link = stop_cell(&loading[0]).map(|(x, width)| Rect {
            x: tiers.loading.x + x,
            y: top,
            width,
            height: 1,
        });
    }
    // The queue, under the running line: what was typed and is waiting, and the
    // two buttons that spend it. A button's cells come from the same layout that
    // drew them, so a press cannot land one column off the word it is under.
    app.queue_hits.clear();
    if !strip.is_empty() {
        let queue_top = top + loading.len() as u16;
        frame.render_widget(
            Paragraph::new(strip),
            Rect {
                y: queue_top,
                height: strip_rows,
                ..tiers.loading
            },
        );
        for (slot, row, column, width) in app.queue.slots(area.width) {
            app.queue_hits.push((
                Rect {
                    x: tiers.loading.x + column,
                    y: queue_top + row,
                    width,
                    height: 1,
                },
                slot,
            ));
        }
    }

    app.model_link = None;
    app.thinking_link = None;
    app.mode_link = None;
    if let Some((tool, arguments, selected)) = &approval {
        let panel = Paragraph::new(approval_lines(
            tool,
            arguments,
            *selected,
            tiers.input.width as usize,
        ))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Rgb(251, 191, 36).color()))
                .title(" ? Agent hỏi cậu "),
        );
        frame.render_widget(panel, tiers.input);
    } else if let Some(breakdown) = app.context {
        // The panel borrows the composer's slot for the same reason the gate's
        // question does: one row of the frame, one thing asking for it. It is
        // the full width there, which is the point of docking it — a breakdown
        // read across the terminal says more at a glance than a box in the
        // middle of it.
        draw_context_dock(frame, &breakdown, tiers.input, app);
    } else if app.models.is_some() {
        // The model panel docks where the composer would be, for the same
        // reason `/context` does: one slot, one thing asking for it, the full
        // width of the terminal.
        draw_model_dock(frame, tiers.input, app);
    } else if app.skills.is_some() {
        // The skills dock takes the same slot, on the same terms.
        draw_skills_dock(frame, tiers.input, app);
    } else {
        let links = draw_composer(frame, app, tiers.input, t);
        app.model_link = links.model;
        app.thinking_link = links.thinking;
        app.mode_link = links.mode;
    }

    // Footer: the right half first, because it is the part that must not be
    // clipped; the left takes whatever is left of the row.
    // The gauge measures the last request against the window the binary
    // settled on — four tiers, most reliable first — because that is the window
    // compaction measures the conversation against too. A run whose window
    // nobody knows has no window to measure, and a bar over a guessed limit
    // would read like a measurement.
    let window = match (app.options.context_limit, app.last_usage) {
        (0, _) => Window::Unknown,
        (limit, None) => Window::Unmeasured(limit),
        (limit, Some((input, output))) => Window::Measured {
            used: input + output,
            limit,
        },
    };
    let footer = bottom_bar::footer(
        &FooterInput {
            cwd: &app.header.cwd,
            branch: &app.header.branch,
            window,
            sessions: true,
            hover_sessions: app.hovered == Some(Hover::SessionsLink),
            hover_gauge: app.hovered == Some(Hover::Gauge),
        },
        tiers.bottom.width,
    );
    let right_width =
        bottom_bar::width_of(&footer.right.spans).min(tiers.bottom.width as usize) as u16;
    frame.render_widget(
        Paragraph::new(bottom_bar::clip_line(&footer.right, right_width as usize))
            .alignment(Alignment::Right)
            .style(Style::default().bg(Color::Reset)),
        tiers.bottom,
    );
    // The cell between the halves only exists while both carry something, so a
    // footer with no gauge gets the whole row for its path instead of losing a
    // column and an ellipsis to a separator nobody paints.
    let left_width = tiers
        .bottom
        .width
        .saturating_sub(right_width + u16::from(right_width > 0));
    frame.render_widget(
        Paragraph::new(bottom_bar::clip_line(&footer.left, left_width as usize))
            .style(Style::default().bg(Color::Reset)),
        Rect {
            width: left_width,
            ..tiers.bottom
        },
    );
    // The hint is a link, and only the columns it was given are: a click
    // anywhere else on the row is not a click on sessions.
    app.sessions_link = (footer.sessions_width > 0 && footer.sessions_width <= tiers.bottom.width)
        .then_some(Rect {
            width: footer.sessions_width,
            ..tiers.bottom
        });
    // The gauge is the second link on the row, and only its own columns are:
    // a click on the path beside it is still a click on nothing.
    app.ctx_link =
        (footer.ctx_width > 0 && footer.ctx_width <= tiers.bottom.width).then_some(Rect {
            x: tiers.bottom.x + tiers.bottom.width - footer.ctx_width,
            width: footer.ctx_width,
            ..tiers.bottom
        });

    // What a click is answered against. The regions are filled from the frame
    // that was just drawn, so they can never describe a stale layout, and the
    // selection is painted over the finished page so it reads on top of it.
    app.regions.clear();
    app.regions.register(tiers.chat, Target::Chat);
    app.regions.register(
        tiers.input,
        if approval.is_some() {
            Target::Approval
        } else {
            Target::Composer
        },
    );
    if let Some(selection) = &app.selection {
        // A click is not a selection: one highlighted cell after a plain press
        // would read as a stuck cursor.
        if !selection.collapsed() {
            selection.paint(frame.buffer_mut(), tiers.chat);
        }
    }
}

/// The `/context` dock: the row above the footer, the full width of the
/// terminal, where the composer would otherwise be.
///
/// It is a dock rather than a floating box because the bar is the thing worth
/// reading: six stretches of colour across 120 columns tell a reader where the
/// window went faster than the same bar squeezed into the middle.
/// A dock's frame on each axis: the border, then a row (or column) of air.
///
/// Both docks stand in the same slot for the same reason — one row of the frame,
/// one thing asking for it — so they are built the same way: a plain border on
/// all four sides, one row and one column of padding inside it, and no title on
/// the border, because `/context` and "Select Model" are written inside the frame
/// in the accent where the reader is already looking.
///
/// The model panel adds its own one column of gutter inside this padding — the
/// column the chosen row's band starts on — so its words stand two columns in
/// where `/context`'s stand one. Everything else about the two frames is the same
/// arithmetic on the same slot.
const DOCK_FRAME: u16 = 4;

/// A dock's frame, drawn and cleared, and the box left inside it.
///
/// The box is the border's inside less one row at each end and one column at each
/// side, which is what both panels are handed: an inside box shrunk by four on
/// each axis. A dock too narrow or too short for the frame comes back empty, and
/// the caller draws nothing rather than into a row it does not have.
fn dock_frame(frame: &mut Frame, area: Rect) -> Rect {
    frame.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .border_style(Style::default().fg(CYAN.color()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    Rect {
        x: inner.x.saturating_add(1),
        y: inner.y.saturating_add(1),
        width: inner.width.saturating_sub(2),
        height: inner.height.saturating_sub(2),
    }
}

/// The `/context` dock: the row above the footer, the full width of the
/// terminal, where the composer would otherwise be.
///
/// It is a dock rather than a floating box because the bar is the thing worth
/// reading: six stretches of colour across 120 columns tell a reader where the
/// window went faster than the same bar squeezed into the middle.
///
/// The panel owns what is inside — the title, the mark, the bar, the legend and
/// the foot — and this gives it the same frame the model dock wears and nothing
/// else. The foot is the one thing in it that answers a click, so its cells are
/// kept from this frame for the next pointer event.
fn draw_context_dock(frame: &mut Frame, breakdown: &ContextBreakdown, area: Rect, app: &mut App) {
    if area.height < 3 || area.width < 8 {
        app.context_hits.clear();
        return;
    }
    let body = dock_frame(frame, area);
    if body.width == 0 || body.height == 0 {
        app.context_hits.clear();
        return;
    }
    let hovered = app.hovered == Some(Hover::ContextClose);
    frame.render_widget(
        Paragraph::new(context_panel::panel_hovered(
            breakdown,
            body.width,
            body.height,
            hovered,
        ))
        .style(Style::default().bg(Color::Reset)),
        body,
    );
    app.context_hits = context_panel::footer_hits(breakdown, body.width, body.height)
        .into_iter()
        .filter(|hit| hit.act == context_panel::Act::Close)
        .map(|hit| {
            Rect::new(
                body.x.saturating_add(hit.column),
                body.y.saturating_add(hit.row),
                hit.width,
                1,
            )
        })
        .collect();
}

/// The room a dock may take out of a frame `height` tall: everything above the
/// footer and the composer's own row, and never less than a frame and a row.
fn dock_room(height: u16) -> u16 {
    height.saturating_sub(layout::FOOTER_ROWS + 1).max(3)
}

/// How many rows a dock asks for, having been told what its panel draws into the
/// room it would earn.
///
/// Two passes, because the dock is only as tall as what it holds and what it
/// holds depends on how tall it is: the first asks the panel how many rows it
/// would like, the second — in [`draw_model_dock`] and [`draw_skills_dock`] —
/// draws into the room that answer earned. The room is the same one the
/// `/context` dock takes, so neither can push the footer off the screen, and the
/// arithmetic here is the same [`dock_frame`] runs, so the row the panel counted
/// is the row it gets.
fn dock_rows(width: u16, height: u16, wanted: impl Fn(u16, u16) -> usize) -> u16 {
    let room = dock_room(height);
    let inside = width.saturating_sub(DOCK_FRAME);
    let content = room.saturating_sub(DOCK_FRAME);
    (wanted(inside, content) as u16 + DOCK_FRAME).min(room)
}

/// How many rows the `/model` dock asks for, out of a frame `height` tall.
fn model_dock_rows(panel: &model_panel::Panel, width: u16, height: u16) -> u16 {
    dock_rows(width, height, |inside, content| {
        model_panel::lines(&panel.view(), inside, content).len()
    })
}

/// How many rows the `/skills` dock asks for, on the same terms.
fn skills_dock_rows(panel: &skills_panel::Panel, width: u16, height: u16) -> u16 {
    dock_rows(width, height, |inside, content| {
        skills_panel::lines(&panel.view(), inside, content).len()
    })
}

/// The model dock: the row above the footer, the full width of the terminal,
/// where the composer would otherwise be.
///
/// The panel owns what is inside — the title, the list or the form, the note and
/// the keys — and this gives it a thin frame and nothing else: the panel says its
/// own name once, at the top, so the border does not say it again. The rows, the
/// buttons of the foot and the cells of the form all come from the same function
/// that cut the rows to size, so a click can only land where the frame drew.
fn draw_model_dock(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.height < 3 || area.width < 8 {
        app.model_rows.clear();
        app.model_hits.clear();
        return;
    }
    let body = dock_frame(frame, area);
    if body.width == 0 || body.height == 0 {
        app.model_rows.clear();
        app.model_hits.clear();
        return;
    }
    // The pointer's target is an index into the panel's own hit list, which is
    // what lets the panel tint exactly one button and nothing beside it.
    let hovered = match app.hovered {
        Some(Hover::PanelKey(at)) => Some(at as usize),
        _ => None,
    };
    let mut rows: Vec<(u16, model_panel::Hit)> = Vec::new();
    let mut hits: Vec<(Rect, model_panel::Act)> = Vec::new();
    if let Some(panel) = app.models.as_ref() {
        let view = panel.view();
        rows = model_panel::rows_at(&view, body.width, body.height, body.y);
        hits = model_panel::hits(&view, body.width, body.height)
            .into_iter()
            .map(|press| {
                (
                    Rect::new(
                        body.x.saturating_add(press.column),
                        body.y.saturating_add(press.row),
                        press.width,
                        1,
                    ),
                    press.act,
                )
            })
            .collect();
        frame.render_widget(
            Paragraph::new(model_panel::lines_hovered(
                &view,
                body.width,
                body.height,
                hovered,
            ))
            .style(Style::default().bg(Color::Reset)),
            body,
        );
    }
    app.model_rows = rows;
    app.model_hits = hits;
}

/// The skills dock: the row above the footer, the full width of the terminal,
/// where the composer would otherwise be.
///
/// The panel owns what is inside — the count and what it costs, the filter, the
/// rows and their `●`/`○`, the note and the keys — and this gives it the same
/// thin frame the other two docks wear and nothing else, because the panel says
/// its own name once, at the top.
///
/// The foot is the one part a click target cannot carry on its own: its six
/// buttons share a row, and a [`skills_panel::Hit::Foot`] carries only its index.
/// So the row comes from [`skills_panel::hits`] and the columns from
/// [`skills_panel::foot_columns`], read together into one rectangle per button,
/// and the mark's own column is kept for the clicks that skip the choosing press.
fn draw_skills_dock(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.height < 3 || area.width < 8 {
        app.skill_rows.clear();
        app.skills_hits.clear();
        app.skills_mark = None;
        return;
    }
    let body = dock_frame(frame, area);
    if body.width == 0 || body.height == 0 {
        app.skill_rows.clear();
        app.skills_hits.clear();
        app.skills_mark = None;
        return;
    }
    let hovered = match app.hovered {
        Some(Hover::SkillsKey(at)) => Some(at as usize),
        _ => None,
    };
    let mut rows: Vec<(u16, skills_panel::Hit)> = Vec::new();
    let mut hits: Vec<(Rect, skills_panel::Act)> = Vec::new();
    let mut mark = None;
    if let Some(panel) = app.skills.as_ref() {
        let view = panel.view();
        rows = skills_panel::hits(&view, body.width, body.height, body.y);
        let acts = skills_panel::footer_acts(&view);
        let columns = skills_panel::foot_columns(&view, body.width, body.height);
        hits = rows
            .iter()
            .filter_map(|(row, hit)| match hit {
                skills_panel::Hit::Foot(index) => {
                    let at = *index as usize;
                    // The button was drawn, so it has cells; one the frame cut
                    // off whole is not here at all.
                    let (column, width) = *columns.get(at)?;
                    Some((
                        Rect::new(body.x.saturating_add(column), *row, width, 1),
                        *acts.get(at)?,
                    ))
                }
                skills_panel::Hit::Row(_) => None,
            })
            .collect();
        // Only a list with rows has a mark column to press.
        if rows
            .iter()
            .any(|(_, hit)| matches!(hit, skills_panel::Hit::Row(_)))
        {
            mark = Some(body.x.saturating_add(skills_panel::MARK_COLUMN));
        }
        frame.render_widget(
            Paragraph::new(skills_panel::lines_hovered(
                &view,
                body.width,
                body.height,
                hovered,
            ))
            .style(Style::default().bg(Color::Reset)),
            body,
        );
    }
    app.skill_rows = rows;
    app.skills_hits = hits;
    app.skills_mark = mark;
}

/// Put the activity summary at the right end of the status row.
///
/// The row already says on the left what is running; this is the other half of
/// the same sentence. It is dropped whole when it does not fit beside that text,
/// because a number cut in half reads as a different number — and the row is
/// the one place a wrong count would be believed.
fn with_summary(mut lines: Vec<Line<'static>>, summary: &str, width: u16) -> Vec<Line<'static>> {
    let width = width as usize;
    if summary.is_empty() || width == 0 {
        return lines;
    }
    let need = summary.chars().count();
    let used = lines.first().map_or(0, Line::width);
    if used + need + 1 > width {
        return lines;
    }
    let mut first = if lines.is_empty() {
        Line::from(Vec::new())
    } else {
        lines.remove(0)
    };
    first.spans.push(Span::styled(
        " ".repeat(width - used - need),
        Style::default(),
    ));
    first.spans.push(Span::styled(
        summary.to_string(),
        Style::default().fg(NOTE.color()),
    ));
    lines.insert(0, first);
    lines
}

/// A rendered line as plain text: what the copy path adds up.
fn line_text(line: &Line<'static>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// The column and width of the span carrying `needle` on a drawn line, counted
/// in cells from the line's first cell.
///
/// A target is read back from what was painted rather than measured from the
/// state that built it: a status word that grew, a clock that reached three
/// digits or a summary appended at the right end all move the cells a press has
/// to land on, and the line already knows where everything ended up.
fn span_cell(line: &Line<'static>, needle: &str) -> Option<(u16, u16)> {
    let mut column = 0u16;
    for span in &line.spans {
        let width = UnicodeWidthStr::width(span.content.as_ref()) as u16;
        if span.content.as_ref() == needle {
            return Some((column, width));
        }
        column = column.saturating_add(width);
    }
    None
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!(
            "{}…",
            s.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

#[cfg(test)]
mod stream_blocks {
    use super::*;

    fn app() -> App {
        App {
            header: HeaderInfo::default(),
            options: Options::default(),
            entries: Vec::new(),
            input: String::new(),
            busy: false,
            tokens_in: 0,
            tokens_out: 0,
            status: "ready".into(),
            approval: None,
            shark_error_until: None,
            open_block: None,
            top: 0,
            viewport: 10,
            total: 0,
            follow: true,
            folded: std::collections::BTreeSet::new(),
            folded_items: std::collections::BTreeSet::new(),
            durations: std::collections::BTreeMap::new(),
            busy_since: None,
            regions: Regions::default(),
            selection: None,
            headers: Vec::new(),
            chat_area: Rect::default(),
            chat_rows: Vec::new(),
            pressed: None,
            commands: Vec::new(),
            palette: None,
            last_usage: None,
            turn_opened: false,
            sticky: None,
            prompt_rows: Vec::new(),
            sessions_link: None,
            ctx_link: None,
            model_link: None,
            thinking_link: None,
            mode_link: None,
            cancel_link: None,
            queue: queue::Queue::default(),
            queue_hits: Vec::new(),
            cancel_requested: false,
            steer_queued: false,
            models: None,
            model_rows: Vec::new(),
            model_hits: Vec::new(),
            context_hits: Vec::new(),
            skills: None,
            skill_rows: Vec::new(),
            skills_hits: Vec::new(),
            skills_mark: None,
            skill_pending: std::collections::BTreeMap::new(),
            context: None,
            activity: Activity::default(),
            hovered: None,
            pending_line: None,
            page: None,
            page_rows: Vec::new(),
            page_folders: Vec::new(),
            page_folders_area: Rect::default(),
            page_list: Rect::default(),
            page_preview: Rect::default(),
            page_preview_text: Rect::default(),
            requests: None,
            preview_asked: None,
        }
    }

    /// A test terminal and the screen it last drew, so assertions read the
    /// frame back instead of the model that produced it.
    fn drawn(a: &mut App, width: u16, height: u16) -> Vec<String> {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                .expect("test terminal");
        terminal
            .draw(|frame| draw_app(frame, a, 1.0))
            .expect("draw");
        screen(&terminal)
    }

    /// The composer's two rules.
    ///
    /// It used to announce itself with rounded corners; it is two thin rules
    /// now. The bottom one closes the slot, and the text rows climb from it by
    /// their marker or their hanging indent — which also finds a composer
    /// scrolled so far that its marker row is off screen.
    fn composer_rules(rows: &[String]) -> (usize, usize) {
        let bottom = rows
            .iter()
            .rposition(|row| !row.is_empty() && row.chars().all(|cell| cell == '─'))
            .expect("the composer's bottom rule is on screen");
        let mut top = bottom;
        while top > 0 {
            let above = &rows[top - 1];
            // A text row is the marker, the hanging indent, or nothing at all:
            // the caret row of an empty prompt trims to nothing.
            let text = above.is_empty()
                || above.starts_with("  ")
                || above.starts_with("❯")
                || above.starts_with('/');
            if !text {
                break;
            }
            top -= 1;
        }
        (top - 1, bottom)
    }

    /// The banner is the transcript's first item, so it scrolls away with it
    /// instead of holding rows of the frame for the whole session.
    #[test]
    fn the_banner_scrolls_with_the_transcript() {
        let mut a = app();
        a.header.version = "0.2.2".into();
        let rows = drawn(&mut a, 80, 24);
        // One row of air in front of the art, so the shark does not start on the
        // frame's own top edge.
        assert_eq!(rows[0], "", "the banner opens with a blank row");
        assert!(
            rows[1].contains("AIVORA CODE v0.2.2"),
            "the page opens with the banner: {rows:?}"
        );

        // A long page pushes it off the top, and the tail is what is on screen.
        for line in 0..40 {
            a.push_streamed(OpenBlock::Assistant, &format!("dòng {line}\n"));
        }
        let rows = drawn(&mut a, 80, 24);
        assert!(
            rows.iter().all(|row| !row.contains("AIVORA CODE")),
            "the banner scrolled away: {rows:?}"
        );
        assert!(rows.iter().any(|row| row.contains("dòng 39")), "{rows:?}");

        // Home brings it back, because it is page content, not chrome: the row of
        // air first, then the title.
        a.scroll_to_top();
        let rows = drawn(&mut a, 80, 24);
        assert_eq!(
            rows[0].trim_matches([' ', '▐']),
            "",
            "the banner opens with a blank row: {:?}",
            rows[0]
        );
        assert!(rows[1].contains("AIVORA CODE"), "{rows:?}");
    }

    /// The loading row: what runs, for how long, and how to stop it — then
    /// nothing at all once the turn is over.
    #[test]
    fn the_loading_row_speaks_only_while_a_turn_runs() {
        let mut a = app();
        a.header.model = "agnes-3.0-flash".into();
        a.status = "working".into();
        a.busy = true;
        a.busy_since = Some(Instant::now());
        let rows = drawn(&mut a, 80, 24);
        let (composer_top, _) = composer_rules(&rows);
        // The status sits directly above the box, and the row of air is above the
        // status: the gap separates the page from the line, not the line from the
        // box it belongs to.
        let loading = &rows[composer_top - 1];
        assert!(loading.contains("working"), "{loading:?}");
        assert_eq!(rows[composer_top - 2], "", "the row of air above it");
        assert!(loading.contains("Ctrl+C huỷ"), "{loading:?}");
        assert!(loading.contains('s'), "the clock is running: {loading:?}");

        // Idle: the row is still there, but nothing is painted on it.
        a.busy = false;
        a.busy_since = None;
        a.status = "ready".into();
        let rows = drawn(&mut a, 80, 24);
        let (composer_top, _) = composer_rules(&rows);
        assert_eq!(
            rows[composer_top - 1].trim(),
            "",
            "an idle app says nothing above the box"
        );
    }

    /// The composer's border is clean: the working directory and the branch
    /// moved to the footer, and the box holds the prompt and nothing else.
    #[test]
    fn the_composer_border_carries_no_title() {
        let mut a = app();
        a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
        a.header.worktree = "wt-1".into();
        a.header.branch = "main".into();
        let rows = drawn(&mut a, 80, 24);
        let (top, _) = composer_rules(&rows);
        for noise in ["aivora-code", "nhánh", "worktree", "chưa có PR"] {
            assert!(
                !rows[top].contains(noise),
                "{noise} is back on the border: {:?}",
                rows[top]
            );
        }
        // The same information is one line below it, in the footer.
        let footer = rows.last().expect("a footer");
        assert!(footer.contains("Project/aivora-code"), "{footer:?}");
        assert!(footer.contains("nhánh main"), "{footer:?}");
    }

    /// The composer grows with the prompt, stops at its share of the frame,
    /// and always leaves the transcript a row.
    #[test]
    fn the_composer_grows_and_stops_at_its_cap() {
        let mut a = app();
        a.input = "một\nhai\nba".into();
        let rows = drawn(&mut a, 80, 24);
        let (top, bottom) = composer_rules(&rows);
        assert_eq!(bottom - top + 1, 5, "three lines of text and two rules");

        a.input = "dòng\n".repeat(40);
        let rows = drawn(&mut a, 80, 24);
        let (top, bottom) = composer_rules(&rows);
        // 40% of 24 rows is 9 text rows, plus the two rule rows.
        assert_eq!(bottom - top + 1, 9 + 2, "clamped to its share");
        assert!(top >= 1, "the transcript still has the rows above it");
    }

    /// The state that used to crowd the footer now sits on the top edge of the
    /// box the reader types into, which leaves the footer for where you are and
    /// how full the model's window is.
    #[test]
    fn the_footer_carries_places_and_the_composer_carries_state() {
        let mut a = app();
        a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
        a.header.branch = "main".into();
        a.header.model = "agnes-3.0-flash".into();
        a.header.mode = "ask".into();
        a.tokens_in = 900;
        a.tokens_out = 300;

        let rows = drawn(&mut a, 100, 24);
        let footer = rows.last().expect("a footer").clone();
        assert!(footer.starts_with("← sessions"), "{footer:?}");
        assert!(footer.contains("Project/aivora-code"), "{footer:?}");
        assert!(footer.contains("nhánh main"), "{footer:?}");
        for moved in [
            "agnes-3.0-flash",
            "mode ask",
            "tokens",
            "s1797581500622-21292",
        ] {
            assert!(
                !footer.contains(moved),
                "{moved} is still in the footer: {footer:?}"
            );
        }
        // Keys belong in /help; a footer that lists them is a manual.
        for gone in ["PgUp", "Ctrl+E", "kéo chuột", "q/Esc"] {
            assert!(!footer.contains(gone), "{gone} still in {footer:?}");
        }

        // The model and the mode are on the border of the composer.
        let (top, _) = composer_rules(&rows);
        assert!(rows[top].contains("agnes-3.0-flash"), "{:?}", rows[top]);
        assert!(rows[top].contains("ask"), "{:?}", rows[top]);
    }

    /// The frame side of the mouse work: an active drag is painted over the
    /// finished page, and a plain click paints nothing.
    #[test]
    fn an_active_selection_is_painted_over_the_page() {
        let mut a = app();
        a.push_streamed(OpenBlock::Assistant, "chọn dòng này");
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).unwrap();

        let mut selection = Selection::new(0, 1);
        selection.extend(20, 1);
        a.selection = Some(selection);
        terminal
            .draw(|frame| draw_app(frame, &mut a, 1.0))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        for x in 0..=20u16 {
            assert_eq!(
                buffer[(x, 1)].bg,
                SELECT_BG.color(),
                "column {x} carries the highlight"
            );
        }
        assert_ne!(buffer[(30, 1)].bg, SELECT_BG.color(), "the row ends");

        // A click is not a selection, so it paints nothing at all.
        a.selection = Some(Selection::new(4, 1));
        terminal
            .draw(|frame| draw_app(frame, &mut a, 1.0))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        assert_ne!(
            buffer[(4, 1)].bg,
            SELECT_BG.color(),
            "a click is not a drag"
        );
    }

    /// A frame smaller than the chrome still draws: the tiers squeeze rather
    /// than panic, which is what a resized terminal does on the way down.
    #[test]
    fn a_tiny_frame_still_draws() {
        let mut a = app();
        a.input = "một hai ba".into();
        for (width, height) in [(1u16, 1u16), (4, 3), (10, 6), (30, 8)] {
            let rows = drawn(&mut a, width, height);
            assert_eq!(rows.len(), height as usize, "{width}x{height}");
        }
    }

    /// The approval question takes the composer's slot at the composer's
    /// width, instead of covering the page it is asking about.
    #[test]
    fn the_approval_panel_sits_in_the_composer_slot() {
        let mut a = app();
        a.push_streamed(OpenBlock::Assistant, "đang chờ duyệt");
        let (reply, _pending) = std::sync::mpsc::channel();
        a.approval = Some((
            "bash".into(),
            r#"{"command":"rm -rf build"}"#.into(),
            reply,
            1,
        ));

        let rows = drawn(&mut a, 80, 24);
        let title = rows
            .iter()
            .position(|row| row.contains("Agent hỏi cậu"))
            .expect("the question is on screen");
        assert!(
            rows[title].contains('╭'),
            "in a bordered slot: {:?}",
            rows[title]
        );
        assert!(rows[title + 1].contains("bash"), "{rows:?}");
        // The choices are the ones the keys answer, with the current one
        // highlighted.
        let options: Vec<&String> = rows
            .iter()
            .filter(|row| row.contains("[1]") || row.contains("[2]") || row.contains("[3]"))
            .collect();
        assert_eq!(options.len(), 3, "{rows:?}");
        assert!(rows.iter().any(|row| row.contains("[2] Cho phép luôn")));
        // The key hint is on the panel too: it is the last line, so the slot
        // has to be tall enough not to clip it.
        assert!(
            rows.iter().any(|row| row.contains("Esc từ chối")),
            "{rows:?}"
        );
        // The transcript above it is untouched: the page is not covered.
        assert!(
            rows.iter().any(|row| row.contains("đang chờ duyệt")),
            "{rows:?}"
        );
        // And the slot is as wide as the composer would have been.
        assert_eq!(rows[title].chars().count(), 80);
    }

    fn screen(terminal: &ratatui::Terminal<ratatui::backend::TestBackend>) -> Vec<String> {
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                let row: String = (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect();
                row.trim_end().to_string()
            })
            .collect()
    }

    fn flat(line: &Line<'static>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    fn text(app: &App, width: usize) -> Vec<String> {
        // The solid half of the pulse: a settled page never shows it, but a
        // test that sets busi
        app.transcript(width, transcript::PULSE_SOLID)
            .lines
            .iter()
            .map(flat)
            .collect()
    }

    /// A streamed reply arrives one fragment at a time; it is one message.
    #[test]
    fn streamed_deltas_stay_in_one_block() {
        let mut app = app();
        for delta in ["Hel", "lo", " there"] {
            app.push_streamed(OpenBlock::Assistant, delta);
        }
        assert_eq!(app.entries.len(), 1, "one entry, not one per delta");
        assert_eq!(text(&app, 80)[0], "Hello there", "the reply has no marker");
    }

    /// Reasoning streams the same way, and switching to the reply starts a
    /// new block with a blank line between them.
    #[test]
    fn streamed_thought_stays_in_one_block() {
        let mut app = app();
        for delta in ["Let me ", "not run ", "tools"] {
            app.push_streamed(OpenBlock::Thought, delta);
        }
        app.push_streamed(OpenBlock::Assistant, "done");
        // A turn arrives folded; a reader opens it, and so does the test.
        app.toggle_all_groups();
        let lines = text(&app, 80);
        // One item is the block: no summary line repeating "Suy nghĩ".
        assert_eq!(lines[0], "▾ Suy nghĩ");
        assert_eq!(lines[1], "└ Let me not run tools");
        assert_eq!(lines[2], "", "a reply gets a gap before it");
        assert_eq!(lines[3], "done");
    }

    /// The complaint this exists for: a turn with one item must open when it is
    /// clicked. The row is the block, so one click has to be enough.
    #[test]
    fn a_click_opens_a_single_item_turn() {
        let mut app = app();
        app.push_entry(Entry::user("hi bạn"));
        app.push_entry(Entry::Thought("The user said hi.".into()));

        let rows = drawn(&mut app, 80, 24);
        let row = rows
            .iter()
            .position(|line| line.contains("Suy nghĩ"))
            .expect("the row is on screen") as u16;
        assert!(
            rows.iter().all(|line| !line.contains("The user said hi.")),
            "it arrives closed: {rows:?}"
        );

        app.press(4, row);
        app.release(4, row);
        let rows = drawn(&mut app, 80, 24);
        assert!(
            rows.iter().any(|line| line.contains("The user said hi.")),
            "one click opens it: {rows:?}"
        );
    }

    /// A block's rows are the rows it is drawn on, even after blank lines are
    /// dropped, so a click lands on the block the reader pointed at.
    #[test]
    fn block_rows_point_at_the_rows_they_are_drawn_on() {
        let mut app = app();
        app.push_entry(Entry::user("quét"));
        app.push_streamed(OpenBlock::Assistant, "để xem\n\n");
        app.push_entry(Entry::Thought("cần ls".into()));
        app.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "ls".into(),
            result: Some(ToolResult {
                ok: true,
                text: "src".into(),
            }),
        });

        let rendered = app.transcript(80, transcript::PULSE_SOLID);
        let rows: Vec<String> = rendered.lines.iter().map(flat).collect();
        assert!(!rendered.headers.is_empty());
        for block in &rendered.headers {
            assert!(block.last < rows.len(), "{block:?} past the page");
            assert!(block.first <= block.last, "{block:?} is inverted");
            let head = &rows[block.first];
            assert!(
                head.contains("Suy nghĩ") || head.contains("bash") || head.contains("Đã chạy"),
                "block {block:?} starts on {head:?}"
            );
        }
    }

    /// While a turn runs the composer's text is steering: handing it over must
    /// not open a second prompt block, and must not restart the turn's clock.
    #[test]
    fn submitting_during_a_turn_steers_without_restarting_it() {
        let mut app = app();
        app.busy = true;
        app.busy_since = Some(Instant::now());
        let started = app.busy_since;
        app.input = "  thêm điều này  ".into();

        assert_eq!(app.submit().as_deref(), Some("thêm điều này"));
        assert!(app.input.is_empty(), "the composer is cleared");
        assert_eq!(
            app.busy_since, started,
            "the running turn keeps its own clock"
        );
        assert!(app.entries.is_empty(), "no prompt block is opened here");

        // Idle: the same call starts the turn.
        app.busy = false;
        app.busy_since = None;
        app.input = "một lượt mới".into();
        assert_eq!(app.submit().as_deref(), Some("một lượt mới"));
        assert!(app.busy, "a new turn marks the app busy");
        assert!(app.busy_since.is_some());
    }

    /// The rendered rows with their styles, for the tests that care about how a
    /// run of text is drawn and not only about its characters.
    fn styled_rows(app: &App, width: usize) -> Vec<Vec<(String, ratatui::style::Style)>> {
        app.transcript(width, transcript::PULSE_SOLID)
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| (span.content.to_string(), span.style))
                    .collect()
            })
            .collect()
    }

    /// A list item is markdown like any paragraph: its bullets carry bold and
    /// inline code, and neither delimiter may reach the screen.
    #[test]
    fn a_bullet_list_renders_the_markdown_inside_it() {
        let mut app = app();
        app.push_entry(Entry::Assistant(
            "- **Chạy `bash`** để xem\n* dùng `read` cho file\n1. bước **một**".into(),
        ));

        let lines = text(&app, 80);

        assert_eq!(lines[0], "• Chạy bash để xem");
        assert_eq!(lines[1], "• dùng read cho file");
        assert_eq!(lines[2], "1. bước một");
        for line in &lines {
            assert!(!line.contains("**"), "no raw bold marker: {line:?}");
            assert!(!line.contains('`'), "no raw backtick: {line:?}");
        }
    }

    /// Inline code is a colour on the text, never a box: the page sits on a
    /// wallpaper often enough that a highlight block reads as a hole in it.
    #[test]
    fn inline_code_colours_the_text_and_leaves_the_background_alone() {
        let mut app = app();
        app.push_entry(Entry::Assistant("gọi `bash` là chạy".into()));

        let rows = styled_rows(&app, 80);
        let code = rows[0]
            .iter()
            .find(|(text, _)| text == "bash")
            .expect("the code run is on the page");

        assert_eq!(code.1.fg, Some(crate::CYAN.color()));
        assert_eq!(code.1.bg, None, "inline code must not paint a background");
    }

    /// A bold run that crosses the wrap stays bold on both lines: the styles are
    /// parsed first and each character carries its own through the wrap.
    #[test]
    fn a_long_bold_run_stays_bold_across_the_wrap() {
        let mut app = app();
        let bold = format!("**{}**", "đậm ".repeat(12));
        app.push_entry(Entry::Assistant(bold));

        let rows = styled_rows(&app, 40);

        assert!(rows.len() > 1, "the run wrapped: {rows:?}");
        for row in &rows {
            let joined: String = row.iter().map(|(text, _)| text.as_str()).collect();
            assert!(!joined.contains("**"), "no raw marker: {joined:?}");
            for (text, style) in row {
                if text.trim().is_empty() {
                    continue;
                }
                assert!(
                    style.add_modifier.contains(Modifier::BOLD),
                    "{text:?} lost its weight in {joined:?}"
                );
            }
        }
    }

    /// Opening a reasoning block shows all of it — no tail truncation, and no
    /// closing corner left dangling on an empty row.
    #[test]
    fn an_opened_thought_shows_every_line() {
        let mut app = app();
        let body = (0..25)
            .map(|index| format!("dòng {index}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n\n";
        app.push_entry(Entry::Thought(body));
        // The reader opened it.
        app.folded_items.clear();

        let lines = text(&app, 80);

        assert_eq!(lines[0], "▾ Suy nghĩ");
        for index in 0..25 {
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains(&format!("dòng {index}"))),
                "line {index} is missing: {lines:?}"
            );
        }
        assert!(
            !lines.iter().any(|line| line.contains("… (+")),
            "nothing is cut: {lines:?}"
        );
        assert_eq!(
            lines.last().unwrap(),
            "└ dòng 24",
            "the corner sits on the last line of text: {lines:?}"
        );
    }

    /// An open turn hangs its items from one bar, and its summary carries how
    /// long the turn took.
    #[test]
    fn an_open_group_draws_a_bar_and_its_duration() {
        let mut app = app();
        app.push_entry(Entry::user("quét"));
        app.push_entry(Entry::Thought("nghĩ".into()));
        app.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "ls".into(),
            result: Some(ToolResult {
                ok: true,
                text: "src\n\n".into(),
            }),
        });
        app.durations.insert(1, std::time::Duration::from_secs(72));
        // A turn arrives folded; this test is about the opened one.
        open_turn(&mut app);

        let lines = text(&app, 80);

        assert!(
            lines
                .iter()
                .any(|line| line == "▾ Đã chạy 1 lệnh, đã suy nghĩ · 1m 12s"),
            "{lines:?}"
        );
        assert!(lines.iter().any(|line| line == "│ ▸ Suy nghĩ"), "{lines:?}");
        assert!(
            lines.iter().any(|line| line == "└ ▸ bash ls"),
            "the last item closes the bar: {lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.trim_end() == "│ └"),
            "no corner on an empty row: {lines:?}"
        );
    }

    /// A turn that did one thing is one block, and folding it leaves one line.
    #[test]
    fn a_single_item_folds_to_its_own_line() {
        let mut app = app();
        app.push_entry(Entry::Thought("The user said hi.".into()));
        app.push_streamed(OpenBlock::Assistant, "chào bạn");

        // One item is the whole block, and it arrives folded: one line, and
        // the answer under it.
        let lines = text(&app, 80);
        assert_eq!(lines[0], "▸ Suy nghĩ", "{lines:?}");
        assert!(lines.iter().any(|line| line == "chào bạn"), "{lines:?}");

        // Opening it brings the reasoning back, one column deep.
        app.folded_items.clear();
        let lines = text(&app, 80);
        assert_eq!(lines[0], "▾ Suy nghĩ", "{lines:?}");
        assert_eq!(lines[1], "└ The user said hi.", "{lines:?}");
    }

    /// A tool call in the middle ends the run of text.
    #[test]
    fn a_tool_call_opens_a_new_block() {
        let mut app = app();
        app.push_streamed(OpenBlock::Assistant, "first");
        app.push_entry(Entry::Tool {
            name: "read".into(),
            detail: "a.txt".into(),
            result: None,
        });
        app.push_streamed(OpenBlock::Assistant, "second");
        assert_eq!(app.entries.len(), 3);
        // The turn arrives folded; open it the way a reader would.
        app.toggle_all_groups();
        let lines = text(&app, 80);
        assert!(
            lines.iter().any(|line| line == "▾ read a.txt"),
            "one call is the block itself: {lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.contains("Đã chạy")),
            "no summary wrapper for a single call: {lines:?}"
        );
        assert_eq!(lines.last().unwrap(), "second");
    }

    /// Tool arguments are summarized: the command, not a JSON dump.
    #[test]
    fn tool_arguments_are_summarized() {
        assert_eq!(
            transcript::compact_args("bash", r#"{"command":"ls -la","timeoutMs":1000}"#),
            "ls -la"
        );
        assert_eq!(transcript::compact_args("ls", r#"{"path":"."}"#), ".");
        assert_eq!(
            transcript::compact_args("glob", r#"{"pattern":"**/Cargo.toml"}"#),
            "**/Cargo.toml"
        );
        assert_eq!(
            transcript::compact_args("grep", r#"{"pattern":"fn main","path":"src"}"#),
            "fn main"
        );
        // A multi-line command stays on one line.
        assert_eq!(
            transcript::compact_args("bash", r#"{"command":"echo a\n echo b"}"#),
            "echo a echo b"
        );
    }

    /// The tools were renamed, and a session stored before the rename still
    /// holds the old names: both spellings have to show the argument a reader
    /// cares about, not the raw JSON for one and the command for the other.
    #[test]
    fn a_renamed_tool_shows_the_same_argument_under_either_name() {
        // shell / bash: the command.
        assert_eq!(
            transcript::compact_args("shell", r#"{"command":"git status"}"#),
            "git status"
        );
        assert_eq!(
            transcript::compact_args("bash", r#"{"command":"git status"}"#),
            "git status"
        );
        // search_text / grep and find_files / glob: the pattern.
        assert_eq!(
            transcript::compact_args("search_text", r#"{"pattern":"fn main","path":"src"}"#),
            "fn main"
        );
        assert_eq!(
            transcript::compact_args("grep", r#"{"pattern":"fn main","path":"src"}"#),
            "fn main"
        );
        assert_eq!(
            transcript::compact_args("find_files", r#"{"pattern":"**/Cargo.toml"}"#),
            "**/Cargo.toml"
        );
        assert_eq!(
            transcript::compact_args("glob", r#"{"pattern":"**/Cargo.toml"}"#),
            "**/Cargo.toml"
        );
    }

    /// Every tool that names a file first — the new reads and the old names —
    /// shows its path.
    #[test]
    fn the_read_tools_show_the_path_they_were_given() {
        for name in [
            "read_file",
            "write_file",
            "edit_file",
            "list_dir",
            "read_lines",
            "read_start",
            "read_end",
            "read_numbered",
            "count_file",
            "list_symbols",
            "read",
            "write",
            "edit",
            "ls",
            "file_info",
            "query_json",
            "process_fields",
            "convert_encoding",
            "sort_lines",
            "unique_lines",
            "select_columns",
            "translate_chars",
            "hash_file",
            "dir_size",
            "make_dir",
            "delete_path",
            "stamp_path",
            "path_file_name",
            "path_dir_name",
            "resolve_path",
        ] {
            assert_eq!(
                transcript::compact_args(name, r#"{"path":"src/main.rs"}"#),
                "src/main.rs",
                "{name} must show its path"
            );
        }
    }

    /// The tools the harness gained after the page was written: a job tool
    /// names a job, a program lookup names a program, and the tools that take
    /// two paths name the side the reader is asking about.
    #[test]
    fn the_job_and_program_tools_show_the_name_they_were_given() {
        assert_eq!(
            transcript::compact_args("job_output", r#"{"id":"job-1","sinceByte":0}"#),
            "job-1"
        );
        assert_eq!(
            transcript::compact_args("job_stop", r#"{"id":"job-2"}"#),
            "job-2"
        );
        assert_eq!(
            transcript::compact_args("find_program", r#"{"name":"cargo"}"#),
            "cargo"
        );
        assert_eq!(
            transcript::compact_args("compare_files", r#"{"left":"a.txt","right":"b.txt"}"#),
            "a.txt"
        );
        assert_eq!(
            transcript::compact_args("copy_path", r#"{"from":"src","to":"dst","recursive":true}"#),
            "src"
        );
        assert_eq!(
            transcript::compact_args("move_path", r#"{"from":"src","to":"dst"}"#),
            "src"
        );
        // A list of paths shows the first one, not the whole array.
        assert_eq!(
            transcript::compact_args("write_many_files", r#"{"paths":["one.rs","two.rs"]}"#),
            "one.rs"
        );
        // A call with nothing to show stays empty rather than showing braces.
        assert_eq!(transcript::compact_args("job_list", "{}"), "");
    }

    /// Opening an output shows all of it: no line cap, no hidden count, and the
    /// corner on the last line that has text.
    #[test]
    fn an_opened_output_is_shown_whole() {
        let mut app = app();
        app.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "seq 1 5".into(),
            result: Some(ToolResult {
                ok: true,
                text: "one\ntwo\nthree\nfour\nfive".into(),
            }),
        });
        app.folded_items.clear();
        let lines = text(&app, 60);
        assert_eq!(
            lines,
            vec![
                "▾ bash seq 1 5",
                "│ one",
                "│ two",
                "│ three",
                "│ four",
                "└ five",
            ],
            "every line of the output is on the page"
        );
        assert!(
            !lines.iter().any(|line| line.contains("… (+")),
            "nothing is summarised away: {lines:?}"
        );
        for line in &lines {
            assert!(line.chars().count() <= 60, "{line:?}");
        }
    }

    /// A failure gets one line of its own: a folded group must not hide why
    /// something did not work.
    #[test]
    fn a_failed_call_keeps_its_reason() {
        let mut app = app();
        app.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "ls /nope".into(),
            result: Some(ToolResult {
                ok: false,
                text: "No such file or directory
second line"
                    .into(),
            }),
        });
        app.toggle_all_groups();
        let lines = text(&app, 60);
        assert_eq!(
            lines,
            vec![
                "▾ bash ls /nope",
                "│ ✗ No such file or directory",
                "└ second line",
            ],
            "the reason sits under the call that failed"
        );
    }

    /// Folding is the reader's choice, and a closed group still says what ran.
    #[test]
    fn a_group_folds_to_one_line() {
        let mut app = app();
        app.push_entry(Entry::Thought("thinking".into()));
        app.push_entry(Entry::Tool {
            name: "read".into(),
            detail: "a.txt".into(),
            result: Some(ToolResult {
                ok: true,
                text: "contents".into(),
            }),
        });

        // A finished turn arrives as one line: the turn is closed, and so is
        // everything in it.
        assert_eq!(
            text(&app, 80),
            vec!["▸ Đã chạy 1 lệnh, đã suy nghĩ"],
            "closed: what it did is one line"
        );

        // Opened, one line per item, each still folded.
        open_turn(&mut app);
        assert_eq!(
            text(&app, 80),
            vec![
                "▾ Đã chạy 1 lệnh, đã suy nghĩ",
                "│ ▸ Suy nghĩ",
                "└ ▸ read a.txt",
            ]
        );

        // Folding one item hides its rows and leaves the turn open.
        app.headers = vec![(
            1,
            1,
            transcript::Header {
                key: 0,
                group: false,
            },
        )];
        app.toggle_header_at(1);
        assert!(!app.folded_items.contains(&0), "the clicked item opened");
        assert!(app.folded_items.contains(&1), "the other stayed closed");
        assert!(app.folded.is_empty(), "the turn is still open");

        // Closing the turn leaves the one summary line.
        app.fold_all_groups();
        assert_eq!(
            text(&app, 80),
            vec!["▸ Đã chạy 1 lệnh, đã suy nghĩ"],
            "folded: one summary line"
        );

        // Ctrl+E opens everything again.
        app.toggle_all_groups();
        assert!(app.folded.is_empty());
        assert_eq!(text(&app, 80).len(), 5, "both items opened");
    }

    /// While a turn runs, its block carries a square — Vibe's "this is
    /// happening now" — and it stays one line. Once it settles, the square
    /// turns into the handle a click acts on.
    #[test]
    fn a_running_turn_pulses_its_block() {
        let mut app = app();
        app.push_entry(Entry::user("quét dự án"));
        app.push_entry(Entry::Thought("đang nghĩ".into()));
        app.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "ls".into(),
            result: None,
        });
        app.busy = true;

        // While the turn runs its own line wears the pulse, and nothing hangs
        // off it: the reading stays one line until asked.
        let lines = text(&app, 80);
        assert!(
            lines
                .iter()
                .any(|line| line == "■ Đã chạy 1 lệnh, đã suy nghĩ"),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.starts_with("│ ") || line.starts_with("└ ")),
            "a closed turn draws no child row: {lines:?}"
        );

        // The turn settles: the pulse becomes a fold handle, and the turn is
        // still that one line.
        app.busy = false;
        let lines = text(&app, 80);
        assert!(
            lines
                .iter()
                .any(|line| line == "▸ Đã chạy 1 lệnh, đã suy nghĩ"),
            "{lines:?}"
        );

        // Opened, each item wears the marker its own state earns.
        open_turn(&mut app);
        let lines = text(&app, 80);
        assert!(
            lines
                .iter()
                .any(|line| line == "▾ Đã chạy 1 lệnh, đã suy nghĩ"),
            "{lines:?}"
        );
        assert!(lines.iter().any(|line| line == "│ ▸ Suy nghĩ"), "{lines:?}");
        assert!(
            lines.iter().any(|line| line == "└ ▪ bash ls"),
            "a call with nothing to open says so, and closes the run: {lines:?}"
        );
    }

    /// The whole path the event loop takes: entries arrive, a frame is drawn,
    /// a click folds a block, the wheel scrolls, Ctrl+E opens everything. The
    /// frame is read back from the buffer, not asserted on the model.
    #[test]
    fn a_turn_draws_and_answers_the_mouse_and_the_keys() {
        let mut app = app();
        app.header.model = "agnes-3.0-flash".into();
        app.header.mode = "ask".into();

        app.push_entry(Entry::user("quét dự án"));
        app.push_streamed(OpenBlock::Thought, "Cần xem cấu trúc trước.");
        app.push_entry(Entry::Tool {
            name: "ls".into(),
            detail: ".".into(),
            result: Some(ToolResult {
                ok: true,
                text: "crates\nsrc".into(),
            }),
        });
        app.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "ls /nope".into(),
            result: Some(ToolResult {
                ok: false,
                text: "No such file or directory".into(),
            }),
        });
        app.push_streamed(OpenBlock::Assistant, "Xong.");

        // Tall enough that the whole turn is on screen: the transcript gets
        // the height minus the header, the input box and the footer.
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
        let mut draw = |app: &mut App| {
            terminal
                .draw(|frame| draw_app(frame, app, 1.0))
                .expect("draw");
            screen(&terminal)
        };

        // 1. A settled turn is one line: what it did, then the answer. Nothing
        //    is dumped on screen unasked.
        let rows = draw(&mut app);
        let joined = rows.join("\n");
        assert!(joined.contains("> quét dự án"), "{joined}");
        assert!(joined.contains("▸ Đã chạy 2 lệnh, đã suy nghĩ"), "{joined}");
        assert!(!joined.contains("│ ▸ ls ."), "folded: {joined}");
        assert!(joined.contains("Xong."), "{joined}");

        // 2. A click on the summary opens the turn: one line per item, each
        //    still folded.
        let row = rows
            .iter()
            .position(|line| line.contains("▸ Đã chạy 2 lệnh"))
            .expect("the summary is on screen") as u16;
        app.press(4, row);
        app.release(4, row);
        let rows = draw(&mut app);
        let joined = rows.join("\n");
        assert!(joined.contains("▾ Đã chạy 2 lệnh, đã suy nghĩ"), "{joined}");
        assert!(joined.contains("│ ▸ Suy nghĩ"), "{joined}");
        assert!(joined.contains("│ ▸ ls ."), "{joined}");
        assert!(joined.contains("└ ▸ bash ls /nope"), "{joined}");
        assert!(!joined.contains("│ crates"), "items stay folded: {joined}");

        // 3. A click on an item opens only that item's body.
        let row = rows
            .iter()
            .position(|line| line.contains("▸ ls ."))
            .expect("the item is on screen") as u16;
        app.press(4, row);
        app.release(4, row);
        let rows = draw(&mut app);
        let joined = rows.join("\n");
        assert!(joined.contains("│ ▾ ls ."), "{joined}");
        assert!(joined.contains("│ │ crates"), "{joined}");
        assert!(joined.contains("│ └ src"), "{joined}");
        assert!(
            joined.contains("└ ▸ bash ls /nope"),
            "the sibling stayed closed"
        );

        // 4. A click on the summary closes the turn again: one line, the items
        //    gone, the answer kept.
        let row = rows
            .iter()
            .position(|line| line.contains("▾ Đã chạy 2 lệnh"))
            .expect("the turn header is on screen") as u16;
        app.press(4, row);
        app.release(4, row);
        let joined = draw(&mut app).join("\n");
        assert!(joined.contains("▸ Đã chạy 2 lệnh"), "{joined}");
        assert!(!joined.contains("│ ▸ ls ."), "the items are gone: {joined}");
        assert!(joined.contains("Xong."), "the answer stays: {joined}");

        // 5. Ctrl+E opens everything, and again closes it all.
        app.toggle_all_groups();
        let joined = draw(&mut app).join("\n");
        assert!(joined.contains("│ ▾ ls ."), "{joined}");
        app.toggle_all_groups();
        let joined = draw(&mut app).join("\n");
        assert!(!joined.contains("│ ▾ ls ."), "closed: {joined}");

        // 6. The wheel scrolls: the page has to overflow first.
        for line in 0..40 {
            app.push_streamed(OpenBlock::Assistant, &format!("dòng {line}\n"));
        }
        draw(&mut app);
        let bottom = app.top;
        assert!(bottom > 0, "the transcript overflows");
        app.scroll_by(3);
        assert_eq!(app.top, bottom - 3, "one notch up is three lines");
        assert!(!app.follow, "scrolling away from the tail holds the view");
        app.scroll_to_end();
        assert_eq!(app.top, bottom, "End returns to the tail");
        assert!(app.follow);
    }

    /// A drag inside the transcript is a selection clamped to it; a press
    /// outside is not a selection at all.
    #[test]
    fn a_drag_over_the_chat_becomes_a_selection_inside_it() {
        let mut a = app();
        a.chat_area = Rect::new(0, 5, 40, 10);
        a.regions.clear();
        a.regions.register(a.chat_area, Target::Chat);

        a.press(4, 7);
        assert!(a.selection.is_some(), "the press starts a selection");
        a.drag_to(30, 90);
        let selection = a.selection.expect("still selecting");
        assert_eq!(selection.bounds().1, (30, 14), "clamped to the last row");
        assert!(!selection.collapsed());

        // Nothing was drawn on those rows, so the release has nothing to copy.
        a.chat_rows = Vec::new();
        a.release(30, 14);
        assert!(a.selection.is_none(), "the selection is spent");
        assert_eq!(a.status, "ready", "no copy message");

        // Outside the transcript, a press is not a selection.
        a.press(4, 2);
        assert!(a.selection.is_none());
    }

    /// A click on a block header folds it, and a drag past it does not: the
    /// wheel and the click belong to the app, text selection to Shift+drag.
    #[test]
    fn a_click_on_a_header_folds_that_block() {
        let mut app = app();
        app.push_entry(Entry::Thought("thinking".into()));
        // This test is about where a click lands, so start from open.
        app.folded.clear();
        app.headers = vec![
            (
                6,
                10,
                transcript::Header {
                    key: 0,
                    group: true,
                },
            ),
            (
                9,
                9,
                transcript::Header {
                    key: 1,
                    group: false,
                },
            ),
        ];
        app.press(4, 7);
        app.release(4, 7);
        assert!(
            app.folded.contains(&0),
            "a click inside the turn folds the turn"
        );
        app.press(4, 9);
        app.release(4, 9);
        assert!(
            app.folded_items.contains(&1),
            "an item folds on its own set"
        );
        app.press(4, 9);
        app.release(4, 9);
        assert!(!app.folded_items.contains(&1), "clicking again opened it");
        // A release on another row is a drag, not a click.
        app.press(4, 7);
        app.release(4, 9);
        assert!(app.folded.contains(&0), "the drag left the block alone");
    }

    /// The sketch the tree was asked for, line for line.
    #[test]
    fn the_turn_tree_matches_the_sketch() {
        let mut app = app();
        app.push_entry(Entry::Thought(
            "File hello.txt đang chứa hello old, cần sửa thành hello new rồi kiểm tra lại.".into(),
        ));
        app.push_entry(Entry::Tool {
            name: "edit".into(),
            detail: "/tmp/aivora-face-test/hello.txt".into(),
            result: Some(ToolResult {
                ok: true,
                text: "- hello old\n+ hello new".into(),
            }),
        });
        app.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "ls /nope".into(),
            result: Some(ToolResult {
                ok: false,
                text: "No such file or directory".into(),
            }),
        });

        // A settled turn is one line. Opened, it is one line per item hanging
        // from a single bar — Vibe's shape.
        assert_eq!(
            text(&app, 100),
            vec!["▸ Đã chạy 2 lệnh, đã suy nghĩ"],
            "closed: one line"
        );
        open_turn(&mut app);
        assert_eq!(
            text(&app, 100),
            vec![
                "▾ Đã chạy 2 lệnh, đã suy nghĩ",
                "│ ▸ Suy nghĩ",
                "│ ▸ edit /tmp/aivora-face-test/hello.txt",
                "└ ▸ bash ls /nope",
            ]
        );

        // Opening an item shows its body two cells in from the bar, and only
        // the turn's very last row closes.
        app.folded_items.clear();
        assert_eq!(
            text(&app, 100),
            vec![
                "▾ Đã chạy 2 lệnh, đã suy nghĩ",
                "│ ▾ Suy nghĩ",
                "│ └ File hello.txt đang chứa hello old, cần sửa thành hello new rồi kiểm tra lại.",
                "│ ▾ edit /tmp/aivora-face-test/hello.txt",
                "│ │ - hello old",
                "│ └ + hello new",
                "│ ▾ bash ls /nope",
                "└ └ ✗ No such file or directory",
            ]
        );

        // Closing the turn leaves its one line and nothing else.
        app.folded_items.clear();
        app.folded.insert(0);
        assert_eq!(text(&app, 100), vec!["▸ Đã chạy 2 lệnh, đã suy nghĩ"]);
    }

    /// A note that lands after the answer — the round-cap warning — is part of
    /// the turn but outside its tree, so folding the turn must not eat it.
    #[test]
    fn a_note_after_the_answer_survives_the_fold() {
        let mut app = app();
        app.push_entry(Entry::Thought("cần xem thư mục dự án".into()));
        app.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "ls".into(),
            result: Some(ToolResult {
                ok: true,
                text: "Cargo.toml".into(),
            }),
        });
        app.push_streamed(OpenBlock::Assistant, "Tôi đang trong thư mục target/debug");
        app.push_entry(Entry::Note(
            "Lượt bị dừng vì hết số vòng tool (max_rounds). Gửi tiếp nếu cần làm nốt.".into(),
        ));

        let lines = text(&app, 100);
        let answer = lines
            .iter()
            .position(|line| line.contains("target/debug"))
            .expect("the answer is on the page");
        let note = lines
            .iter()
            .position(|line| line.contains("max_rounds"))
            .expect("the note is on the page");
        assert!(note > answer, "the note follows the answer: {lines:?}");

        // Closing the turn keeps the answer and the note.
        app.fold_all_groups();
        let lines = text(&app, 100);
        assert!(
            lines[0].starts_with("▸ Đã chạy 1 lệnh"),
            "the turn still folds to one line: {lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("target/debug")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("max_rounds")),
            "a folded turn must not swallow the note: {lines:?}"
        );
    }

    /// The prompt is marked and ruled off; the reply is not.
    #[test]
    fn the_prompt_is_marked_and_ruled() {
        let mut app = app();
        app.push_entry(Entry::user("sửa hello.txt"));
        let lines = text(&app, 40);
        assert_eq!(lines[0], "> sửa hello.txt");
        assert_eq!(lines[1], "─".repeat(40));
        assert_eq!(lines.len(), 2, "prompt then rule, nothing else");
    }

    /// Everything one turn did is one group, even when the model narrates
    /// between rounds: a single request must not read as several runs.
    #[test]
    fn one_turn_is_one_group_even_with_narration() {
        let mut app = app();
        app.push_entry(Entry::user("quét dự án"));
        app.push_entry(Entry::Tool {
            name: "ls".into(),
            detail: ".".into(),
            result: None,
        });
        app.push_entry(Entry::Tool {
            name: "grep".into(),
            detail: "fn main".into(),
            result: None,
        });
        app.push_entry(Entry::Assistant("Để tôi xem thêm.".into()));
        app.push_entry(Entry::Tool {
            name: "read".into(),
            detail: "src/main.rs".into(),
            result: None,
        });
        app.push_entry(Entry::Assistant("Xong.".into()));
        // The turn arrives folded; open it to see the group it is.
        open_turn(&mut app);
        let lines = text(&app, 80);
        assert_eq!(
            lines.iter().filter(|line| line.starts_with("▾ ")).count(),
            1,
            "one summary line: {lines:?}"
        );
        assert_eq!(lines[0], "> quét dự án");
        for want in [
            "▾ Đã chạy 3 lệnh",
            "│ ▪ ls .",
            "│ ▪ grep fn main",
            "└ ▪ read src/main.rs",
            "Để tôi xem thêm.",
            "Xong.",
        ] {
            assert!(lines.iter().any(|line| line == want), "{want:?}: {lines:?}");
        }
    }

    /// Streamed replies carry their own blank lines; the page keeps one, not
    /// four, so the transcript does not open holes between blocks.
    #[test]
    fn runs_of_blank_lines_collapse_to_one() {
        let mut app = app();
        app.push_streamed(
            OpenBlock::Assistant,
            "một



hai",
        );
        let lines = text(&app, 40);
        assert_eq!(lines, vec!["một", "", "hai"], "{lines:?}");
    }

    /// Markdown markers are rendered, not printed.
    #[test]
    fn markdown_loses_its_markers() {
        let mut app = app();
        app.push_streamed(
            OpenBlock::Assistant,
            "**bold** and `code`\n# heading\n- item\n1. first",
        );
        let joined = text(&app, 80).join("\n");
        assert!(joined.contains("bold and code"), "{joined}");
        assert!(!joined.contains("**"), "{joined}");
        assert!(!joined.contains('`'), "{joined}");
        assert!(
            joined.contains("heading") && !joined.contains('#'),
            "{joined}"
        );
        assert!(joined.contains("• item"), "{joined}");
        assert!(joined.contains("1. first"), "{joined}");
    }

    /// A fenced block is one thin frame across the width, and nothing is
    /// painted behind the code.
    #[test]
    fn fenced_code_draws_a_thin_frame() {
        let mut app = app();
        app.push_streamed(
            OpenBlock::Assistant,
            "```rust\nfn main() {}\nlet x = 1;\n```",
        );
        let lines = text(&app, 80);
        assert_eq!(lines.len(), 4, "top, two rows, bottom: {lines:?}");
        assert!(lines[0].starts_with('┌'), "{lines:?}");
        assert!(
            lines[0].contains("─ rust "),
            "the language tags the top rule: {lines:?}"
        );
        assert!(lines[0].ends_with('┐'), "{lines:?}");
        assert!(lines[1].starts_with("│ fn main() {}"), "{lines:?}");
        assert!(
            lines[1].ends_with('│'),
            "the right border closes: {lines:?}"
        );
        assert!(lines[2].starts_with("│ let x = 1;"), "{lines:?}");
        assert!(lines[3].starts_with('└'), "{lines:?}");
        assert!(lines[3].ends_with('┘'), "{lines:?}");
        assert_eq!(lines[0].chars().count(), 80, "the frame spans the width");
        assert_eq!(lines[1].chars().count(), 80, "and so does its body");
    }

    /// A tab is not one column: expanding it keeps the measured width honest.
    #[test]
    fn tabs_are_expanded_before_measuring() {
        assert_eq!(transcript::wrap("a\tb", 20), vec!["a    b"]);
        assert_eq!(transcript::wrap("a\r\nb", 20), vec!["a", "b"]);
    }

    /// Wrapping keeps words whole and breaks only over-long ones.
    #[test]
    fn wrap_keeps_words_and_breaks_long_ones() {
        assert_eq!(transcript::wrap("Chào bạn nhé", 8), vec!["Chào bạn", "nhé"]);
        assert_eq!(
            transcript::wrap("abcdefghij", 4),
            vec!["abcd", "efgh", "ij"]
        );
    }

    /// Nothing in the transcript is wider than the frame.
    #[test]
    fn lines_fit_the_width() {
        let mut app = app();
        app.push_entry(Entry::user("hãy đọc file này và tóm tắt nội dung"));
        app.push_streamed(
            OpenBlock::Assistant,
            "Đây là một câu trả lời dài để kiểm tra việc xuống dòng theo chiều rộng.",
        );
        for width in [20usize, 40] {
            for line in text(&app, width) {
                assert!(
                    line.chars().count() <= width,
                    "{:?} is wider than {width}",
                    line
                );
            }
        }
    }

    /// Scrolling leaves follow mode, clamps, and returns at the tail.
    #[test]
    fn scroll_clamps_and_follows_the_tail() {
        let mut app = app();
        app.viewport = 10;
        app.total = 30;
        assert!(app.follow);

        app.scroll_by(5);
        assert!(!app.follow, "scrolling up stops following");
        assert_eq!(app.top, 15, "five lines back from the tail");

        app.scroll_by(-100);
        assert_eq!(app.top, 20);
        assert!(app.follow, "back at the tail");

        app.scroll_by(1000);
        assert_eq!(app.top, 0, "clamped to the top");
        assert!(!app.follow);

        app.scroll_to_end();
        assert!(app.follow);
        assert_eq!(app.top, 20);
    }

    /// One cell of a drawn frame: its glyph plus the three style channels a
    /// text snapshot cannot show.
    fn cell_at(
        terminal: &ratatui::Terminal<ratatui::backend::TestBackend>,
        x: u16,
        y: u16,
    ) -> (String, Color, Color, Modifier) {
        let cell = &terminal.backend().buffer()[(x, y)];
        (cell.symbol().to_string(), cell.fg, cell.bg, cell.modifier)
    }

    /// A drawn frame kept around, so styles are read from the same frame the
    /// snapshot shows.
    fn frame(
        a: &mut App,
        width: u16,
        height: u16,
    ) -> ratatui::Terminal<ratatui::backend::TestBackend> {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                .expect("test terminal");
        terminal.draw(|f| draw_app(f, a, 1.0)).expect("draw");
        terminal
    }

    /// Where a needle's first glyph lands: the column in cells, not in bytes,
    /// because every call to account for here is box drawing or Vietnamese.
    fn find(rows: &[String], needle: &str) -> (u16, u16) {
        for (y, row) in rows.iter().enumerate() {
            if let Some(byte) = row.find(needle) {
                return (row[..byte].chars().count() as u16, y as u16);
            }
        }
        panic!("{needle:?} is on screen: {rows:#?}");
    }

    /// A turn arrives folded to its summary line. Open the turn but leave its
    /// items folded: this is the tree a reader sees after one click.
    fn open_turn(a: &mut App) {
        a.folded.clear();
    }

    /// A turn that ran one tool and thought once, with a recorded duration, so
    /// the summary line has both things it reports.
    fn turn(a: &mut App) {
        a.push_entry(Entry::user("dọn build đi"));
        a.push_entry(Entry::Thought("xem thư mục trước đã".into()));
        a.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "ls build".into(),
            result: Some(ToolResult {
                ok: true,
                text: "target".into(),
            }),
        });
        a.durations.insert(1, std::time::Duration::from_secs(7));
    }

    /// The activity group, closed and then open: a summary that carries what
    /// ran and how long it took, then the children under one vertical bar.
    #[test]
    fn an_activity_group_reads_as_one_line_then_opens_under_a_bar() {
        let mut a = app();
        turn(&mut a);

        // Closed: the summary is the whole turn, so nothing hangs off it.
        a.fold_all_groups();
        let closed = drawn(&mut a, 80, 24);
        let summary = closed
            .iter()
            .position(|row| row.contains("Đã chạy 1 lệnh, đã suy nghĩ"))
            .unwrap_or_else(|| panic!("the summary is on screen: {closed:#?}"));
        assert!(
            closed[summary].contains('▸'),
            "a folded turn says it can be opened: {:?}",
            closed[summary]
        );
        assert!(
            closed[summary].contains("· 7s"),
            "the duration rides on the summary: {:?}",
            closed[summary]
        );
        assert!(
            !closed.iter().any(|row| row.contains("xem thư mục trước")),
            "closed means the children are not drawn: {closed:#?}"
        );
        insta::assert_snapshot!("activity_group_closed", closed.join("\n"));

        // Open: the bar down the outside, the children under it.
        a.toggle_all_groups();
        let open = drawn(&mut a, 80, 24);
        assert!(
            open.iter().any(|row| row.contains("xem thư mục trước")),
            "the opened thought is on the page: {open:#?}"
        );
        assert!(
            open.iter().any(|row| row.contains("│ ")),
            "the children hang from the bar: {open:#?}"
        );
        // The closing `└` sits on the last row that has text on it, never on a
        // blank row of its own.
        assert!(
            !open.iter().any(|row| row.trim_end().ends_with('└')),
            "a `└` row with nothing after it: {open:#?}"
        );
        insta::assert_snapshot!("activity_group_open", open.join("\n"));
    }

    /// A thinking block nobody truncated: the page opens on its tail, its top
    /// is still reachable, and no line was dropped to fit the frame.
    #[test]
    fn a_long_thought_is_never_cut() {
        let mut a = app();
        a.push_entry(Entry::user("nghĩ kỹ rồi làm"));
        let thought: Vec<String> = (1..=30).map(|n| format!("dòng suy nghĩ số {n}")).collect();
        a.push_entry(Entry::Thought(thought.join("\n")));
        a.toggle_all_groups();

        let tail = drawn(&mut a, 80, 24);
        assert!(
            tail.iter().any(|row| row.contains("số 30 ")),
            "the last line is on the page: {tail:#?}"
        );
        a.scroll_to_top();
        let top = drawn(&mut a, 80, 24);
        assert!(
            top.iter().any(|row| row.contains("số 1 ")),
            "the first line is still reachable: {top:#?}"
        );
        assert!(
            !top.iter().chain(tail.iter()).any(|row| row.contains('…')),
            "nothing is elided: {top:#?}"
        );
        insta::assert_snapshot!("long_thought_uncut", top.join("\n"));
    }

    /// Markdown is drawn, not printed: on a real frame, a paragraph and the
    /// three list forms lose their markers, including across a wrap.
    #[test]
    fn markdown_markers_never_reach_the_page() {
        let mut a = app();
        a.push_entry(Entry::user("giải thích giúp"));
        a.push_entry(Entry::Assistant(
            "Đây là **chữ đậm** cùng `cargo test` trong một câu đủ dài để phải xuống dòng, và **đậm có `code` bên trong** cũng vậy.\n- gạch đầu dòng có **đậm**\n* sao cũng là bullet với `code`\n1. mục số một có **đậm**\n"
                .into(),
        ));

        let page = drawn(&mut a, 80, 24).join("\n");
        assert!(!page.contains("**"), "bold markers leaked: {page}");
        assert!(!page.contains('`'), "code markers leaked: {page}");
        for kept in [
            "chữ đậm",
            "cargo test",
            "có code bên trong",
            "• gạch đầu dòng có đậm",
            "• sao cũng là bullet với code",
            "1. mục số một có đậm",
        ] {
            assert!(page.contains(kept), "{kept} survived the markup: {page}");
        }
        insta::assert_snapshot!("markdown_paragraph_and_list", page);
    }

    /// Inline code is a colour, not a highlight, and bold around it keeps the
    /// weight. Read cell by cell, because a text snapshot sees neither.
    #[test]
    fn inline_code_is_cyan_and_never_highlighted() {
        let mut a = app();
        a.push_entry(Entry::user("chạy test đi"));
        a.push_entry(Entry::Assistant(
            "gõ `cargo test` rồi **đậm `--all` luôn**".into(),
        ));
        let terminal = frame(&mut a, 80, 24);
        let rows = screen(&terminal);

        let (x, y) = find(&rows, "cargo test");
        let run: String = (0..10).map(|d| cell_at(&terminal, x + d, y).0).collect();
        assert_eq!(run, "cargo test", "the run is contiguous: {rows:#?}");
        for offset in 0..10u16 {
            let (_, fg, bg, _) = cell_at(&terminal, x + offset, y);
            assert_eq!(fg, CYAN.color(), "inline code is cyan at {offset}");
            assert_eq!(bg, Color::Reset, "and never highlighted at {offset}");
        }

        // Code inside bold keeps the weight as well as the colour.
        let (x, y) = find(&rows, "--all");
        let (_, fg, bg, modifier) = cell_at(&terminal, x, y);
        assert_eq!(fg, CYAN.color(), "still the code colour");
        assert_eq!(bg, Color::Reset, "still no highlight");
        assert!(
            modifier.contains(Modifier::BOLD),
            "the bold run carries through the code: {modifier:?}"
        );
    }

    /// A finished turn is one line until the reader asks for the tree. The
    /// summary is the only handle, so a click on it has to be enough.
    #[test]
    fn a_finished_turn_stays_closed_until_it_is_clicked() {
        let mut a = app();
        turn(&mut a);

        let rows = drawn(&mut a, 80, 24);
        let header = rows
            .iter()
            .position(|row| row.contains("Đã chạy 1 lệnh, đã suy nghĩ"))
            .expect("the summary is on screen");
        assert!(
            rows[header].contains('▸'),
            "it arrives closed: {:?}",
            rows[header]
        );
        assert!(
            !rows.iter().any(|row| row.contains("xem thư mục trước")),
            "and draws nothing inside itself: {rows:#?}"
        );
        assert!(
            !rows.iter().any(|row| row.contains("bash ls build")),
            "not even the name of what it ran: {rows:#?}"
        );
        insta::assert_snapshot!("finished_turn_closed", rows.join("\n"));

        a.press(4, header as u16);
        a.release(4, header as u16);
        let rows = drawn(&mut a, 80, 24);
        let header = rows
            .iter()
            .position(|row| row.contains("Đã chạy 1 lệnh, đã suy nghĩ"))
            .expect("the summary is still on screen");
        assert!(
            rows[header].contains('▾'),
            "one click opens it: {:?}",
            rows[header]
        );
        // Opened, the turn is a tree of folded items: a reader sees what ran,
        // and still has to open the one whose body they want.
        assert!(
            rows.iter().any(|row| row.contains("Suy nghĩ")),
            "the thinking row is on the page: {rows:#?}"
        );
        assert!(
            rows.iter().any(|row| row.contains("bash ls build")),
            "and the call it made: {rows:#?}"
        );
    }

    /// A fenced block is a thin frame and nothing else: not one cell behind the
    /// code carries a background, so the page shows through it.
    #[test]
    fn a_fenced_block_is_a_frame_with_nothing_painted_behind_it() {
        let mut a = app();
        a.push_entry(Entry::user("xem đi"));
        a.push_entry(Entry::Assistant(
            "```\nfn main() {}\nlet x = 1;\n```".into(),
        ));
        let terminal = frame(&mut a, 60, 24);
        let rows = screen(&terminal);

        let top = rows
            .iter()
            .position(|row| row.contains('┌'))
            .expect("the frame opens");
        let bottom = rows
            .iter()
            .position(|row| row.contains('└'))
            .expect("the frame closes");
        assert!(rows[top].contains('┐'), "{rows:#?}");
        assert!(rows[bottom].contains('┘'), "{rows:#?}");
        assert!(rows[top + 1].contains("│ fn main() {}"), "{rows:#?}");
        assert!(rows[top + 2].contains("│ let x = 1;"), "{rows:#?}");

        for y in top..=bottom {
            for x in 0..60u16 {
                let (_, _, bg, _) = cell_at(&terminal, x, y as u16);
                assert_eq!(bg, Color::Reset, "no highlight at ({x}, {y}): {rows:#?}");
            }
        }
        insta::assert_snapshot!("fence_frame", rows.join("\n"));
    }

    /// A heading is weight and colour, never an underline, and it keeps a row of
    /// air above and below so it is not glued to its paragraph.
    #[test]
    fn a_heading_is_bold_and_never_underlined() {
        let mut a = app();
        a.push_entry(Entry::user("giải thích đi"));
        a.push_entry(Entry::Assistant("Mở đầu.\n## Phần hai\nNội dung.".into()));
        let terminal = frame(&mut a, 60, 24);
        let rows = screen(&terminal);

        let (x, y) = find(&rows, "Phần hai");
        let (_, fg, _, modifier) = cell_at(&terminal, x, y);
        assert_eq!(fg, CYAN.color(), "the heading takes the accent colour");
        assert!(
            modifier.contains(Modifier::BOLD),
            "and the weight: {modifier:?}"
        );
        assert!(
            !modifier.contains(Modifier::UNDERLINED),
            "with no rule under it: {modifier:?}"
        );

        assert_eq!(
            rows[y as usize - 1].trim(),
            "",
            "a row of air above: {rows:#?}"
        );
        assert_eq!(rows[y as usize + 1].trim(), "", "and below: {rows:#?}");
        insta::assert_snapshot!("heading_air", rows.join("\n"));
    }

    /// A heading's inline code is parsed, not printed: the page must never show
    /// a backtick in a title.
    #[test]
    fn a_heading_parses_its_inline_markdown() {
        let mut a = app();
        a.push_entry(Entry::user("tra cứu đi"));
        a.push_entry(Entry::Assistant(
            "### Chi tiết trong `.aivora/events.sqlite`".into(),
        ));
        let terminal = frame(&mut a, 80, 24);
        let rows = screen(&terminal);
        let page = rows.join("\n");

        assert!(!page.contains('`'), "no backtick reaches the page: {page}");
        assert!(
            page.contains("Chi tiết trong .aivora/events.sqlite"),
            "the title reads whole: {page}"
        );

        let (x, y) = find(&rows, "events.sqlite");
        let (_, fg, _, modifier) = cell_at(&terminal, x, y);
        assert_eq!(fg, CYAN.color(), "the code keeps the accent colour");
        assert!(
            modifier.contains(Modifier::BOLD),
            "and the heading's weight: {modifier:?}"
        );
    }

    /// A GFM table: one frame, columns measured from the rendered text, cells
    /// wrapping inside their own column, nothing painted behind them.
    #[test]
    fn a_gfm_table_keeps_its_frame_and_its_columns() {
        let mut a = app();
        a.push_entry(Entry::user("bảng đi"));
        a.push_entry(Entry::Assistant(
            "| Mục | Chi tiết |\n|---|---|\n| Sự kiện | `events.sqlite` giữ mọi envelope, truy vấn được bằng SQL thường |\n| Phiên | `sessions.db` nằm trong thư mục agent, có lease chống hai tiến trình |\n| Cấu hình | `aivora.toml` hoặc `config.toml` trong thư mục agent |".into(),
        ));
        let terminal = frame(&mut a, 60, 24);
        let rows = screen(&terminal);
        let page = rows.join("\n");

        // The frame, and no raw pipes anywhere.
        assert!(page.contains('┌'), "the frame opens: {page}");
        assert!(page.contains('┬'), "with its first joint: {page}");
        assert!(page.contains('┼'), "and the header rule: {page}");
        assert!(page.contains('└'), "and closes: {page}");
        assert!(page.contains('┴'), "{page}");
        assert!(page.contains('┘'), "{page}");
        assert!(!page.contains('|'), "no raw pipe: {page}");
        assert!(!page.contains('`'), "no raw backtick: {page}");
        assert!(!page.contains("**"), "no raw bold marker: {page}");

        // Every drawn row of the table agrees on where its verticals are, which
        // is what "aligned" means: a wrapped cell must not push its column.
        // The table is the run between its top and bottom rule; the composer
        // below draws rails of its own and must not be counted.
        let top = rows
            .iter()
            .position(|row| row.contains('┌'))
            .expect("the frame opens");
        let bottom = rows
            .iter()
            .rposition(|row| row.contains('└'))
            .expect("the frame closes");
        let table: Vec<(usize, &String)> = rows
            .iter()
            .enumerate()
            .skip(top)
            .take(bottom - top + 1)
            .collect();
        assert!(table.len() >= 7, "three cells wrapped: {page}");
        let rails: Vec<Vec<usize>> = table
            .iter()
            .map(|(_, row)| {
                row.char_indices()
                    .filter(|(_, ch)| {
                        matches!(
                            ch,
                            '│' | '┌' | '┬' | '┐' | '├' | '┼' | '┤' | '└' | '┴' | '┘'
                        )
                    })
                    .map(|(index, _)| row[..index].chars().count())
                    .collect()
            })
            .collect();
        assert!(
            rails.iter().all(|rail| *rail == rails[0]),
            "every row has its borders in the same columns: {rails:?}"
        );

        // Nothing is painted behind the table.
        for (y, _) in &table {
            let y = *y as u16;
            for x in 0..60u16 {
                let (_, _, bg, _) = cell_at(&terminal, x, y);
                assert_eq!(bg, Color::Reset, "no highlight at ({x}, {y}): {page}");
            }
        }

        // The header is bold, and the code inside a cell keeps its colour.
        let (x, y) = find(&rows, "Mục");
        let (_, _, _, modifier) = cell_at(&terminal, x, y);
        assert!(
            modifier.contains(Modifier::BOLD),
            "the header row is bold: {modifier:?}"
        );
        let (x, y) = find(&rows, "events.sqlite");
        let (_, fg, _, _) = cell_at(&terminal, x, y);
        assert_eq!(fg, CYAN.color(), "inline code keeps its colour in a cell");

        insta::assert_snapshot!("gfm_table", page);
    }

    /// The prompt marker carries the slash in command mode, so the drawn line
    /// holds one slash and then the query — never the input's own slash again.
    #[test]
    fn the_command_prompt_does_not_repeat_its_slash() {
        let mut a = app();
        a.commands = vec![palette::Item::command(&commands::COMMANDS[0])];
        a.input = "/sk".into();
        a.refresh_palette();

        let rows = drawn(&mut a, 60, 12);
        // The composer's first text row, below its top border: the banner also
        // mentions "/skills", so the row cannot be found by its text.
        let (top, _) = composer_rules(&rows);
        let line = &rows[top + 1];
        assert!(line.contains("/ sk"), "one slash, then the query: {line:?}");
        assert!(
            !line.contains("/ /"),
            "the input's slash is not drawn a second time: {line:?}"
        );

        // Back to a prompt: the marker returns with the text gone.
        a.input.clear();
        a.refresh_palette();
        let page = drawn(&mut a, 60, 12).join("\n");
        assert!(
            page.contains('\u{276f}'),
            "the prompt marker comes back: {page}"
        );
    }

    /// A query nothing matches draws no popup, so Enter has to reach the
    /// composer instead of being swallowed by a state nobody can see.
    #[test]
    fn enter_submits_a_command_that_matched_nothing() {
        let mut a = app();
        a.commands = vec![palette::Item::command(&commands::COMMANDS[0])];
        a.input = "/zzz".into();
        a.refresh_palette();
        assert!(a.palette.is_some(), "the state keeps filtering");

        assert!(a.palette_enter(), "Enter falls through to the composer");
        assert!(a.palette.is_none(), "and the popup is closed");
        assert_eq!(a.input, "/zzz", "the line goes out as it was typed");
    }

    // ---------------------------------------------------------------------
    // The pin over the top of the page, and the line at the bottom of it.
    // ---------------------------------------------------------------------

    /// Two turns with long answers: a page with something to scroll, and two
    /// sections to name.
    fn scrolled_app() -> App {
        let mut a = app();
        a.push_entry(Entry::user("câu hỏi đầu tiên"));
        for line in 0..20 {
            a.push_entry(Entry::Assistant(format!("dòng {line}")));
        }
        a.push_entry(Entry::user("câu hỏi thứ hai"));
        for line in 0..20 {
            a.push_entry(Entry::Assistant(format!("dòng {line}")));
        }
        a.follow = false;
        a
    }

    /// Scrolled up, the prompt that opens the section stays on the first row of
    /// the page; at the tail there is no pin, because nothing has scrolled away
    /// and the prompt is the message being answered.
    #[test]
    fn the_prompt_pins_only_while_the_reader_is_scrolled_up() {
        let mut a = scrolled_app();
        // At the tail of a page that does overflow: the first prompt is far
        // above the top edge and its section is still what the reader is
        // reading, so the only thing that keeps the pin away is being at the
        // tail.
        a.scroll_to_end();
        assert!(a.follow, "this is the tail");
        let rows = drawn(&mut a, 80, 30);
        assert!(a.sticky.is_none(), "the tail pins nothing: {rows:?}");

        let (index, row) = a.prompt_rows[1];
        a.follow = false;
        a.top = row + 8;
        let rows = drawn(&mut a, 80, 30);
        assert!(
            rows[0].starts_with("> câu hỏi thứ hai"),
            "the pin names the section under the top edge: {rows:?}"
        );
        assert_eq!(a.sticky.map(|(at, _)| at), Some(index));
    }

    /// Crossing into the next section swaps the pin: the reader is reading a
    /// different question now.
    #[test]
    fn the_pin_follows_the_section_under_the_top_edge() {
        let mut a = scrolled_app();
        drawn(&mut a, 80, 30);
        let first = a.prompt_rows[0].1;
        let second = a.prompt_rows[1].1;

        a.follow = false;
        a.top = first + 6;
        let rows = drawn(&mut a, 80, 30);
        assert!(rows[0].contains("câu hỏi đầu tiên"), "{rows:?}");

        a.top = second + 6;
        let rows = drawn(&mut a, 80, 30);
        assert!(rows[0].contains("câu hỏi thứ hai"), "{rows:?}");
        assert!(!rows[0].contains("câu hỏi đầu tiên"), "{rows:?}");
    }

    /// The next section's prompt pushes the pin up and out row by row, and the
    /// last row to go is its rule.
    #[test]
    fn the_next_prompt_pushes_the_pin_out_of_the_way() {
        let mut a = scrolled_app();
        drawn(&mut a, 80, 30);
        let first = a.prompt_rows[0].0;
        let row = a.prompt_rows[1].1;

        // One row above the next prompt, the pin of the section being read has
        // one row left — its rule — and the next prompt is already speaking on
        // the row below it.
        a.follow = false;
        a.top = row - 1;
        let rows = drawn(&mut a, 80, 30);
        assert_eq!(
            a.sticky.map(|(at, rect)| (at, rect.height)),
            Some((first, 1)),
            "{rows:?}"
        );
        assert!(rows[0].starts_with('─'), "{rows:?}");
        assert!(rows[1].starts_with("> câu hỏi thứ hai"), "{rows:?}");

        // On its own row the prompt says what it says: the pin has nothing left
        // to stand in for and is gone.
        a.top = row;
        let rows = drawn(&mut a, 80, 30);
        assert!(a.sticky.is_none(), "{rows:?}");
        assert!(rows[0].starts_with("> câu hỏi thứ hai"), "{rows:?}");
    }

    /// A page too short to spare the rows keeps all of them for the transcript:
    /// thirteen rows of answer beat two rows of context over them.
    #[test]
    fn a_short_page_never_pins() {
        let mut a = scrolled_app();
        drawn(&mut a, 80, 24);
        let second = a.prompt_rows[1].1;
        a.follow = false;
        a.top = second + 4;

        let rows = drawn(&mut a, 80, 18);
        assert!(a.viewport < usize::from(sticky::MIN_HEIGHT), "{rows:?}");
        assert!(a.sticky.is_none(), "{rows:?}");
    }

    /// `enable_sticky_prompt = false` leaves the page alone.
    #[test]
    fn the_config_flag_turns_the_pin_off() {
        let mut a = scrolled_app();
        a.options.sticky_prompt = false;
        drawn(&mut a, 80, 30);
        let second = a.prompt_rows[1].1;
        a.follow = false;
        a.top = second + 8;

        let rows = drawn(&mut a, 80, 30);
        assert!(a.sticky.is_none(), "{rows:?}");
        assert!(!rows[0].contains("câu hỏi thứ hai"), "{rows:?}");
    }

    /// A long prompt is one row that says it was cut, and the rule under it
    /// closes the pin off from the answer the reader came back for.
    #[test]
    fn a_long_prompt_is_one_row_and_says_it_was_cut() {
        let mut a = app();
        a.push_entry(Entry::user(
            "đọc dự án và đảm nhận phần TUI của bạn, giữ nguyên tông màu xanh biển của Kaiyo Shark",
        ));
        for line in 0..40 {
            a.push_entry(Entry::Assistant(format!("dòng {line}")));
        }
        a.follow = false;
        drawn(&mut a, 60, 30);
        a.top = 30;

        let rows = drawn(&mut a, 60, 30);
        assert!(rows[0].starts_with("> đọc dự án"), "{rows:?}");
        // The page gave a column to the scrollbar, so the pin stops short of it
        // and the cut is marked inside that width.
        assert!(rows[0].contains('…'), "the cut is announced: {rows:?}");
        assert!(
            !rows[0].contains("Kaiyo Shark"),
            "the pin is one row, not the whole message: {rows:?}"
        );
        assert!(
            rows[0].ends_with('│'),
            "the scrollbar keeps its column: {rows:?}"
        );
        assert!(
            !rows[0].contains('\u{fffd}'),
            "no character was torn in half: {rows:?}"
        );
        assert!(
            rows[1].starts_with('─'),
            "the pin closes on its own rule: {:?}",
            rows[1]
        );
    }

    /// A click on the pin scrolls back to the question it names, and lands the
    /// question under the pin rather than behind it.
    #[test]
    fn a_click_on_the_pin_scrolls_back_to_its_prompt() {
        let mut a = scrolled_app();
        drawn(&mut a, 80, 30);
        let (index, row) = a.prompt_rows[1];
        a.follow = false;
        a.top = row + 8;
        drawn(&mut a, 80, 30);
        let (at, rect) = a.sticky.expect("the pin is on screen");
        assert_eq!(at, index);

        assert!(a.click_link(2, rect.y), "the pin takes the click");
        assert_eq!(a.top, row, "the scroll lands on the prompt itself");
        assert!(!a.follow, "the page stays where it was put");

        // At its own first row the prompt is whole, so nothing is drawn over
        // it: the pin exists to stand in, not to hide.
        let rows = drawn(&mut a, 80, 30);
        assert!(a.sticky.is_none(), "{rows:?}");
        assert!(rows[0].starts_with("> câu hỏi thứ hai"), "{rows:?}");
    }

    /// A steering message keeps the shape of a prompt and changes only its
    /// marker, so a reader can see where the conversation turned without
    /// mistaking a correction for a new question.
    #[test]
    fn a_steered_message_is_marked_as_one() {
        let mut a = app();
        a.push_entry(Entry::user("quét dự án"));
        a.push_entry(Entry::steer("và cả tests nữa"));
        let page = text(&a, 40);
        assert!(page[0].starts_with("> quét dự án"), "{page:?}");
        assert!(
            page.iter()
                .any(|line| line.starts_with("↳ và cả tests nữa")),
            "{page:?}"
        );
    }

    /// The footer leads with the sessions link and the working directory, and
    /// closes with the context gauge measured against the profile's window.
    #[test]
    fn the_footer_leads_with_sessions_and_measures_the_window() {
        let mut a = app();
        a.header.cwd = r"D:\Kaiyo\Project\aivora-code".into();
        a.header.branch = "aivora-tui".into();
        a.options.context_limit = 131_072;
        a.last_usage = Some((23_000, 0));

        let rows = drawn(&mut a, 120, 24);
        let footer = rows.last().expect("a footer").clone();
        assert!(footer.starts_with("← sessions"), "{footer:?}");
        assert!(footer.contains("aivora-code"), "{footer:?}");
        assert!(footer.contains("nhánh aivora-tui"), "{footer:?}");
        assert!(footer.contains("ctx"), "{footer:?}");
        assert!(footer.contains("23k/131k"), "{footer:?}");
        // The session id and the token total are gone: the gauge is the number
        // that says how much room is left, and it sits where they used to.
        assert!(!footer.contains("tokens"), "{footer:?}");
    }

    /// No window named means no gauge: a bar over a guessed limit would read
    /// like a measurement.
    #[test]
    fn an_unknown_window_paints_no_gauge() {
        let mut a = app();
        a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
        let rows = drawn(&mut a, 100, 24);
        let footer = rows.last().expect("a footer").clone();
        assert!(!footer.contains("ctx"), "no window, no bar: {footer:?}");
        assert!(footer.contains("aivora-code"), "{footer:?}");
    }

    /// The composer's top edge says which model answers and how the gate is
    /// set, so the footer below it can be spent on where you are.
    #[test]
    fn the_composer_names_the_model_and_the_mode() {
        let mut a = app();
        a.header.model = "agnes-3.0-flash".into();
        a.header.mode = "ask".into();
        let rows = drawn(&mut a, 80, 24);
        let (top, _) = composer_rules(&rows);
        assert!(rows[top].contains("agnes-3.0-flash"), "{:?}", rows[top]);
        assert!(rows[top].contains("ask"), "{:?}", rows[top]);
        // Nothing to eat any more: the rule runs to its end and no corner is
        // drawn, so the title cannot take one.
        assert!(
            rows[top].trim_end().ends_with("ask") || rows[top].contains('─'),
            "the title sits on a rule: {:?}",
            rows[top]
        );
    }

    // ---------------------------------------------------------------------
    // The Sessions page: an overlay, so the turn underneath keeps running.
    // ---------------------------------------------------------------------

    /// `/sessions` opens the page, `Esc` closes it, and the conversation is
    /// exactly where it was: the page is a view, not another session.
    #[test]
    fn the_sessions_page_opens_and_closes_over_the_conversation() {
        let mut a = app();
        a.push_entry(Entry::user("quét dự án"));
        a.push_entry(Entry::Assistant("xong".into()));
        a.input = "/sessions".into();
        a.open_page();
        assert!(a.page.is_some(), "the page is up");
        assert_eq!(a.entries.len(), 2, "and the conversation is untouched");

        a.page_key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Esc,
        ));
        assert!(a.page.is_none(), "Esc closes it");
        assert_eq!(a.entries.len(), 2);
    }

    /// A turn that runs while the page is open keeps writing into the
    /// transcript, so closing the page shows everything it did.
    #[test]
    fn a_turn_keeps_arriving_while_the_page_is_open() {
        let mut a = app();
        a.push_entry(Entry::user("quét dự án"));
        a.open_page();
        a.push_streamed(OpenBlock::Assistant, "đang quét");
        a.push_entry(Entry::Note("dòng sinh ra trong lúc trang mở".into()));
        a.close_page();

        let page = text(&a, 60);
        assert!(
            page.iter().any(|line| line.contains("đang quét")),
            "{page:?}"
        );
        assert!(
            page.iter()
                .any(|line| line.contains("dòng sinh ra trong lúc trang mở")),
            "{page:?}"
        );
    }

    /// The page takes the keys while it is open: a typed letter is a search,
    /// not a prompt, and the composer does not see it.
    #[test]
    fn the_page_takes_the_keys_it_is_open_for() {
        let mut a = app();
        a.open_page();
        a.page_key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Char('/'),
        ));
        a.page_key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Char('a'),
        ));
        let page = a.page.as_ref().expect("the page is open");
        assert!(page.searching(), "the slash started a search");
        assert_eq!(page.query(), "a");
        assert!(a.input.is_empty(), "the composer never saw the letters");
    }

    /// Opening the row the reader came from closes the page instead of asking
    /// the binary for a session it is already in.
    #[test]
    fn opening_the_current_session_closes_the_page() {
        let mut a = app();
        a.header.session = "s1".into();
        let mut page = sessions::Page::new(
            vec![sessions::Row {
                id: "s1".into(),
                title: "quét dự án".into(),
                cwd: "/d/Kaiyo/Project/aivora-code".into(),
                ..sessions::Row::default()
            }],
            "s1",
        );
        sessions::Page::clamp_to(&mut page, 10);
        a.page = Some(page);
        a.open_selected();
        assert!(a.page.is_none(), "the page got out of the way");
    }

    // ---------------------------------------------------------------------
    // §4.1: the page answers the mouse, and never the turn behind it.
    // ---------------------------------------------------------------------

    /// Two folders, one session each, with the first session selected.
    fn page_of_two_folders() -> App {
        let mut a = app();
        a.header.session = "s1".into();
        a.page = Some(sessions::Page::new(
            vec![
                sessions::Row {
                    id: "s1".into(),
                    title: "quét dự án".into(),
                    cwd: "/d/Kaiyo/Project/aivora-code".into(),
                    updated: 20,
                    ..sessions::Row::default()
                },
                sessions::Row {
                    id: "s2".into(),
                    title: "thử router".into(),
                    cwd: "/d/Kaiyo/Project/aivora-router".into(),
                    updated: 10,
                    ..sessions::Row::default()
                },
            ],
            "s1",
        ));
        a
    }

    /// A click on a folder row filters the middle column to it, and `All`
    /// brings the list back.
    #[test]
    fn a_click_on_a_folder_filters_the_list() {
        let mut a = page_of_two_folders();
        drawn(&mut a, 120, 30);
        assert_eq!(a.page_folders.len(), 3, "All and two folders are clickable");

        let (row, at) = a.page_folders[1];
        let folder_x = a.page_folders_area.x + 1;
        assert!(
            a.page_click(folder_x, row),
            "the folder row takes the click"
        );
        let page = a.page.as_ref().expect("the page is open");
        assert_eq!(at, 1, "the second row is the first folder");
        assert_eq!(page.visible().len(), 1, "only its sessions are listed");
        assert_eq!(page.selected_row().map(|row| row.id.as_str()), Some("s1"));

        let (row, _) = a.page_folders[0];
        assert!(a.page_click(folder_x, row), "All takes it back");
        assert_eq!(
            a.page.as_ref().expect("open").visible().len(),
            2,
            "everything is listed again"
        );
    }

    /// A click picks a session; a second click on the one already selected goes
    /// in. The current session's own row just closes the page.
    #[test]
    fn a_second_click_on_the_selected_session_opens_it() {
        let mut a = page_of_two_folders();
        drawn(&mut a, 120, 30);
        let (row, at) = a.page_rows[1];
        let list_x = a.page_list.x + 1;
        assert_eq!(at, 1);

        assert!(a.page_click(list_x, row), "the first click only selects");
        assert_eq!(
            a.page
                .as_ref()
                .expect("open")
                .selected_row()
                .map(|row| row.id.as_str()),
            Some("s2")
        );
        assert!(a.page_click(list_x, row), "the second click opens s2");

        // s2 is not the session this process drives, so the page stays up and
        // the open is a question for the binary. The current session's own row
        // is the one that closes it.
        let mut a = page_of_two_folders();
        drawn(&mut a, 120, 30);
        let (row, _) = a.page_rows[0];
        let list_x = a.page_list.x + 1;
        a.page_click(list_x, row);
        a.page_click(list_x, row);
        assert!(
            a.page.is_none(),
            "clicking the current session closes the page"
        );
    }

    /// The wheel scrolls the preview when it is over the preview, and moves the
    /// list when it is over the list.
    #[test]
    fn the_wheel_scrolls_what_is_under_it() {
        let mut a = page_of_two_folders();
        drawn(&mut a, 120, 30);
        let preview = a.page_preview;
        assert!(preview.width > 0, "the preview column is on screen");

        a.page
            .as_mut()
            .expect("open")
            .set_preview(sessions::Preview {
                id: "s1".into(),
                facts: Vec::new(),
                lines: (0..40)
                    .map(|line| sessions::PreviewLine {
                        kind: sessions::Kind::Agent,
                        text: format!("dòng {line}"),
                    })
                    .collect(),
            });
        let x = preview.x + 2;
        let y = preview.y + 1;
        a.page_wheel(x, y, 3);
        assert_eq!(
            a.page.as_ref().expect("open").preview_top(),
            3,
            "the preview scrolled"
        );
        assert_eq!(
            a.page.as_ref().expect("open").selected(),
            0,
            "and the list did not move"
        );

        a.page_wheel(0, 3, 1);
        assert_eq!(
            a.page.as_ref().expect("open").selected(),
            1,
            "over the list the wheel moves the selection"
        );
    }

    // ---------------------------------------------------------------------
    // §4.3: the preview answers the mouse, and folds its steps.
    // ---------------------------------------------------------------------

    /// A page with a conversation whose three tool steps fold into one row.
    fn page_with_steps() -> App {
        let mut a = page_of_two_folders();
        a.page
            .as_mut()
            .expect("the page is open")
            .set_preview(sessions::Preview {
                id: "s1".into(),
                facts: vec![("Id".into(), "s1".into())],
                lines: vec![
                    sessions::PreviewLine {
                        kind: sessions::Kind::User,
                        text: "quét dự án".into(),
                    },
                    sessions::PreviewLine {
                        kind: sessions::Kind::Tool,
                        text: "read_file src/main.rs".into(),
                    },
                    sessions::PreviewLine {
                        kind: sessions::Kind::Tool,
                        text: "shell cargo test".into(),
                    },
                    sessions::PreviewLine {
                        kind: sessions::Kind::Tool,
                        text: "shell cargo clippy".into(),
                    },
                    sessions::PreviewLine {
                        kind: sessions::Kind::Agent,
                        text: "xong".into(),
                    },
                ],
            });
        a
    }

    /// A click on a folded run of steps in the preview opens it, and a second
    /// click folds it again.
    #[test]
    fn a_click_on_the_folded_steps_opens_and_folds_them() {
        let mut a = page_with_steps();
        drawn(&mut a, 120, 30);
        let text = a.page_preview_text;
        assert!(text.width > 0, "the conversation is on screen");

        // The summary row is the second drawn row of the conversation.
        let row = text.y + 1;
        let x = text.x + 1;
        assert!(a.page_click(x, row), "the summary row takes the click");
        assert_eq!(
            a.page.as_ref().expect("open").preview_rows().len(),
            6,
            "the three steps are drawn now"
        );
        assert!(a.page_click(x, row), "and the click folds them again");
        assert_eq!(a.page.as_ref().expect("open").preview_rows().len(), 3);
    }

    /// A drag over the conversation copies what it covered, and says so; a drag
    /// over a column that is not the conversation selects nothing.
    #[test]
    fn a_drag_over_the_conversation_copies_it() {
        let mut a = page_with_steps();
        drawn(&mut a, 120, 30);
        let text = a.page_preview_text;
        let x = text.x + 2;
        let y = text.y;

        a.press(x, y);
        a.drag_to(x + 10, y + 1);
        a.release(x + 10, y + 1);
        let notice = a
            .page
            .as_ref()
            .expect("open")
            .notice()
            .unwrap_or_default()
            .to_string();
        assert!(
            notice.starts_with("đã copy") || notice.contains("clipboard"),
            "a drag ends in a copy or says why not: {notice:?}"
        );

        // The list column is not text: a drag there selects nothing.
        let mut a = page_with_steps();
        drawn(&mut a, 120, 30);
        let list = a.page_list;
        a.press(list.x + 1, list.y);
        a.drag_to(list.x + 20, list.y + 1);
        a.release(list.x + 20, list.y + 1);
        assert!(
            a.page.as_ref().expect("open").notice().is_none(),
            "nothing was selected outside the conversation"
        );
    }

    /// What a drag copies is what the frame draws, folded rows included.
    #[test]
    fn the_copied_text_matches_the_rows_the_frame_draws() {
        let mut a = page_with_steps();
        drawn(&mut a, 120, 30);
        let rows = a.page_preview_lines();
        assert_eq!(rows[0], "> quét dự án");
        assert_eq!(rows[1], "▸ Đã chạy 3 bước");
        assert_eq!(rows[2], "xong", "the answer is not indented");
    }

    // ---------------------------------------------------------------------
    // §4.4: the conversation comes back, and an unread mark is the reader's.
    // ---------------------------------------------------------------------

    /// A session switched to shows its stored conversation, in the shapes it
    /// was written in: a prompt, a step with the answer it got, the reply.
    #[test]
    fn a_switch_replays_the_stored_conversation() {
        let mut a = app();
        a.entries.push(Entry::Assistant("của phiên cũ".into()));
        a.replay(vec![
            sessions::PreviewLine {
                kind: sessions::Kind::User,
                text: "quét dự án".into(),
            },
            sessions::PreviewLine {
                kind: sessions::Kind::Tool,
                text: "read_file".into(),
            },
            sessions::PreviewLine {
                kind: sessions::Kind::ToolResult,
                text: "42 dòng".into(),
            },
            sessions::PreviewLine {
                kind: sessions::Kind::Agent,
                text: "xong".into(),
            },
        ]);

        let lines = text(&a, 60);
        assert!(
            lines.iter().any(|line| line.contains("quét dự án")),
            "{lines:?}"
        );
        assert!(lines.iter().any(|line| line.contains("xong")), "{lines:?}");
        assert!(
            !lines.iter().any(|line| line.contains("của phiên cũ")),
            "the old conversation is gone: {lines:?}"
        );
        // The step and its answer came back as one tool block, which is what
        // they were.
        assert!(
            matches!(&a.entries[1], Entry::Tool { name, result: Some(result), .. }
            if name == "read_file" && result.text == "42 dòng")
        );
    }

    /// Closing the page is not opening a session: the unread mark the store
    /// keeps is the reader's, and only opening a session clears it.
    #[test]
    fn closing_the_page_does_not_mark_the_session_read() {
        let mut a = page_of_two_folders();
        let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
        a.requests = Some(tx);

        a.close_page();

        assert!(
            rx.try_recv().is_err(),
            "closing asked the store for nothing: the mark is the reader's"
        );
    }

    /// The breakdown the panel draws in these tests: a 131072 window, the
    /// default 16384 reserve, and 57k spent.
    fn breakdown() -> ContextBreakdown {
        ContextBreakdown {
            window: Some(131_072),
            system_prompt: 9_000,
            tool_definitions: 12_000,
            skills: 2_000,
            conversation: 34_000,
            reserve: 16_384,
            measured: Some(57_400),
        }
    }

    /// The gauge is a link, and only its own columns are: a click there asks for
    /// `/context` the way typing it does, and a click on the path beside it asks
    /// for nothing.
    #[test]
    fn a_click_on_the_gauge_asks_for_the_panel() {
        let mut a = app();
        a.options.context_limit = 131_072;
        a.last_usage = Some((40_000, 17_000));
        let rows = drawn(&mut a, 100, 30);
        let rect = a.ctx_link.expect("the gauge was painted, so it is a link");
        assert!(
            rect.width > 0 && rect.right() <= 100,
            "the gauge is on the row: {rect:?}"
        );
        assert!(
            rows[rect.y as usize].contains("ctx"),
            "the row it points at is the gauge's: {:?}",
            rows[rect.y as usize]
        );

        a.press(rect.x, rect.y);
        a.release(rect.x, rect.y);
        assert_eq!(
            a.pending_line.as_deref(),
            Some("/context"),
            "the gauge leaves the surface the way a typed line does"
        );

        // The path on the left of the row is not part of the link.
        let mut b = app();
        b.options.context_limit = 131_072;
        b.last_usage = Some((40_000, 17_000));
        drawn(&mut b, 100, 30);
        b.press(1, b.ctx_link.expect("gauge").y);
        b.release(1, b.ctx_link.expect("gauge").y);
        assert_eq!(b.pending_line, None);
    }

    /// A window nobody knows paints no gauge, so there is nothing to click: a
    /// link over an invented limit would open a panel of guesses.
    #[test]
    fn an_unknown_window_arms_no_gauge_link() {
        let mut a = app();
        a.options.context_limit = 0;
        a.last_usage = Some((40_000, 17_000));
        drawn(&mut a, 100, 30);
        assert!(a.ctx_link.is_none());
    }

    // ---------------------------------------------------------------------
    // The "Select Model" panel: the composer's `/model`, and a way in from the
    // model's own name on the border.
    // ---------------------------------------------------------------------

    /// A model as the binary sends it.
    fn model(
        id: &str,
        name: &str,
        context: Option<u64>,
        thinking: model_panel::Thinking,
    ) -> model_panel::Model {
        model_panel::Model {
            id: id.to_string(),
            model: name.to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            api_key_env: "EXAMPLE_API_KEY".to_string(),
            context,
            thinking,
        }
    }

    /// `/model` with nothing after it is a panel, not a line for the binary: it
    /// docks where the composer was, and `Esc` gives the composer back.
    #[test]
    fn the_model_panel_opens_from_the_composer_and_esc_closes_it() {
        let mut a = app();
        let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
        a.requests = Some(tx);
        a.input = "/model".into();

        assert!(a.composer_command("/model"), "the composer takes it");
        assert!(a.models.is_some(), "the panel is open");
        assert!(a.input.is_empty(), "and the composer let go of the line");
        assert!(
            matches!(rx.try_recv(), Ok(UiRequest::Models)),
            "the list was asked for: the surface reads no config"
        );

        let rows = drawn(&mut a, 80, 24);
        let joined = rows.join("\n");
        assert!(joined.contains(model_panel::TITLE), "{joined}");
        // The dock stands where the composer would have: one slot, one thing.
        assert!(!rows.iter().any(|row| row.contains("❯")), "{joined}");

        // Every key is the panel's while it is up, `Esc` included.
        assert!(a.panel_key(KeyCode::Esc, false));
        assert!(a.models.is_none(), "Esc closes it");
        let rows = drawn(&mut a, 80, 24);
        let joined = rows.join("\n");
        assert!(!joined.contains(model_panel::TITLE), "{joined}");
        // The composer is back in its own slot, rule and all.
        let (top, bottom) = composer_rules(&rows);
        assert!(top < bottom, "the composer came back");

        // `/model <id>` is still a change the binary makes: the panel never
        // opens for it.
        let mut b = app();
        assert!(!b.composer_command("/model opus"));
        assert!(b.models.is_none());
    }

    /// A dock too small to hold its own frame draws what fits and nothing else:
    /// a narrow or short terminal is a smaller page, not a panic.
    #[test]
    fn the_model_panel_survives_a_narrow_terminal() {
        let mut a = app();
        a.open_models();
        a.take_models(
            vec![model(
                "opus",
                "claude-opus-4",
                Some(200_000),
                model_panel::Thinking::High,
            )],
            "opus",
        );
        for (width, height) in [(80u16, 24u16), (40, 12), (20, 10), (12, 6), (8, 4), (4, 3)] {
            let rows = drawn(&mut a, width, height);
            assert_eq!(rows.len(), height as usize);
            // Nothing was drawn into a column the terminal does not have.
            assert!(
                rows.iter().all(|row| row.chars().count() <= width as usize),
                "{width}x{height}: {rows:?}"
            );
        }
    }

    /// The model's name on the border is a link: the pointer tints it, the
    /// columns beside it on the same row are not, and a click opens the panel.
    #[test]
    fn a_click_on_the_model_name_opens_the_panel() {
        let mut a = app();
        a.header.model = "agnes-3.0-flash".into();
        a.header.thinking = "medium".into();
        a.header.mode = "ask".into();
        let rows = drawn(&mut a, 100, 30);
        let rect = a.model_link.expect("the name was painted, so it is a link");
        assert!(rect.width > 0 && rect.right() <= 100, "{rect:?}");
        // The cells it names are the name's own, and the effort follows them.
        let row: Vec<char> = rows[rect.y as usize].chars().collect();
        let shown: String = row[rect.x as usize..(rect.x + rect.width) as usize]
            .iter()
            .collect();
        assert_eq!(shown, "agnes-3.0-flash");
        assert!(
            rows[rect.y as usize].contains("[medium]"),
            "the effort rides beside it: {:?}",
            rows[rect.y as usize]
        );

        assert_eq!(a.hover_target(rect.x, rect.y), Some(Hover::ModelTitle));
        // The three things on this row are three targets, because three presses
        // there mean three different things: the name opens the panel, the
        // bracket walks the effort, the mode turns the gate.
        let row = &rows[rect.y as usize];
        let column = |needle: &str| row[..row.find(needle).expect(needle)].chars().count() as u16;
        assert_eq!(
            a.hover_target(column("[medium]"), rect.y),
            Some(Hover::ThinkingTitle)
        );
        assert_eq!(
            a.hover_target(column("ask"), rect.y),
            Some(Hover::ModeTitle)
        );

        // Under the pointer the name takes the tint every link takes, and it
        // keeps it only while the pointer is there.
        let (_, fg, bg, _) = cell_at(&frame(&mut a, 100, 30), rect.x, rect.y);
        assert_eq!((fg, bg), (Color::Rgb(226, 244, 255), Color::Reset));
        a.hovered = Some(Hover::ModelTitle);
        let (symbol, fg, bg, _) = cell_at(&frame(&mut a, 100, 30), rect.x, rect.y);
        assert_eq!(symbol, "a", "the first letter of the name");
        assert_eq!(bg, Color::Rgb(38, 47, 58));
        assert_eq!(fg, Color::Rgb(56, 214, 238), "the name keeps the accent");

        // Nothing behind the panel is hoverable, and the name can only be
        // clicked while the composer is the thing in that slot.
        a.hovered = None;
        a.press(rect.x, rect.y);
        a.release(rect.x, rect.y);
        assert!(a.models.is_some(), "the name is a way in");
    }

    /// The list the binary answers with is what the panel draws, and the row the
    /// session is running is what the title over the composer says.
    #[test]
    fn the_answer_fills_the_list_and_names_the_running_model() {
        let mut a = app();
        a.open_models();
        a.take_models(
            vec![
                model(
                    "opus",
                    "claude-opus-4",
                    Some(200_000),
                    model_panel::Thinking::High,
                ),
                model("gpt", "gpt-5", None, model_panel::Thinking::Off),
            ],
            "gpt",
        );
        let view = a.models.as_ref().expect("still open").view();
        assert_eq!(view.rows.len(), 2);
        assert!(view.rows[1].current, "the running profile is marked");
        // A profile that sends no effort puts no bracket on the border.
        assert_eq!(a.header.thinking, "");

        let rows = drawn(&mut a, 80, 24).join("\n");
        assert!(rows.contains("claude-opus-4"), "{rows}");
        assert!(rows.contains("ctx 200k"), "the window is drawn: {rows}");
        assert!(rows.contains("[high]"), "and the effort: {rows}");

        // The row the binary moves to is the row both surfaces agree on.
        a.take_models(
            vec![model(
                "opus",
                "claude-opus-4",
                None,
                model_panel::Thinking::High,
            )],
            "opus",
        );
        assert_eq!(a.header.thinking, "high");
        // The model's own name is the binary's to send, not the list's: a run
        // may name a model its profile does not, and `UiEvent::Model` is what
        // moves it.
        a.header.model = "flag-model".into();
        a.take_models(
            vec![model(
                "opus",
                "claude-opus-4",
                None,
                model_panel::Thinking::Low,
            )],
            "opus",
        );
        assert_eq!(a.header.model, "flag-model");
        assert_eq!(a.header.thinking, "low", "the effort still follows");

        // What the binary says back is the panel's note, where the reader asked.
        if let Some(panel) = a.models.as_mut() {
            panel.set_note(Some("đã lưu vào aivora.toml".into()));
        }
        let rows = drawn(&mut a, 80, 24).join("\n");
        assert!(rows.contains("đã lưu vào aivora.toml"), "{rows}");
    }

    /// The panel says where the window went: the title's share, the mark the
    /// reserve puts on the bar, the six parts and the key that closes it.
    #[test]
    fn the_panel_draws_the_title_the_mark_and_the_six_parts() {
        let mut a = app();
        a.context = Some(breakdown());
        let joined = drawn(&mut a, 100, 30).join(
            "
",
        );
        for expected in [
            "Context  43% (57k of 131k tokens)",
            "auto-compact at 87%",
            "System prompt",
            "Tool definitions",
            "Skills",
            "Conversation",
            "Free space",
            "Compaction buffer",
            "Esc close",
        ] {
            assert!(
                joined.contains(expected),
                "panel is missing {expected:?}:
{joined}"
            );
        }
        // The bar is drawn, and the panel sits in the middle of the page
        // rather than filling it: the footer is still the last row.
        assert!(joined.contains('█'), "the bar has cells");
    }

    /// With no window there is no share, no bar and no mark — and the panel
    /// still names what the conversation holds, which is what it can know.
    #[test]
    fn an_unknown_window_panels_without_a_bar() {
        let mut a = app();
        a.context = Some(ContextBreakdown {
            window: None,
            ..breakdown()
        });
        let joined = drawn(&mut a, 100, 30).join(
            "
",
        );
        assert!(joined.contains("chưa rõ context window"), "{joined}");
        assert!(!joined.contains("auto-compact"), "{joined}");
        assert!(joined.contains("(9k tokens)"), "{joined}");
    }

    /// The panel owns the keyboard while it is up, and gives it back when it
    /// closes: the keys it does not name do nothing, and claim nothing.
    #[test]
    fn the_panel_closes_on_esc_and_claims_no_key_before_it_opens() {
        let mut a = app();
        assert!(
            !a.panel_key(KeyCode::Esc, false),
            "no panel, no claim on the key"
        );

        a.context = Some(breakdown());
        assert!(a.panel_key(KeyCode::Char('x'), false));
        assert!(a.context.is_some(), "a stray key leaves the panel up");

        assert!(a.panel_key(KeyCode::Esc, false));
        assert!(a.context.is_none(), "Esc closes it");
        assert!(!a.panel_key(KeyCode::Esc, false));
    }

    /// The panel owns the row above the footer, across the whole width, and the
    /// composer gives that row up while it is there.
    #[test]
    fn the_panel_docks_across_the_row_above_the_footer() {
        let mut a = app();
        a.context = Some(breakdown());
        a.input = "half a question".into();
        let rows = drawn(&mut a, 100, 30);
        let bar = rows
            .iter()
            .find(|row| row.contains('█'))
            .expect("the bar is on the frame");
        assert_eq!(
            bar.chars().count(),
            100,
            "the dock is the full width: {bar:?}"
        );
        // Inside the frame and its one column of air, the bar is the whole row:
        // the frame is a plain box on all four sides, and the panel fills what it
        // is given rather than stopping at its last word.
        let cells: Vec<char> = bar.chars().collect();
        assert_eq!(cells[0], '│', "the left wall: {bar:?}");
        assert_eq!(cells[99], '│', "the right wall: {bar:?}");
        assert_eq!(cells[1], ' ', "and one column of padding: {bar:?}");
        assert_eq!(cells[98], ' ', "on both sides: {bar:?}");
        assert!(
            cells[2..98].iter().all(|cell| "█░▒".contains(*cell)),
            "the bar's row holds the bar and nothing else: {bar:?}"
        );
        assert_eq!(cells[2], '█', "the bar starts where the padding ends");
        // The composer stood down: its marker and its rules are gone.
        let joined = rows.join(
            "
",
        );
        assert!(
            !joined.contains("❯"),
            "the composer gave the row up:
{joined}"
        );
        assert!(
            joined.contains("Context  43% (57k of 131k tokens)"),
            "{joined}"
        );
        // The page under it is still there: the banner's title is above the dock,
        // not covered by it.
        assert!(rows.iter().take(3).any(|row| row.contains("AIVORA CODE")));
    }

    /// The composer is two thin rules and no sides, with the model and the mode
    /// still on the top one — and the text starts in the first column.
    #[test]
    fn the_composer_draws_two_rules_and_no_sides() {
        let mut a = app();
        a.input = "hi".into();
        a.header.model = "gpt-4o".into();
        a.header.mode = "ask".into();
        let rows = drawn(&mut a, 100, 30);
        let at = rows
            .iter()
            .position(|row| row.contains("❯"))
            .expect("the composer is on the frame");
        assert!(
            rows[at].starts_with("❯ hi"),
            "the marker sits in the first column, on the same edge as the rule \
             and the footer's hint: {:?}",
            rows[at]
        );
        for rule in [at - 1, at + 1] {
            let row = &rows[rule];
            assert!(!row.contains('│'), "no side border on {rule}: {row:?}");
            assert!(!row.contains('╭') && !row.contains('╰'), "{row:?}");
            assert!(row.contains('─'), "a thin rule on {rule}: {row:?}");
        }
        assert!(
            rows[at - 1].contains("gpt-4o") && rows[at - 1].contains("ask"),
            "the model and the mode sit on the top rule: {:?}",
            rows[at - 1]
        );
    }

    /// The status row carries the run's own counts on the right, and says
    /// nothing when there is nothing to count: no invented `0 jobs`.
    #[test]
    fn the_status_row_sums_up_what_the_run_is_holding() {
        let mut a = app();
        a.activity = Activity {
            todos: Some((3, 7)),
            jobs: 2,
        };
        let rows = drawn(&mut a, 100, 30);
        let row = rows
            .iter()
            .find(|row| row.contains("todos 3/7"))
            .expect("the summary is on the frame");
        assert!(row.contains("2 jobs"), "{row:?}");
        assert!(
            row.ends_with("todos 3/7 · 2 jobs"),
            "the summary is right-aligned: {row:?}"
        );

        // Nothing to say is nothing drawn: an idle run with no todo list and no
        // job in the background leaves the row empty.
        let mut idle = app();
        assert_eq!(idle.activity.summary(), "");
        let rows = drawn(&mut idle, 100, 30).join(
            "
",
        );
        assert!(!rows.contains("todos"), "{rows}");
        assert!(!rows.contains("job"), "{rows}");

        // One job is one job, not `1 jobs`.
        let one = Activity {
            todos: None,
            jobs: 1,
        };
        assert_eq!(one.summary(), "1 job");
    }

    /// The pointer is news only when it arrives somewhere new: the same region
    /// twice, or the transcript, owes the terminal nothing.
    #[test]
    fn a_pointer_costs_a_frame_only_when_it_changes_target() {
        let mut a = app();
        a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
        a.options.context_limit = 131_072;
        a.last_usage = Some((40_000, 17_000));
        drawn(&mut a, 100, 30);
        let gauge = a.ctx_link.expect("the gauge is a link");
        let hint = a.sessions_link.expect("the hint is a link");

        assert!(a.hover(gauge.x, gauge.y), "arriving somewhere is news");
        assert_eq!(a.hovered, Some(Hover::Gauge));
        assert!(!a.hover(gauge.x + 2, gauge.y), "moving inside it is not");
        assert!(!a.hover(gauge.x, gauge.y), "nor staying put");
        assert!(a.hover(hint.x + 1, hint.y), "another link is news");
        assert_eq!(a.hovered, Some(Hover::SessionsLink));
        // The path between the two links is over nothing: news once, and then
        // never again while the pointer stays out there.
        assert!(a.hover(40, hint.y));
        assert_eq!(a.hovered, None);
        assert!(!a.hover(41, hint.y));
        assert!(!a.hover(20, 5), "the transcript is over nothing too");
    }

    /// A run with no gauge and no path on the row arms no hover at all, so a
    /// pointer crossing that footer never asks for a frame.
    #[test]
    fn an_idle_footer_has_nowhere_to_hover() {
        let mut a = app();
        drawn(&mut a, 100, 30);
        assert!(a.ctx_link.is_none(), "no window, no gauge");
        assert!(a.sessions_link.is_none(), "no path, no link");
        assert!(!a.hover(95, 29));
        assert_eq!(a.hovered, None);
    }

    /// The hint's words take the tint and the separator behind them does not:
    /// the ` · ` belongs to the path it separates.
    #[test]
    fn the_sessions_hint_is_tinted_without_its_separator() {
        let mut a = app();
        a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
        drawn(&mut a, 100, 30);
        let hint = a.sessions_link.expect("the hint is a link");

        a.hovered = Some(Hover::SessionsLink);
        let terminal = frame(&mut a, 100, 30);
        let row = hint.y;
        let (symbol, _, bg, _) = cell_at(&terminal, hint.x, row);
        assert_eq!(symbol, "←", "the arrow is the first thing on the row");
        assert_eq!(bg, Color::Rgb(38, 47, 58), "the words are tinted");

        let after = hint.x + "← sessions".chars().count() as u16;
        let (symbol, _, bg, _) = cell_at(&terminal, after, row);
        assert_eq!(symbol, " ");
        assert_eq!(bg, Color::Reset, "the separator is not part of the link");
    }

    /// The gauge takes the tint on its own columns, and its name keeps the
    /// accent, so the link reads as one thing under the pointer.
    #[test]
    fn the_gauge_is_tinted_under_the_pointer() {
        let mut a = app();
        a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
        a.options.context_limit = 131_072;
        a.last_usage = Some((40_000, 17_000));
        drawn(&mut a, 100, 30);
        let gauge = a.ctx_link.expect("the gauge is a link");
        let (symbol, _, bg, _) = cell_at(&frame(&mut a, 100, 30), gauge.x, gauge.y);
        assert_eq!((symbol.as_str(), bg), ("c", Color::Reset), "unhovered");

        a.hovered = Some(Hover::Gauge);
        let (symbol, fg, bg, _) = cell_at(&frame(&mut a, 100, 30), gauge.x, gauge.y);
        assert_eq!(symbol, "c");
        assert_eq!(bg, Color::Rgb(38, 47, 58));
        assert_eq!(fg, Color::Rgb(56, 214, 238), "the name keeps the accent");
    }

    /// The pin is a link back to the prompt it stands for, so it takes the tint
    /// — and only while the pointer is on it.
    #[test]
    fn the_pin_takes_the_tint_while_the_pointer_is_on_it() {
        let mut a = scrolled_app();
        drawn(&mut a, 80, 30);
        let (_, row) = a.prompt_rows[1];
        a.follow = false;
        a.top = row + 8;
        drawn(&mut a, 80, 30);
        let pin = a.sticky.expect("the pin is up").1;

        let (_, _, bg, _) = cell_at(&frame(&mut a, 80, 30), pin.x + 1, pin.y);
        assert_eq!(bg, Color::Reset, "no pointer, no tint");

        assert!(a.hover(pin.x + 1, pin.y), "the pin is a target");
        assert_eq!(a.hovered, Some(Hover::Pin));
        let (_, _, bg, _) = cell_at(&frame(&mut a, 80, 30), pin.x + 1, pin.y);
        assert_eq!(bg, Color::Rgb(38, 47, 58));
    }

    /// The `/context` dock answers on its foot and nowhere else: the pointer
    /// lights the `Esc close` button, a click there closes the panel, and the bar
    /// and the legend stay a reading.
    #[test]
    fn the_context_foot_is_the_one_thing_the_dock_answers() {
        let mut a = app();
        a.header.cwd = "/d/Kaiyo/Project/aivora-code".into();
        a.options.context_limit = 131_072;
        a.context = Some(breakdown());
        drawn(&mut a, 100, 30);
        let foot = *a.context_hits.first().expect("the foot is on the frame");
        assert_eq!(foot.height, 1, "a button is one row: {foot:?}");
        assert_eq!(
            foot.width,
            "Esc close".chars().count() as u16,
            "the words and nothing past them: {foot:?}"
        );
        // The cells the target names are the button's own.
        let rows = drawn(&mut a, 100, 30);
        let row: Vec<char> = rows[foot.y as usize].chars().collect();
        let shown: String = row[foot.x as usize..(foot.x + foot.width) as usize]
            .iter()
            .collect();
        assert_eq!(shown, "Esc close");

        // Nothing else in the dock is a target: not the legend above the foot,
        // and not the padding beside it.
        assert_eq!(a.hover_target(foot.x, foot.y - 3), None, "the legend");
        assert_eq!(a.hover_target(foot.x + foot.width, foot.y), None, "past it");
        assert!(a.hover(foot.x, foot.y), "the foot is news");
        assert_eq!(a.hovered, Some(Hover::ContextClose));

        // Under the pointer the button takes the tint, and it stops at its own
        // last column: the padding beside it is not part of it.
        let tint = mouse::hover_style().bg;
        let terminal = frame(&mut a, 100, 30);
        let (symbol, _, bg, _) = cell_at(&terminal, foot.x, foot.y);
        assert_eq!(symbol, "E", "the first letter of the key");
        assert_eq!(Some(bg), tint, "the button is tinted");
        let (_, _, beyond, _) = cell_at(&terminal, foot.x + foot.width, foot.y);
        assert_eq!(beyond, Color::Reset, "and the row goes back to the page");

        // A click closes it, and takes its target with it.
        a.press(foot.x, foot.y);
        a.release(foot.x, foot.y);
        assert!(a.context.is_none(), "the foot closes the dock");
        assert!(a.context_hits.is_empty(), "and leaves no target behind");

        // Anywhere else in the dock is not a click at all.
        a.context = Some(breakdown());
        drawn(&mut a, 100, 30);
        let again = *a.context_hits.first().expect("the foot is back");
        let (bar_x, bar_y) = (again.x, again.y - 4);
        a.press(bar_x, bar_y);
        a.release(bar_x, bar_y);
        assert!(a.context.is_some(), "the bar is not a control");
    }

    /// The model dock's foot is a row of buttons, one target each: the pointer
    /// tints the one under it and a click runs the key it names — `Esc` closes
    /// the dock, `a` opens the form, and the list still answers under it.
    #[test]
    fn the_model_docks_foot_answers_the_pointer() {
        let models = vec![
            model(
                "opus",
                "claude-opus-4",
                Some(200_000),
                model_panel::Thinking::High,
            ),
            model("gpt", "gpt-5", None, model_panel::Thinking::Off),
        ];
        let mut a = app();
        a.open_models();
        a.take_models(models.clone(), "opus");
        drawn(&mut a, 100, 30);
        assert!(!a.model_hits.is_empty(), "the foot has buttons");
        let button = |hits: &[(Rect, model_panel::Act)], act: model_panel::Act| {
            hits.iter()
                .find(|(_, here)| *here == act)
                .map(|(rect, _)| *rect)
                .unwrap_or_else(|| panic!("no target for {act:?}"))
        };
        let escape = button(&a.model_hits, model_panel::Act::Key(KeyCode::Esc));
        // The cells the target names say what the button says.
        let rows = drawn(&mut a, 100, 30);
        let row: Vec<char> = rows[escape.y as usize].chars().collect();
        let shown: String = row[escape.x as usize..(escape.x + escape.width) as usize]
            .iter()
            .collect();
        assert_eq!(shown, "Esc đóng");

        assert!(a.hover(escape.x + 1, escape.y), "a button is news");
        assert!(
            matches!(a.hovered, Some(Hover::PanelKey(_))),
            "the foot is a target: {:?}",
            a.hovered
        );
        // Only the button takes the tint; the dot between two buttons does not.
        let tint = mouse::hover_style().bg;
        let terminal = frame(&mut a, 100, 30);
        let (_, _, bg, _) = cell_at(&terminal, escape.x + 1, escape.y);
        assert_eq!(Some(bg), tint, "the button is tinted");
        let (dot, _, bg, _) = cell_at(&terminal, escape.x + escape.width, escape.y);
        assert_eq!(bg, Color::Reset, "the separator is not part of it: {dot:?}");

        // A click runs the key: `Esc` is the way out of the dock.
        a.press(escape.x + 1, escape.y);
        a.release(escape.x + 1, escape.y);
        assert!(a.models.is_none(), "`Esc` closes the dock");
        assert!(a.model_hits.is_empty(), "and leaves no target behind");

        // A click on a model row is still a click on a model row.
        let mut a = app();
        a.open_models();
        a.take_models(models.clone(), "opus");
        drawn(&mut a, 100, 30);
        let second = a.model_rows[1].0;
        a.press(10, second);
        a.release(10, second);
        let view = a.models.as_ref().expect("still open").view();
        assert_eq!(view.selected, 1, "the row under the pointer was chosen");
        assert_eq!(
            view.mode,
            model_panel::Mode::List,
            "and the form stayed shut"
        );

        // `a` is the door to the form, and a click on a cell of the form takes the
        // caret there — the thinking cell turns its ring on the way in.
        let add = button(&a.model_hits, model_panel::Act::Key(KeyCode::Char('a')));
        a.press(add.x, add.y);
        a.release(add.x, add.y);
        assert_eq!(
            a.models.as_ref().expect("still open").view().mode,
            model_panel::Mode::Add,
            "`a` opens the form"
        );
        drawn(&mut a, 100, 30);
        let thinking = button(
            &a.model_hits,
            model_panel::Act::Focus(model_panel::Field::Thinking),
        );
        a.press(thinking.x + 4, thinking.y);
        a.release(thinking.x + 4, thinking.y);
        let view = a.models.as_ref().expect("still open").view();
        assert_eq!(view.mode, model_panel::Mode::Add, "the form is still up");
        assert_eq!(view.form.field, model_panel::Field::Thinking, "the caret");
        assert_eq!(
            view.form.thinking,
            model_panel::Thinking::Low,
            "off → low, one press per step"
        );
    }

    /// The three answers the panel grew leave the surface the way every other one
    /// does: as a question for the binary, because this crate writes no config and
    /// opens no connection of its own.
    #[test]
    fn the_model_docks_new_answers_are_questions_for_the_binary() {
        let models = vec![
            model(
                "opus",
                "claude-opus-4",
                Some(128_000),
                model_panel::Thinking::High,
            ),
            model("gpt", "gpt-5", None, model_panel::Thinking::Off),
        ];
        let mut a = app();
        let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
        a.requests = Some(tx);
        a.open_models();
        a.take_models(models.clone(), "opus");
        // The list the dock asked for on opening has been answered; the next
        // question on the channel is the one this test is about.
        assert!(matches!(rx.try_recv(), Ok(UiRequest::Models)));

        // `e` opens the form over the chosen row, and its `Enter` is a write over
        // that very table — the id it was filled from travels with it.
        a.models_key(KeyCode::Char('e'), false);
        let view = a.models.as_ref().expect("the dock is open").view();
        assert_eq!(view.mode, model_panel::Mode::Edit);
        assert_eq!(
            view.form.context, "128k",
            "the cell reads back what it holds"
        );
        while a
            .models
            .as_ref()
            .expect("the dock is open")
            .view()
            .form
            .field
            != model_panel::Field::Thinking
        {
            a.models_key(KeyCode::Tab, false);
        }
        a.models_key(KeyCode::Enter, false);
        match rx.try_recv() {
            Ok(UiRequest::UpdateModel {
                id,
                original,
                model,
                api_key_env,
                context,
                ..
            }) => {
                assert_eq!((id.as_str(), original.as_str()), ("opus", "opus"));
                assert_eq!(model, "claude-opus-4");
                assert_eq!(api_key_env, "EXAMPLE_API_KEY");
                assert_eq!(context, Some(128_000));
            }
            _ => panic!("the form's `Enter` did not leave as an update"),
        }

        // `d` asks first: the one press says so on the dock and sends nothing.
        a.models_key(KeyCode::Char('d'), false);
        assert!(
            matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)),
            "the first `d` is a question to the reader, not to the binary"
        );
        let view = a.models.as_ref().expect("the dock is open").view();
        assert!(
            view.note
                .as_deref()
                .is_some_and(|note| note.contains("lần nữa")),
            "{:?}",
            view.note
        );
        a.models_key(KeyCode::Char('d'), false);
        assert!(
            matches!(rx.try_recv(), Ok(UiRequest::DeleteModel { id }) if id == "opus"),
            "the second `d` is the delete"
        );

        // `Ctrl+F` in the form is the request, and the answer fills the dock
        // the reader asked from. The bare letter types an `f` into the cell, so
        // it is the chord that asks.
        a.models_key(KeyCode::Char('e'), false);
        a.models_key(KeyCode::Char('f'), true);
        match rx.try_recv() {
            Ok(UiRequest::FetchModels {
                base_url,
                api_key_env,
            }) => {
                assert_eq!(base_url, "https://api.example.com/v1");
                assert_eq!(api_key_env, "EXAMPLE_API_KEY");
            }
            _ => panic!("`f` did not leave as a fetch"),
        }
        a.take_fetched(vec![("gpt-5-mini".to_string(), Some(64_000))], None);
        let view = a.models.as_ref().expect("the dock is open").view();
        assert!(view.picking, "the ids are on screen");
        assert_eq!(
            view.mode,
            model_panel::Mode::Edit,
            "under the form, not instead of it"
        );
        assert_eq!(view.fetched.len(), 1);
    }

    /// The two docks wear the same frame: a plain box on all four sides with one
    /// row and one column of air inside it, and neither writes its name on the
    /// border — `/context` and "Select Model" are said inside, in the accent.
    #[test]
    fn the_two_docks_wear_one_frame() {
        for dock in ["context", "models"] {
            let mut a = app();
            if dock == "context" {
                a.context = Some(breakdown());
            } else {
                a.open_models();
                a.take_models(
                    vec![model(
                        "opus",
                        "claude-opus-4",
                        Some(200_000),
                        model_panel::Thinking::High,
                    )],
                    "opus",
                );
            }
            let rows = drawn(&mut a, 100, 30);
            let top = rows
                .iter()
                .rposition(|row| row.starts_with('┌'))
                .unwrap_or_else(|| panic!("{dock}: a top border: {rows:#?}"));
            let bottom = rows
                .iter()
                .rposition(|row| row.starts_with('└'))
                .unwrap_or_else(|| panic!("{dock}: a bottom border: {rows:#?}"));
            assert!(bottom > top + 3, "{dock}: {rows:#?}");
            assert_eq!(rows[top].chars().count(), 100, "{dock}: the frame's width");
            assert!(rows[top].ends_with('┐'), "{dock}: {:?}", rows[top]);
            assert!(rows[bottom].ends_with('┘'), "{dock}: {:?}", rows[bottom]);
            // Both walls, all the way down, with a column of air inside them.
            for row in &rows[top + 1..bottom] {
                assert!(row.starts_with("│ "), "{dock}: {row:?}");
                assert!(row.ends_with(" │"), "{dock}: {row:?}");
            }
            // The border says nothing: the panel says its own name inside.
            assert!(!rows[top].contains("/context"), "{dock}: {:?}", rows[top]);
            assert!(
                !rows[top].contains(model_panel::TITLE),
                "{dock}: {:?}",
                rows[top]
            );
            let inside = rows[top + 2..bottom].join("\n");
            let title = if dock == "context" {
                "Context  "
            } else {
                model_panel::TITLE
            };
            assert!(
                inside.contains(title),
                "{dock} says its name inside: {inside}"
            );
        }
    }

    // ---------------------------------------------------------------------
    // The Skills dock: the composer's `/skills`, the list the binary answers
    // with, and the `●`/`○` that is a button of its own.
    // ---------------------------------------------------------------------

    /// A skill as the binary sends it: the name the model sees, the root it came
    /// from, what it costs and whether it is on.
    fn skill(name: &str, source: &str, tokens: u64, enabled: bool) -> skills_panel::Skill {
        skills_panel::Skill {
            name: name.to_string(),
            source: source.to_string(),
            tokens,
            enabled,
        }
    }

    /// One on, one off, so the title has a fraction to say and both marks are on
    /// screen.
    fn two_skills() -> Vec<skills_panel::Skill> {
        vec![
            skill("graphify", "repo", 400, true),
            skill("commit", "global", 120, false),
        ]
    }

    /// The next switch the surface asked the binary for, skipping whatever came
    /// before it: opening the dock asks for the list first.
    fn next_switch(rx: &std::sync::mpsc::Receiver<UiRequest>) -> (String, bool, bool) {
        loop {
            match rx.try_recv() {
                Ok(UiRequest::SetSkill { name, on, save }) => return (name, on, save),
                Ok(_) => continue,
                Err(_) => panic!("no switch was asked for"),
            }
        }
    }

    /// Where the foot's button that asks for `act` was drawn.
    fn skill_button(a: &App, act: skills_panel::Act) -> Rect {
        a.skills_hits
            .iter()
            .find(|(_, here)| *here == act)
            .map(|(rect, _)| *rect)
            .unwrap_or_else(|| panic!("no target for {act:?}"))
    }

    /// `/skills` with nothing after it is a panel, not a line for the binary: it
    /// docks where the composer was, and `Esc` gives the composer back.
    #[test]
    fn the_skills_panel_opens_from_the_composer_and_esc_closes_it() {
        let mut a = app();
        let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
        a.requests = Some(tx);
        a.input = "/skills".into();

        assert!(a.composer_command("/skills"), "the composer takes it");
        assert!(a.skills.is_some(), "the panel is open");
        assert!(a.input.is_empty(), "and the composer let go of the line");
        assert!(
            matches!(rx.try_recv(), Ok(UiRequest::Skills)),
            "the list was asked for: the surface reads no skill directory"
        );

        // An empty panel says why it is empty instead of drawing nothing.
        let rows = drawn(&mut a, 100, 30);
        let joined = rows.join(
            "
",
        );
        assert!(joined.contains(skills_panel::TITLE), "{joined}");
        assert!(joined.contains(skills_panel::NO_MATCH), "{joined}");
        // The dock stands where the composer would have: one slot, one thing.
        assert!(!rows.iter().any(|row| row.contains("❯")), "{joined}");

        // Every key is the panel's while it is up, `Esc` included.
        assert!(a.panel_key(KeyCode::Esc, false));
        assert!(a.skills.is_none(), "Esc closes it");
        let rows = drawn(&mut a, 100, 30);
        let joined = rows.join(
            "
",
        );
        assert!(!joined.contains(skills_panel::TITLE), "{joined}");
        // The composer is back in its own slot, rule and all.
        let (top, bottom) = composer_rules(&rows);
        assert!(top < bottom, "the composer came back");
        assert!(
            !a.panel_key(KeyCode::Esc, false),
            "and claims no key once closed"
        );
    }

    /// The list the binary answers with is what the panel draws, with the count
    /// and the tokens of the ones that are on in the title.
    #[test]
    fn the_answer_fills_the_skill_list_and_the_title_counts_it() {
        let mut a = app();
        a.open_skills();
        a.take_skills(two_skills());

        let rows = drawn(&mut a, 100, 30);
        let joined = rows.join(
            "
",
        );
        // One of the two is on, and it costs the prompt what its row says.
        assert!(joined.contains("Skills · 1/2 bật (~400 tok)"), "{joined}");
        assert!(joined.contains("graphify"), "{joined}");
        assert!(joined.contains("commit"), "{joined}");
        // The mark is the switch: `●` on, `○` off, and the source beside it.
        assert!(joined.contains("● graphify  repo  ~400 tok"), "{joined}");
        assert!(joined.contains("○ commit  global  ~120 tok"), "{joined}");
        // The foot names the keys the panel answers.
        assert!(joined.contains("Space bật/tắt"), "{joined}");

        // A second answer replaces the list under the reader, chosen row and all.
        a.take_skills(vec![skill("graphify", "repo", 400, false)]);
        let rows = drawn(&mut a, 100, 30);
        let joined = rows.join(
            "
",
        );
        assert!(joined.contains("Skills · 0/1 bật (~0 tok)"), "{joined}");
        assert!(!joined.contains("commit"), "the old list is gone: {joined}");
    }

    /// The foot's buttons are the keys they name, so a press there sends the
    /// request the keystroke would — and `Enter` writes down what `Space` left
    /// waiting, for the file rather than for this session.
    #[test]
    fn a_click_on_the_foot_asks_for_what_the_button_names() {
        let mut a = app();
        let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
        a.requests = Some(tx);
        a.open_skills();
        a.take_skills(two_skills());
        drawn(&mut a, 100, 30);
        assert!(!a.skills_hits.is_empty(), "the foot has buttons");

        // `Space` turns the chosen row off for this session at once: the file is
        // not written until `Enter`, and the title follows before the answer.
        assert!(a.panel_key(KeyCode::Char(' '), false));
        assert_eq!(
            next_switch(&rx),
            ("graphify".to_string(), false, false),
            "a space is this session, not the file: it was on, so it is off"
        );
        let rows = drawn(&mut a, 100, 30);
        let joined = rows.join(
            "
",
        );
        assert!(joined.contains("Skills · 0/2 bật (~0 tok)"), "{joined}");

        // `Enter` is the button that writes what was left waiting down, and the
        // dock closes on the way out: the decision is made.
        drawn(&mut a, 100, 30);
        let write = skill_button(&a, skills_panel::Act::Key(KeyCode::Enter));
        a.press(write.x + 1, write.y);
        a.release(write.x + 1, write.y);
        assert_eq!(
            next_switch(&rx),
            ("graphify".to_string(), false, true),
            "`Enter` is the file, and the state the row was left in"
        );
        assert!(a.skills.is_none(), "and the dock is gone");
        assert!(a.skills_hits.is_empty(), "with no target left behind");

        // `s` is the same set of decisions, kept for this session.
        let mut b = app();
        let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
        b.requests = Some(tx);
        b.open_skills();
        b.take_skills(two_skills());
        drawn(&mut b, 100, 30);
        assert!(b.panel_key(KeyCode::Char(' '), false));
        assert_eq!(next_switch(&rx), ("graphify".to_string(), false, false));
        drawn(&mut b, 100, 30);
        let session = skill_button(&b, skills_panel::Act::Key(KeyCode::Char('s')));
        b.press(session.x + 1, session.y);
        b.release(session.x + 1, session.y);
        assert_eq!(
            next_switch(&rx),
            ("graphify".to_string(), false, false),
            "`s` leaves the file alone"
        );
        assert!(b.skills.is_none(), "and the dock is gone");
    }

    /// The `●`/`○` is a button of its own: a press on that column flips the row
    /// at once, where a press elsewhere on the row only chooses it first.
    #[test]
    fn a_press_on_the_mark_flips_the_row_without_choosing_it_first() {
        let mut a = app();
        let (tx, rx) = std::sync::mpsc::channel::<UiRequest>();
        a.requests = Some(tx);
        a.open_skills();
        a.take_skills(two_skills());
        drawn(&mut a, 100, 30);

        let mark = a.skills_mark.expect("the dock drew a mark column");
        // The second row, on its mark: one press is one toggle.
        let row = a.skill_rows[1].0;
        a.press(mark, row);
        a.release(mark, row);
        assert_eq!(
            next_switch(&rx),
            ("commit".to_string(), true, false),
            "the row the pointer stood on: off, so the press turned it on"
        );
        // The row it flipped is the row `Space` now points at.
        let view = a.skills.as_ref().expect("still open").view();
        assert_eq!(view.selected, 1);

        // The same column on the first row is the first row's switch.
        let row = a.skill_rows[0].0;
        a.press(mark, row);
        a.release(mark, row);
        assert_eq!(
            next_switch(&rx),
            ("graphify".to_string(), false, false),
            "the same column is the first row's switch"
        );

        // A press on the name chooses the row and sends nothing: the pair the
        // model dock makes, one click to choose and a second to act.
        let row = a.skill_rows[0].0;
        a.press(mark + 4, row);
        a.release(mark + 4, row);
        assert!(rx.try_recv().is_err(), "choosing is not a change");
        assert_eq!(a.skills.as_ref().expect("still open").view().selected, 0);
    }

    /// The pointer lights the button it is on and nothing beside it: the dot
    /// between two buttons is not part of either, and a skill row is a reading,
    /// not a target.
    #[test]
    fn only_the_button_under_the_pointer_is_tinted() {
        let mut a = app();
        a.open_skills();
        a.take_skills(two_skills());
        drawn(&mut a, 100, 30);

        let close = skill_button(&a, skills_panel::Act::Key(KeyCode::Esc));
        // The cells the target names say what the button says.
        let rows = drawn(&mut a, 100, 30);
        let line: Vec<char> = rows[close.y as usize].chars().collect();
        let shown: String = line[close.x as usize..(close.x + close.width) as usize]
            .iter()
            .collect();
        assert_eq!(shown, "Esc đóng");

        assert!(a.hover(close.x + 1, close.y), "a button is news");
        assert_eq!(a.hovered, Some(Hover::SkillsKey(5)), "the last of the six");
        let tint = mouse::hover_style().bg;
        let terminal = frame(&mut a, 100, 30);
        let (_, _, bg, _) = cell_at(&terminal, close.x + 1, close.y);
        assert_eq!(Some(bg), tint, "the button is tinted");
        let (dot, _, bg, _) = cell_at(&terminal, close.x + close.width, close.y);
        assert_eq!(bg, Color::Reset, "the separator is not part of it: {dot:?}");

        // A row is not hoverable: only the foot answers the pointer, and leaving
        // the button for a row is the one change worth painting.
        let row = a.skill_rows[0].0;
        assert_eq!(a.hover_target(mark_of(&a) + 4, row), None);
        assert!(a.hover(mark_of(&a) + 4, row), "the button lost the pointer");
        assert_eq!(a.hovered, None, "and nothing took it");
        assert!(
            !a.hover(mark_of(&a) + 6, row),
            "staying on nothing is not news"
        );
        // Nor is the padding past the last button.
        assert_eq!(a.hover_target(close.right(), close.y), None);
    }

    /// The column the mark stands on, for a test that needs the row's own cells.
    fn mark_of(a: &App) -> u16 {
        a.skills_mark.expect("the dock drew a mark column")
    }

    /// A dock too small to hold its own frame draws what fits and nothing else:
    /// a narrow or short terminal is a smaller page, not a panic.
    #[test]
    fn the_skills_panel_survives_a_narrow_terminal() {
        let mut a = app();
        a.open_skills();
        a.take_skills(two_skills());
        for (width, height) in [
            (100u16, 30u16),
            (80, 24),
            (40, 12),
            (20, 10),
            (12, 6),
            (8, 4),
            (4, 3),
        ] {
            let rows = drawn(&mut a, width, height);
            assert_eq!(rows.len(), height as usize);
            // Nothing was drawn into a column the terminal does not have.
            assert!(
                rows.iter().all(|row| row.chars().count() <= width as usize),
                "{width}x{height}: {rows:?}"
            );
            // A square click in the corner of every one of those frames is a
            // press somewhere, never a panic: the targets are the ones drawn.
            a.press(width.saturating_sub(1), height.saturating_sub(1));
            a.release(width.saturating_sub(1), height.saturating_sub(1));
        }
    }

    /// The ring has five postures and comes back to where it started, so one
    /// keystroke never leaves a reader without a way back.
    #[test]
    fn the_posture_ring_walks_every_word_and_returns() {
        let mut word = MODES[0];
        let mut walked = vec![word];
        for _ in 0..MODES.len() - 1 {
            word = next_mode(word);
            walked.push(word);
        }
        assert_eq!(walked, MODES.to_vec(), "every posture once, in order");
        assert_eq!(next_mode(word), MODES[0], "and round again");
        // A word this build does not know lands on the default: the one answer
        // that never widens the gate by accident.
        assert_eq!(next_mode("some-future-mode"), "ask");
    }

    /// A channel the surface can be watched through: the requests it makes, in
    /// the order it makes them.
    fn watched(a: &mut App) -> std::sync::mpsc::Receiver<UiRequest> {
        let (tx, rx) = std::sync::mpsc::channel();
        a.requests = Some(tx);
        rx
    }

    /// The posture `rx` was asked for, if the surface asked for one.
    fn asked_mode(rx: &std::sync::mpsc::Receiver<UiRequest>) -> Option<String> {
        match rx.try_recv() {
            Ok(UiRequest::SetMode { mode }) => Some(mode),
            _ => None,
        }
    }

    /// `Shift+Tab` asks for the next posture and does not relabel anything: the
    /// gate is the binary's, and the title only says what it was told.
    #[test]
    fn shift_tab_asks_for_the_next_posture_and_waits_for_the_answer() {
        let mut a = app();
        a.header.mode = "ask".into();
        let rx = watched(&mut a);
        a.turn_mode();
        assert_eq!(asked_mode(&rx).as_deref(), Some("plan"));
        assert_eq!(a.header.mode, "ask", "the label waits for the gate");
        // The answer is what moves it, and it is the only thing that does.
        a.header.mode = "plan".into();
        a.turn_mode();
        assert_eq!(asked_mode(&rx).as_deref(), Some("accept-edits"));
    }

    /// `/plan` is a toggle rather than a step round the ring: typed twice it
    /// leaves, it does not land in the next posture along.
    #[test]
    fn the_plan_command_enters_the_posture_and_leaves_it() {
        let mut a = app();
        a.header.mode = "ask".into();
        let rx = watched(&mut a);
        a.input = "/plan".into();
        assert!(a.composer_command("/plan"));
        assert_eq!(asked_mode(&rx).as_deref(), Some("plan"));
        assert!(a.input.is_empty(), "the command line is spent");
        a.header.mode = "plan".into();
        a.composer_command("/plan");
        assert_eq!(
            asked_mode(&rx).as_deref(),
            Some("ask"),
            "back to the default, not on to accept-edits"
        );
    }

    /// A press on the label turns the gate, a press on the bracket walks the
    /// effort, and neither reaches for the other's request.
    #[test]
    fn the_label_and_the_bracket_answer_their_own_presses() {
        let mut a = app();
        a.header.model = "agnes-3.0-flash".into();
        a.header.profile = "fast".into();
        a.header.thinking = "medium".into();
        a.header.mode = "ask".into();
        let rows = drawn(&mut a, 100, 30);
        let rx = watched(&mut a);
        let (column, row) = find(&rows, "ask");
        a.press(column, row);
        a.release(column, row);
        assert_eq!(
            asked_mode(&rx).as_deref(),
            Some("plan"),
            "the label turns the ring"
        );
        a.header.thinking = "medium".into();
        let (column, row) = find(&rows, "[medium]");
        a.press(column, row);
        a.release(column, row);
        assert!(
            matches!(
                rx.try_recv(),
                Ok(UiRequest::SetThinking {
                    id,
                    thinking: model_panel::Thinking::High,
                }) if id == "fast"
            ),
            "the bracket walks the effort on the profile's own id, not the name \
             of the model the profile is running"
        );
    }

    /// A run started with a model and no profile still has a level to walk: the
    /// request goes out with an empty id, which is the one way to say "this
    /// session, and no table".
    #[test]
    fn the_bracket_asks_for_the_session_when_no_profile_named_it() {
        let mut a = app();
        a.header.model = "gpt-4o".into();
        a.header.profile = String::new();
        a.header.thinking = String::new();
        let rx = watched(&mut a);
        a.turn_thinking();
        assert!(
            matches!(
                rx.try_recv(),
                Ok(UiRequest::SetThinking {
                    id,
                    thinking: model_panel::Thinking::Low,
                }) if id.is_empty()
            ),
            "no profile means no table, and the session is what is left"
        );
        // The label follows the binary's answer, not the ask: nothing here moves
        // it, because nothing has told it the effort changed yet.
        assert_eq!(a.header.thinking, "");
        let mut app = a;
        app.header.thinking = "low".into();
        app.turn_thinking();
        assert!(
            matches!(
                rx.try_recv(),
                Ok(UiRequest::SetThinking {
                    thinking: model_panel::Thinking::Medium,
                    ..
                })
            ),
            "and the next press walks on from what the binary said"
        );
    }

    /// The stop button on the running line is the same request as the key: the
    /// press leaves a flag, because the channel that stops a turn is not in
    /// reach where the press is answered.
    #[test]
    fn the_stop_button_asks_for_what_the_key_asks_for() {
        let mut a = app();
        a.busy = true;
        a.status = "working".into();
        a.busy_since = Some(Instant::now());
        let rows = drawn(&mut a, 100, 30);
        let (column, row) = find(&rows, "Ctrl+C huỷ");
        assert_eq!(a.hover_target(column, row), Some(Hover::CancelRun));
        assert!(!a.cancel_requested);
        a.press(column, row);
        a.release(column, row);
        assert!(a.cancel_requested, "the press asks for the cancel");
        // A press anywhere else on that line is not the button.
        assert_eq!(a.hover_target(0, row), None, "the spinner is not a target");
    }

    /// A line typed while a turn runs waits in the queue: the box gives it up,
    /// the turn is not touched, and nothing leaves the surface.
    #[test]
    fn a_line_typed_mid_turn_waits_in_the_queue() {
        let mut a = app();
        a.busy = true;
        a.busy_since = Some(Instant::now());
        let started = a.busy_since;
        a.input = "  and the tests  ".into();
        assert_eq!(a.submit_composer(), Submission::Handled);
        assert_eq!(a.queue.len(), 1);
        assert_eq!(a.queue.first(), Some("and the tests"), "trimmed");
        assert!(a.input.is_empty(), "the box is free for the next line");
        assert_eq!(
            a.busy_since, started,
            "the running turn's clock did not restart"
        );
    }

    /// An empty box spends the head of the queue: into the turn that is running
    /// it is a steer, and the clock of that turn keeps running.
    #[test]
    fn an_empty_box_steers_the_head_of_the_queue_into_the_running_turn() {
        let mut a = app();
        a.busy = true;
        a.busy_since = Some(Instant::now());
        let started = a.busy_since;
        a.queue.push("first".into());
        a.queue.push("second".into());
        assert_eq!(
            a.submit_composer(),
            Submission::Line("first".into()),
            "the oldest line goes first"
        );
        assert_eq!(a.queue.len(), 1);
        assert_eq!(a.queue.first(), Some("second"));
        assert_eq!(a.busy_since, started, "steering is not a new turn");
    }

    /// With nothing running the same gesture opens a turn of its own, and its
    /// clock starts with it — the line says how long this turn has run.
    #[test]
    fn a_queued_line_opens_its_own_turn_once_the_last_one_ended() {
        let mut a = app();
        a.queue.push("next".into());
        assert_eq!(a.submit_composer(), Submission::Line("next".into()));
        assert!(a.busy, "the line opens a turn");
        assert!(a.busy_since.is_some(), "and starts its clock");
        assert_eq!(a.status, "working");
        assert!(a.queue.is_empty());
    }

    /// An empty box and an empty queue ask for nothing: a stray Enter sends
    /// nothing and starts no turn.
    #[test]
    fn an_empty_box_with_nothing_queued_asks_for_nothing() {
        let mut a = app();
        assert_eq!(a.submit_composer(), Submission::Nothing);
        assert!(!a.busy);
        a.input = "   ".into();
        assert_eq!(a.submit_composer(), Submission::Nothing, "spaces only");
        assert!(!a.busy);
    }

    /// `Ctrl+C` spends the tail of the queue before it cancels anything: the
    /// line that was sent nowhere is the only thing that can be taken back.
    #[test]
    fn the_queue_tail_goes_before_the_running_turn_does() {
        let mut a = app();
        a.busy = true;
        a.busy_since = Some(Instant::now());
        a.queue.push("keep".into());
        a.queue.push("drop".into());
        assert!(a.drop_queued(), "there was a tail to spend");
        assert_eq!(a.queue.first(), Some("keep"));
        assert_eq!(a.queue.len(), 1, "the head stays where it was");
        assert!(a.busy, "and the turn is untouched");
        assert!(a.drop_queued());
        assert!(!a.drop_queued(), "an empty queue has nothing to give");
        assert!(a.busy, "the turn is still the thing to cancel");
    }

    /// The strip is drawn where the reader typed, and every cell of it that
    /// answers a press does what its words say: one button steers the head, one
    /// drops the tail, and a row drops the one message it names.
    #[test]
    fn the_queue_strip_lists_what_waits_and_spends_it() {
        let mut a = app();
        a.busy = true;
        a.busy_since = Some(Instant::now());
        a.queue.push("one".into());
        a.queue.push("two".into());
        let rows = drawn(&mut a, 90, 30);
        assert!(
            rows.iter().any(|row| row.contains("» Queued")),
            "the strip says what it is: {rows:?}"
        );
        let (_, hint) = find(&rows, "» Queued");
        let hint = &rows[hint as usize];
        assert!(hint.contains("Enter chèn ngay"), "{hint:?}");
        assert!(hint.contains("Ctrl+C huỷ tin cuối"), "{hint:?}");
        assert!(rows.iter().any(|row| row.contains("> one")), "{rows:?}");
        assert!(rows.iter().any(|row| row.contains("> two")), "{rows:?}");

        // The two buttons are targets, and so is each row.
        let (column, row) = find(&rows, "Enter chèn ngay");
        assert_eq!(a.hover_target(column, row), Some(Hover::QueueSteer));
        let (column, row) = find(&rows, "Ctrl+C huỷ tin cuối");
        assert_eq!(a.hover_target(column, row), Some(Hover::QueueDrop));
        let (column, row) = find(&rows, "> one");
        assert_eq!(a.hover_target(column, row), Some(Hover::QueueRow(0)));

        // One press steers the head, which the event loop carries out.
        let (column, row) = find(&rows, "Enter chèn ngay");
        a.press(column, row);
        a.release(column, row);
        assert!(a.steer_queued, "the button asks for the steer");
        // The loop takes the flag on its next round; the test takes it here so
        // the next press is judged on its own.
        a.steer_queued = false;

        // One press on the tail button drops the last message, and is not a
        // second steer: two buttons, two answers.
        let (column, row) = find(&rows, "Ctrl+C huỷ tin cuối");
        a.press(column, row);
        a.release(column, row);
        assert_eq!(a.queue.len(), 1);
        assert_eq!(a.queue.first(), Some("one"));
        assert!(!a.steer_queued, "the drop button does not steer");

        // A press on a row drops that row, not the one nearest the pointer.
        let mut b = app();
        b.busy = true;
        b.busy_since = Some(Instant::now());
        b.queue.push("a".into());
        b.queue.push("b".into());
        b.queue.push("c".into());
        let rows = drawn(&mut b, 90, 30);
        let (column, row) = find(&rows, "> b");
        b.press(column, row);
        b.release(column, row);
        assert_eq!(b.queue.len(), 2);
        assert_eq!(b.queue.first(), Some("a"));
    }

    /// The running line keeps a row of air under the page: without it the status
    /// reads as the last line the turn wrote, and a turn that is still thinking
    /// looks like it finished on a paragraph.
    #[test]
    fn the_running_line_keeps_a_row_of_air_under_the_page() {
        let mut a = app();
        a.busy = true;
        a.busy_since = Some(Instant::now());
        a.status = "working".into();
        // A page that fills the frame, so the row above the gap carries text and
        // "blank" can only mean the row this change adds.
        for at in 0..30 {
            a.push_entry(Entry::Assistant(format!("line {at}")));
        }
        let rows = drawn(&mut a, 80, 24);
        let (_, status) = find(&rows, "working");
        let status = status as usize;
        assert_eq!(
            rows[status - 1].trim(),
            "",
            "the row above the status is blank"
        );
        assert!(
            rows[status - 2].trim().starts_with("line "),
            "the gap is a single row, with the page's last line above it: {:?}",
            rows[status - 2]
        );
        // The strip sits under the running line, inside the same tier, so the one
        // row of air still separates the page from both of them.
        let mut queued = app();
        queued.busy = true;
        queued.busy_since = Some(Instant::now());
        queued.queue.push("later".into());
        let rows = drawn(&mut queued, 80, 24);
        let (_, hint) = find(&rows, "» Queued");
        let hint = hint as usize;
        assert!(
            rows[hint - 1].contains("huỷ"),
            "the strip follows the running line: {:?}",
            rows[hint - 1]
        );
        assert_eq!(
            rows[hint - 2].trim(),
            "",
            "and the air is above both of them"
        );
    }

    /// A message steered into a running turn is its own item: the orange `↳`,
    /// the words in the tone speech is read in, and a blank row between it and
    /// the block of steps it interrupted — never a row hidden inside that
    /// block's summary.
    #[test]
    fn a_steered_message_stands_apart_from_the_steps_around_it() {
        let mut a = app();
        a.push_entry(Entry::user("quét dự án"));
        a.push_entry(Entry::Thought("nghĩ một chút".into()));
        a.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "ls".into(),
            result: Some(transcript::ToolResult {
                ok: true,
                text: "/x".into(),
            }),
        });
        a.push_entry(Entry::steer("thôi bỏ qua"));
        let rows = drawn(&mut a, 60, 24);
        let (_, turn) = find(&rows, "thôi bỏ qua");
        assert_eq!(
            rows[turn as usize].chars().next(),
            Some('↳'),
            "the marker says the turn was spoken into: {:?}",
            rows[turn as usize]
        );
        assert!(
            rows[turn as usize - 1].trim().is_empty(),
            "a row of air sets it apart from the block above: {:?}",
            rows[turn as usize - 1]
        );
        // The summary of the interrupted block is above that gap, and counts only
        // what the turn did before the message arrived.
        let (_, summary) = find(&rows, "Đã chạy");
        assert!(summary < turn, "the block ends before the message");
        assert!(
            !rows[turn as usize].contains("Đã chạy"),
            "the message is not part of the summary: {:?}",
            rows[turn as usize]
        );
    }

    /// An empty queue draws no strip at all, and nothing there answers a press:
    /// a click on the running line is not a click on a button nobody painted.
    #[test]
    fn an_empty_queue_leaves_the_running_line_alone() {
        let mut a = app();
        a.busy = true;
        a.busy_since = Some(Instant::now());
        let rows = drawn(&mut a, 90, 30);
        assert!(!rows.iter().any(|row| row.contains("» Queued")), "{rows:?}");
        assert!(a.queue_hits.is_empty(), "no targets either");
    }
}
