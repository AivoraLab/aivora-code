use super::*;

pub(crate) const SPLASH_MS: u128 = 8000;

const WAVE_START_MS: u128 = 2400;
const WAVE_END_MS: u128 = 4600;

fn hash(x: i32, y: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^ (h >> 16)
}

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Half-block pixel canvas: each terminal cell holds two pixels.
pub(crate) struct Canvas {
    w: usize,
    h: usize, // pixel rows = cell rows * 2
    pub(crate) px: Vec<Option<Rgb>>,
}

impl Canvas {
    pub(crate) fn new(w: u16, rows: u16) -> Self {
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
    pub(crate) fn spans(&self) -> Vec<Vec<Span<'static>>> {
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
pub(crate) enum SharkState {
    Idle,
    Thinking,
    Working,
    Done,
    Error,
    Sleeping,
}

pub(crate) fn draw_shark(cv: &mut Canvas, ox: i32, oy: i32, state: SharkState, t: f32) {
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

pub(crate) fn draw_splash(frame: &mut Frame, version: &str, ms: u128, t: f32) {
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
