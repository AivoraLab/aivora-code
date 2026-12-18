//! Aivora Code terminal UI: intro, Kaiyo Shark, transcript,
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
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
    Frame,
};
use std::{
    io,
    sync::mpsc::{Receiver, Sender},
    time::{Duration, Instant},
};
use tachyonfx::{fx, EffectManager};
use tui_big_text::{BigText, PixelSize};

mod transcript;

use transcript::{Entry, ToolResult};

const SPLASH_MS: u128 = 8000;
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
const CODE_BG: Rgb = Rgb(8, 47, 73);
const CODE_BAR: Rgb = Rgb(56, 189, 248);
/// The prompt marker and the rule under it: warm, so a turn starts clearly.
const PROMPT: Rgb = Rgb(251, 146, 60);
const RULE: Rgb = Rgb(30, 64, 88);
/// The group summary line and its vertical bar: present, never loud.
const GROUP: Rgb = Rgb(148, 163, 184);
const GROUP_BAR: Rgb = Rgb(51, 85, 110);
/// Reasoning text, kept apart from the reply by being lighter and italic.
const THOUGHT_TEXT: Rgb = Rgb(125, 211, 252);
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

pub enum UiEvent {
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
    TurnDone,
}

#[derive(Clone, Default)]
pub struct HeaderInfo {
    pub version: String,
    pub model: String,
    pub mode: String,
    pub cwd: String,
    pub worktree: String,
    pub branch: String,
    pub issue_pr: String,
    /// Session id, shown in the bottom-right corner so a run can be named
    /// without asking the store for it.
    pub session: String,
}

struct App {
    header: HeaderInfo,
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
    /// Screen row of each block header from the last frame.
    headers: Vec<(u16, usize)>,
    /// Where the mouse went down, so a release on the same header is a click
    /// and a drag is not.
    pressed: Option<(u16, u16)>,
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
    fn transcript(&self, width: usize) -> transcript::Rendered {
        transcript::transcript_lines(&self.entries, width, &self.folded)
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

    /// A press, remembered so the matching release can be a click.
    fn press(&mut self, x: u16, y: u16) {
        self.pressed = Some((x, y));
    }

    /// A release: a click on a block header opens or folds that block, and
    /// anything else is ignored. Selecting text is the terminal's job, behind
    /// Shift+drag.
    fn release(&mut self, x: u16, y: u16) {
        let Some((px, py)) = self.pressed.take() else {
            return;
        };
        // Terminals report a click as press, a tiny drag, then release.
        if px.abs_diff(x) > 2 || py != y {
            return;
        }
        let Some(key) = self
            .headers
            .iter()
            .find(|(row, _)| *row == y)
            .map(|(_, key)| *key)
        else {
            return;
        };
        if !self.folded.remove(&key) {
            self.folded.insert(key);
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
            }
        }
    }

    /// Open every group, or fold them all when any is already folded.
    fn toggle_all_groups(&mut self) {
        if self.folded.is_empty() {
            self.fold_all_groups();
        } else {
            self.folded.clear();
        }
    }

    fn push_entry(&mut self, entry: Entry) {
        self.open_block = None;
        self.entries.push(entry);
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
        self.open_block = Some(kind);
        self.entries.push(entry);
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
    input_tx: Sender<String>,
    event_rx: Receiver<UiEvent>,
    cancel_tx: Sender<()>,
) -> io::Result<()> {
    let mut terminal = ratatui::init();
    // The app takes the mouse, so a click can open a block and the wheel can
    // scroll three lines at a time. Selecting text stays possible: terminals
    // keep Shift+drag for themselves even while an app reports the mouse.
    let _ = ratatui::crossterm::execute!(io::stdout(), EnableMouseCapture);
    let result = run_inner(&mut terminal, header, input_tx, event_rx, cancel_tx);
    let _ = ratatui::crossterm::execute!(io::stdout(), DisableMouseCapture);
    ratatui::restore();
    result
}

fn run_inner(
    terminal: &mut ratatui::DefaultTerminal,
    header: HeaderInfo,
    input_tx: Sender<String>,
    event_rx: Receiver<UiEvent>,
    cancel_tx: Sender<()>,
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
        headers: Vec::new(),
        pressed: None,
    };

    loop {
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
                }
                UiEvent::Status(s) => app.status = s,
                UiEvent::Approval {
                    tool,
                    arguments,
                    reply,
                } => {
                    app.approval = Some((tool, arguments, reply, 0));
                }
                UiEvent::TurnDone => {
                    app.busy = false;
                    app.open_block = None;
                    cancel_sent = false;
                    // What it did folds to one line; the answer stands alone.
                    app.fold_all_groups();
                    app.status = "ready".into();
                }
            }
        }

        terminal.draw(|frame| {
            if !intro_done {
                draw_splash(frame, &app.header.version, ms, t);
            } else {
                draw_app(frame, &mut app, t);
                let area = frame.area();
                fx.process_effects(delta.into(), frame.buffer_mut(), area);
            }
        })?;

        if event::poll(Duration::from_millis(16))? {
            let ev = event::read()?;
            if let Event::Mouse(mouse) = ev {
                match mouse.kind {
                    MouseEventKind::ScrollUp => app.scroll_by(3),
                    MouseEventKind::ScrollDown => app.scroll_by(-3),
                    MouseEventKind::Down(MouseButton::Left) => app.press(mouse.column, mouse.row),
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
                    if app.busy && !cancel_sent {
                        cancel_sent = true;
                        app.status = "cancelling…".into();
                        let _ = cancel_tx.send(());
                    } else {
                        return Ok(());
                    }
                    continue;
                }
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
                match key.code {
                    KeyCode::Enter => {
                        let text = app.input.trim().to_string();
                        app.input.clear();
                        if text == "/quit" || text == "/exit" {
                            return Ok(());
                        }
                        if !text.is_empty() {
                            app.push_entry(Entry::User(text.clone()));
                            app.busy = true;
                            app.folded.clear();
                            app.scroll_to_end();
                            cancel_sent = false;
                            app.status = "working".into();
                            if input_tx.send(text).is_err() {
                                return Ok(());
                            }
                        }
                    }
                    KeyCode::Backspace => {
                        app.input.pop();
                    }
                    KeyCode::Char(c) => app.input.push(c),
                    KeyCode::Esc => return Ok(()),
                    _ => {}
                }
            }
        }
    }
}

/// The bottom line split into its two parts: the status text on the left and
/// the session id, right-aligned, on the right.
///
/// The id is dropped on a narrow terminal (and when no session is known)
/// rather than crowding out the status, which carries the keys worth reading
/// while typing.
fn status_parts(app: &App, width: u16) -> (String, String) {
    let total = app.tokens_in + app.tokens_out;
    let back = if app.follow {
        String::new()
    } else {
        " · ↑ đang cuộn · End về cuối".to_string()
    };
    // One line for state, not a manual: the keys are in /help, and a footer
    // that lists them gets clipped before it gets useful.
    let state = &app.status;
    let status = format!(
        "  ● {state} · {} · mode {} · tokens {:.1}k{back}",
        app.header.model,
        app.header.mode,
        total as f32 / 1000.0
    );
    let session = if app.header.session.is_empty() || width < 80 {
        String::new()
    } else {
        app.header.session.clone()
    };
    (status, session)
}

fn draw_app(frame: &mut Frame, app: &mut App, t: f32) {
    let area = frame.area();
    // Fully transparent: no background fill anywhere, the
    // terminal's own background shows through every surface.
    let bg = Rgb(4, 18, 31);
    let _ = bg;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(7),
            Constraint::Min(3),
            Constraint::Length(0),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(area);

    // Welcome box with Kaiyo Shark.
    let welcome = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Rgb(14, 116, 144).color()))
        .style(Style::default().bg(Color::Reset));
    frame.render_widget(welcome, rows[0]);
    let mut cv = Canvas::new(18, 5);
    cv.px.iter_mut().for_each(|p| *p = None);
    draw_shark(&mut cv, 0, 0, app.shark(), t);
    cv.render(
        frame,
        Rect {
            x: rows[0].x + 2,
            y: rows[0].y + 1,
            width: 18,
            height: 5,
        },
    );
    let head = Paragraph::new(vec![
        Line::from(vec![Span::styled(
            format!("AIVORA CODE v{}", app.header.version),
            Style::default().add_modifier(Modifier::BOLD),
        )]),
        Line::from("Chào cậu. Kaiyo Shark đang trông chừng phiên này."),
        Line::from(Span::styled(
            "/help · /model · /sessions · /skills",
            Style::default().fg(Rgb(148, 163, 184).color()),
        )),
    ]);
    frame.render_widget(
        head,
        Rect {
            x: rows[0].x + 22,
            y: rows[0].y + 2,
            width: rows[0].width.saturating_sub(24),
            height: 3,
        },
    );

    for row in [rows[1], rows[2], rows[4]] {
        frame.render_widget(
            Block::default().style(Style::default().bg(Color::Reset)),
            row,
        );
    }
    // Transcript. Wrapped here, so the line count the scroll keys use is the
    // count actually drawn; nothing is truncated at the right edge.
    let rendered = app.transcript(rows[1].width as usize);
    let lines = rendered.lines;
    app.total = lines.len();
    app.viewport = rows[1].height as usize;
    let max = app.max_top();
    if app.follow {
        app.top = max;
    } else {
        app.top = app.top.min(max);
        if app.top >= max {
            app.follow = true;
        }
    }
    // Where each block header landed, so a click can find it.
    app.headers = rendered
        .headers
        .iter()
        .filter_map(|(line, key)| {
            let row = line.checked_sub(app.top)? as u16;
            (row < rows[1].height).then_some((rows[1].y + row, *key))
        })
        .collect();
    let offset = app.top.min(u16::MAX as usize) as u16;
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(Color::Reset))
            .scroll((offset, 0)),
        rows[1],
    );
    // Context embedded in the input border itself, right side:
    // real cwd / worktree / branch / PR.
    let mut parts = vec![app.header.cwd.clone()];
    if !app.header.worktree.is_empty() && app.header.worktree != "—" {
        parts.push(format!("worktree {}", app.header.worktree));
    }
    if !app.header.branch.is_empty() && app.header.branch != "—" {
        parts.push(format!("nhánh {}", app.header.branch));
    }
    if !app.header.issue_pr.is_empty() && app.header.issue_pr != "chưa có PR" {
        parts.push(app.header.issue_pr.clone());
    }
    let ctx = format!(" {} ", parts.join(" · "));

    let cursor = if (t * 1.6) as i32 % 2 == 0 {
        "▌"
    } else {
        " "
    };
    let input = Paragraph::new(format!("  ❯ {}{cursor}", app.input)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Rgb(14, 116, 144).color()))
            .title(
                Line::from(Span::styled(
                    ctx,
                    Style::default().fg(Rgb(125, 211, 252).color()),
                ))
                .alignment(Alignment::Right),
            ),
    );
    frame.render_widget(input, rows[3]);

    let (status, session) = status_parts(app, area.width);
    // The id gets a spare column, which right-alignment turns into the gap
    // that keeps it off the status text.
    let session_width = if session.is_empty() {
        0
    } else {
        session.chars().count() as u16 + 1
    };
    let split = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(10), Constraint::Length(session_width)])
        .split(rows[4]);
    // Clip with an ellipsis rather than let a half-written word sit against
    // the id.
    let room = split[0].width as usize;
    let clipped: String = if status.chars().count() > room {
        let mut cut: String = status.chars().take(room.saturating_sub(1)).collect();
        cut.push('…');
        cut
    } else {
        status
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            clipped,
            Style::default().fg(Rgb(148, 163, 184).color()),
        ))
        .style(Style::default().bg(Color::Reset)),
        split[0],
    );
    if !session.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                session,
                Style::default().fg(Rgb(125, 211, 252).color()),
            ))
            .alignment(Alignment::Right)
            .style(Style::default().bg(Color::Reset)),
            split[1],
        );
    }

    // Permission popup, separate from the transcript.
    if let Some((tool, arguments, _, sel)) = &app.approval {
        let w = 64.min(area.width.saturating_sub(4));
        let popup = Rect {
            x: area.x + (area.width - w) / 2,
            y: area.y + area.height / 2 - 4,
            width: w,
            height: 9,
        };
        frame.render_widget(Clear, popup);
        let options = ["Cho phép một lần", "Cho phép luôn (session)", "Từ chối"];
        let mut lines = vec![
            Line::from(format!("  {tool}")),
            Line::from(Span::styled(
                format!("  {}", truncate(arguments, (w - 4) as usize)),
                Style::default().fg(Rgb(148, 163, 184).color()),
            )),
            Line::from(""),
        ];
        for (i, opt) in options.iter().enumerate() {
            let style = if i == *sel {
                Style::default()
                    .fg(Rgb(4, 18, 31).color())
                    .bg(CYAN.color())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(Span::styled(
                format!("  [{}] {opt}", i + 1),
                style,
            )));
        }
        lines.push(Line::from(Span::styled(
            "  ↑↓ chọn · Enter xác nhận · Esc từ chối",
            Style::default().fg(Rgb(148, 163, 184).color()),
        )));
        frame.render_widget(
            Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(Rgb(251, 191, 36).color()))
                    .title(" ? Agent hỏi cậu ")
                    .style(Style::default().bg(Rgb(8, 30, 48).color())),
            ),
            popup,
        );
    }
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
            headers: Vec::new(),
            pressed: None,
        }
    }

    /// The session id sits in the bottom-right corner, so a run can be named
    /// without asking the store; on a narrow terminal it gives way.
    #[test]
    fn status_line_carries_the_session_id() {
        let mut a = app();
        a.header.session = "s1797581500622-21292".into();
        let (left, right) = status_parts(&a, 120);
        assert_eq!(right, "s1797581500622-21292");
        assert!(left.contains("ready"), "{left}");

        let (left, right) = status_parts(&a, 40);
        assert_eq!(right, "", "too narrow for both: the state wins");
        assert!(left.contains("ready"), "{left}");

        let mut quiet = app();
        quiet.header.session = String::new();
        assert_eq!(status_parts(&quiet, 120).1, "", "no id, no corner");
    }

    /// The footer is state, not a manual: the keys belong in /help, and a line
    /// that lists them gets clipped before it gets useful.
    #[test]
    fn the_status_line_stays_state_only() {
        let mut a = app();
        a.header.model = "agnes-3.0-flash".into();
        let (left, _) = status_parts(&a, 120);
        assert!(left.contains("ready"), "{left}");
        assert!(left.contains("agnes-3.0-flash"), "{left}");
        for gone in ["PgUp", "Ctrl+E", "kéo chuột", "q/Esc"] {
            assert!(!left.contains(gone), "{gone} still in {left:?}");
        }
        // Scrolled away from the tail: say so, and how to come back.
        a.follow = false;
        let (left, _) = status_parts(&a, 120);
        assert!(left.contains("End về cuối"), "{left}");
    }

    /// Draw a real frame and read the buffer back: the id has to land in the
    /// bottom-right corner of the status row, not merely exist in the model.
    #[test]
    fn the_drawn_frame_puts_the_session_in_the_corner() {
        let mut a = app();
        a.header.session = "s1797581500622-21292".into();
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24))
            .expect("test terminal");
        terminal
            .draw(|frame| draw_app(frame, &mut a, 1.0))
            .expect("draw");
        let backend = terminal.backend();
        let buffer = backend.buffer();
        let last_row = buffer.area.height - 1;
        let row: String = (0..buffer.area.width)
            .map(|x| buffer[(x, last_row)].symbol())
            .collect();
        assert!(
            row.trim_end().ends_with("s1797581500622-21292"),
            "status row: {row:?}"
        );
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
        app.transcript(width).lines.iter().map(flat).collect()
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
        let lines = text(&app, 80);
        assert_eq!(lines[0], "▾ Suy nghĩ", "reasoning is its own block");
        assert_eq!(lines[1], "   └ Let me not run tools");
        assert_eq!(lines[2], "", "a reply gets a gap before it");
        assert_eq!(lines[3], "done");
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
        let lines = text(&app, 80);
        assert!(
            lines.iter().any(|line| line == "▾ Đã chạy 1 lệnh"),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line == "  ▾ read a.txt"),
            "{lines:?}"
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

    /// One call is one line: output never pushes the answer off screen.
    #[test]
    fn long_tool_output_stays_one_line() {
        let mut app = app();
        app.push_entry(Entry::Tool {
            name: "bash".into(),
            detail: "seq 1 5".into(),
            result: Some(ToolResult {
                ok: true,
                text: "one\ntwo\nthree\nfour\nfive".into(),
            }),
        });
        let lines = text(&app, 60);
        assert_eq!(
            lines,
            vec![
                "▾ Đã chạy 1 lệnh",
                "  ▾ bash seq 1 5",
                "   ├ one",
                "   ├ two",
                "   └ … (+3 dòng)",
            ],
            "the output hangs off its own call"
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
        let lines = text(&app, 60);
        assert_eq!(
            lines,
            vec![
                "▾ Đã chạy 1 lệnh",
                "  ▾ bash ls /nope",
                "   ├ ✗ No such file or directory",
                "   └ second line",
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
        let open = text(&app, 80);
        assert_eq!(open[0], "▾ Suy nghĩ", "{open:?}");
        assert!(open.contains(&"▾ Đã chạy 1 lệnh".to_string()), "{open:?}");
        assert!(open.len() > 2);
        app.fold_all_groups();
        assert_eq!(
            text(&app, 80),
            vec!["▸ Suy nghĩ", "", "▸ Đã chạy 1 lệnh"],
            "folded: one line per block, separated"
        );
        app.toggle_all_groups();
        assert!(app.folded.is_empty(), "Ctrl+E opens them again");
        assert!(text(&app, 80).len() > 2);
    }

    /// The whole path the event loop takes: entries arrive, a frame is drawn,
    /// a click folds a block, the wheel scrolls, Ctrl+E opens everything. The
    /// frame is read back from the buffer, not asserted on the model.
    #[test]
    fn a_turn_draws_and_answers_the_mouse_and_the_keys() {
        let mut app = app();
        app.header.model = "agnes-3.0-flash".into();
        app.header.mode = "ask".into();
        app.header.session = "s-test".into();

        app.push_entry(Entry::User("quét dự án".into()));
        app.push_streamed(OpenBlock::Thought, "Cần xem cấu trúc trước.");
        app.push_entry(Entry::Tool {
            name: "ls".into(),
            detail: ".".into(),
            result: Some(ToolResult {
                ok: true,
                text: "crates
src"
                .into(),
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

        // 1. A fresh turn: the prompt, the tree, and the answer.
        let rows = draw(&mut app);
        let joined = rows.join(
            "
",
        );
        assert!(joined.contains("> quét dự án"), "{joined}");
        assert!(joined.contains("▾ Suy nghĩ"), "{joined}");
        assert!(joined.contains("▾ Đã chạy 2 lệnh"), "{joined}");
        assert!(joined.contains("├ crates"), "{joined}");
        assert!(joined.contains("✗ No such file or directory"), "{joined}");
        assert!(joined.contains("Xong."), "{joined}");

        // 2. A click on the tool header folds it, and only it.
        let row = rows
            .iter()
            .position(|line| line.contains("▾ Đã chạy 2 lệnh"))
            .expect("the header is on screen") as u16;
        app.press(4, row);
        app.release(4, row);
        let rows = draw(&mut app);
        let joined = rows.join(
            "
",
        );
        assert!(joined.contains("▸ Đã chạy 2 lệnh"), "{joined}");
        assert!(!joined.contains("├ crates"), "its children are gone");
        assert!(
            joined.contains("▾ Suy nghĩ"),
            "the other block is untouched"
        );

        // 3. Clicking again opens it.
        let row = rows
            .iter()
            .position(|line| line.contains("▸ Đã chạy 2 lệnh"))
            .expect("still on screen") as u16;
        app.press(4, row);
        app.release(4, row);
        let joined = draw(&mut app).join(
            "
",
        );
        assert!(joined.contains("▾ Đã chạy 2 lệnh"), "{joined}");
        assert!(joined.contains("├ crates"), "{joined}");

        // 4. Ctrl+E folds everything, and the folded page is four lines.
        app.toggle_all_groups();
        let rows = draw(&mut app);
        assert!(
            rows.iter().all(|line| !line.contains("├ ")),
            "nothing opened: {rows:?}"
        );

        // 5. The wheel scrolls: the page has to overflow first.
        app.folded.clear();
        for line in 0..40 {
            app.push_streamed(
                OpenBlock::Assistant,
                &format!(
                    "dòng {line}
"
                ),
            );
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

    /// A click on a block header folds it, and a drag past it does not: the
    /// wheel and the click belong to the app, text selection to Shift+drag.
    #[test]
    fn a_click_on_a_header_folds_that_block() {
        let mut app = app();
        app.push_entry(Entry::Thought("thinking".into()));
        app.headers = vec![(7, 0), (9, 1)];
        app.press(4, 7);
        app.release(4, 7);
        assert!(app.folded.contains(&0), "the clicked block folded");
        app.press(4, 9);
        app.release(4, 9);
        assert!(app.folded.contains(&1), "the other block folded too");
        app.press(4, 9);
        app.release(4, 9);
        assert!(!app.folded.contains(&1), "clicking again opened it");
        // A release on another row is a drag, not a click.
        app.press(4, 7);
        app.release(4, 9);
        assert!(app.folded.contains(&0), "the drag left the block alone");
    }

    /// The prompt is marked and ruled off; the reply is not.
    #[test]
    fn the_prompt_is_marked_and_ruled() {
        let mut app = app();
        app.push_entry(Entry::User("sửa hello.txt".into()));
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
        app.push_entry(Entry::User("quét dự án".into()));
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
        let lines = text(&app, 80);
        assert_eq!(
            lines.iter().filter(|line| line.starts_with("▾ ")).count(),
            1,
            "one summary line: {lines:?}"
        );
        assert_eq!(lines[0], "> quét dự án");
        for want in [
            "▾ Đã chạy 3 lệnh",
            "  ▾ ls .",
            "  ▾ grep fn main",
            "  ▾ read src/main.rs",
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

    /// A fenced block gets a sea-blue left bar.
    #[test]
    fn fenced_code_keeps_a_bar() {
        let mut app = app();
        app.push_streamed(OpenBlock::Assistant, "```\nfn main() {}\n```");
        let lines = text(&app, 80);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0], "│ fn main() {}");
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
        app.push_entry(Entry::User("hãy đọc file này và tóm tắt nội dung".into()));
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
}
