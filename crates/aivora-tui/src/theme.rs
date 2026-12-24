use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Rgb(pub(crate) u8, pub(crate) u8, pub(crate) u8);

impl Rgb {
    pub(crate) fn lerp(self, other: Rgb, t: f32) -> Rgb {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
        Rgb(
            mix(self.0, other.0),
            mix(self.1, other.1),
            mix(self.2, other.2),
        )
    }
    pub(crate) fn color(self) -> Color {
        Color::Rgb(self.0, self.1, self.2)
    }
}

pub(crate) const SKY_TOP: Rgb = Rgb(4, 8, 20);
pub(crate) const SKY_LOW: Rgb = Rgb(10, 42, 66);
pub(crate) const SEA_TOP: Rgb = Rgb(14, 116, 144);
pub(crate) const SEA_DEEP: Rgb = Rgb(6, 62, 96);
pub(crate) const SAND: Rgb = Rgb(232, 197, 141);
pub(crate) const SAND_DARK: Rgb = Rgb(196, 154, 96);
pub(crate) const FOAM: Rgb = Rgb(240, 253, 255);
pub(crate) const CORAL: Rgb = Rgb(255, 107, 74);
pub(crate) const CYAN: Rgb = Rgb(56, 214, 238);

// Transcript palette: one ocean family, so the whole surface reads as one
// scene instead of a pile of default terminal colours.
pub(crate) const USER_TEXT: Rgb = Rgb(226, 244, 255);
pub(crate) const ASSIST_TEXT: Rgb = Rgb(240, 249, 255);
pub(crate) const NOTE: Rgb = Rgb(148, 163, 184);
pub(crate) const TOOL_NAME: Rgb = Rgb(56, 214, 238);
pub(crate) const TOOL_DETAIL: Rgb = Rgb(148, 163, 184);
pub(crate) const OK: Rgb = Rgb(134, 239, 172);
pub(crate) const ERR: Rgb = Rgb(252, 165, 165);
pub(crate) const CODE_TEXT: Rgb = Rgb(165, 243, 252);
/// The prompt marker and the rule under it: warm, so a turn starts clearly.
pub(crate) const PROMPT: Rgb = Rgb(251, 146, 60);
/// The key a hint names, inside a sentence that is otherwise muted: a soft blue,
/// so the eye finds what to press without the sentence becoming a warning. Pale
/// enough to read on a dark page, and quieter than the cyan the tool names use.
pub(crate) const HINT_KEY: Rgb = Rgb(125, 211, 252);
pub(crate) const RULE: Rgb = Rgb(30, 64, 88);
/// The group summary line and its vertical bar: present, never loud.
pub(crate) const GROUP: Rgb = Rgb(148, 163, 184);
pub(crate) const GROUP_BAR: Rgb = Rgb(51, 85, 110);
/// Reasoning text, kept apart from the reply by being lighter and italic.
pub(crate) const THOUGHT_TEXT: Rgb = Rgb(125, 211, 252);
/// The `↓ Jump to bottom` chip above the composer: a dark slate fill, so it
/// reads as a button laid on the page rather than as a line of the transcript,
/// and a lighter one under the pointer, so the chip answers the hand before it
/// is pressed.
pub(crate) const PILL_BG: Rgb = Rgb(51, 65, 85);
pub(crate) const PILL_BG_HOVER: Rgb = Rgb(82, 100, 124);
/// The chip's words: white, which a fill this dark carries without a second
/// colour doing the work.
pub(crate) const PILL_TEXT: Rgb = Rgb(248, 250, 252);
/// A drag-selection: deep sea behind the text, which is left bright enough to
/// read through the highlight.
pub(crate) const SELECT_BG: Rgb = Rgb(12, 74, 110);
pub(crate) const SELECT_TEXT: Rgb = Rgb(240, 249, 255);
