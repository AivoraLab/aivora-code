//! Mouse geography: which screen area a click landed in.
//!
//! Every frame registers its areas, and a mouse event is resolved against the
//! last frame's registry. Nothing here knows what the areas contain — it maps a
//! cell to a name, and the event loop decides what a press on that name means.
//!
//! A frame registers its areas and a hit test walks them in reverse, so the
//! region drawn last is the one asked first: what sits on top answers. Four
//! names are all this surface needs — the transcript, the composer, the approval
//! panel that takes the composer's place, and the `/` list above it.

use ratatui::layout::Rect;

/// Rows the wheel moves per notch.
pub const WHEEL_STEP: i32 = 3;

/// What a press landed on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    /// The transcript: selects text, folds a block header.
    Chat,
    /// The composer: types, follows the caret.
    Composer,
    /// The approval panel, which takes the composer's place.
    Approval,
    /// The `/` completion list above the composer.
    Completion,
}

/// What the pointer is over, when it is over something that answers a click.
///
/// Only the regions a reader can act on: a pointer over the transcript or the
/// composer is over nothing, and saying so is what keeps a move inside one
/// region from repainting the frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Hover {
    /// The `← sessions` hint at the left of the footer.
    SessionsLink,
    /// The `ctx` gauge at the right of it.
    Gauge,
    /// The model's name on the composer's top border, which opens the `/model`
    /// panel.
    ModelTitle,
    /// The pinned prompt over the top of the page.
    Pin,
    /// The `Esc close` foot of the `/context` dock, which is the one button that
    /// dock offers.
    ContextClose,
    /// One of the places a dock answers a press in, by index into the targets
    /// that dock registered for this frame: a button of the "Select Model" foot,
    /// or a row of its form.
    PanelKey(u8),
    /// One button of the `/skills` dock's foot, by index into that panel's
    /// `footer_acts`. Only the buttons are targets here: a skill row is a
    /// reading with a `●`/`○` button on it, and the mark answers a press by its
    /// own column rather than taking a tint the way a button does.
    SkillsKey(u8),
    /// One button of the `/mcp` dock's foot, by index into that panel's
    /// `footer_acts`. A server row is a reading with a `[x]`/`[ ]` button on it, and
    /// the mark answers a press by its own column rather than taking a tint the way a
    /// button does — the same bargain the skills dock makes.
    McpKey(u8),
    /// One button of the `/settings` dock's foot, by index into that panel's
    /// `footer_acts`. A setting row is a reading with a value on its right, and it
    /// answers a press by choosing and then by changing rather than by taking a tint
    /// the way a button does — the same bargain the other two docks make.
    SettingsKey(u8),
    /// One of the three answers to the plan the agent offered, by index into the
    /// panel's own choice order. The plan itself, its steps and its keys are a
    /// reading: only the three buttons take a tint, so a pointer crossing the plan
    /// cannot light up a word that answers nothing.
    PlanKey(u8),
    /// A folder row of the Sessions page.
    Folder(u16),
    /// A session row of it.
    Session(u16),
    /// A row of its preview, where a run of steps folds.
    Preview(u16),
    /// The approval mode on the composer's top border, right of the separator.
    /// A press turns the ring the same way `Shift+Tab` does, so the label that
    /// says what the gate will let through is also the way to change it.
    ModeTitle,
    /// The thinking level beside the model's name. A press walks it a step;
    /// the name itself still opens the panel, so the two must stay apart.
    ThinkingTitle,
    /// The `Ctrl+C huỷ` button at the end of the running line: a press stops
    /// the turn the way the key does.
    CancelRun,
    /// The `↓ Jump to bottom` chip above the composer, which the frame draws
    /// only while the reader is scrolled away from the tail. A press makes the
    /// trip `End` makes: back to the last line, with follow on again.
    JumpToBottom,
    /// The `≡ x/y` plan bar at the top of the loading tier, while the run holds a
    /// todo list. A press opens the checklist under it, and a press on the open
    /// bar folds it away again — the trip `Ctrl+T` makes.
    TodoBar,
    /// The `Enter chèn ngay` button of the queue strip: a press steers the head
    /// of the queue into the running turn.
    QueueSteer,
    /// The `Ctrl+C huỷ tin cuối` button of it: a press drops the tail.
    QueueDrop,
    /// One queued message, by index into the queue: a press removes that one.
    QueueRow(u8),
}

/// The tint a click target takes under the pointer: a soft slate behind it, so
/// the text reads brighter than its neighbours without the row moving.
pub(crate) fn hover_style() -> ratatui::style::Style {
    use ratatui::style::{Color, Style};
    Style::default()
        .bg(Color::Rgb(38, 47, 58))
        .fg(Color::Rgb(240, 249, 255))
}

/// The same tint with the accent colour on the glyph that names the target —
/// the arrow, the gauge, the pin — so the eye lands on what was pointed at.
pub(crate) fn hover_accent() -> ratatui::style::Style {
    hover_style().fg(ratatui::style::Color::Rgb(56, 214, 238))
}

/// The areas of the last frame, in paint order.
///
/// Later registrations win: a panel drawn over the composer takes the click,
/// which is the same rule the screen follows.
#[derive(Debug, Default)]
pub struct Regions {
    entries: Vec<(Rect, Target)>,
}

impl Regions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the previous frame. Called once per draw, before anything is
    /// registered, so a closed popup cannot keep a click alive.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn register(&mut self, area: Rect, target: Target) {
        if area.is_empty() {
            return;
        }
        self.entries.push((area, target));
    }

    /// The target under a cell, last drawn first.
    pub fn hit(&self, x: u16, y: u16) -> Option<Target> {
        self.entries
            .iter()
            .rev()
            .find(|(area, _)| contains(*area, x, y))
            .map(|(_, target)| *target)
    }
}

/// Rect::contains wants a `Position`; this keeps the call sites terse. The
/// surface also asks it about the two panels it paints over the page — the pin
/// and the footer's link — which are not registered regions.
pub(crate) fn contains(area: Rect, x: u16, y: u16) -> bool {
    x >= area.x && x < area.right() && y >= area.y && y < area.bottom()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u16, y: u16, w: u16, h: u16) -> Rect {
        Rect::new(x, y, w, h)
    }

    #[test]
    fn a_hit_lands_in_the_area_that_owns_the_cell() {
        let mut regions = Regions::new();
        regions.register(rect(0, 0, 40, 10), Target::Chat);
        regions.register(rect(0, 10, 40, 3), Target::Composer);
        regions.register(rect(0, 13, 40, 1), Target::Approval);

        assert_eq!(regions.hit(4, 4), Some(Target::Chat));
        assert_eq!(regions.hit(4, 10), Some(Target::Composer));
        assert_eq!(regions.hit(4, 12), Some(Target::Composer), "last row");
        assert_eq!(regions.hit(4, 13), Some(Target::Approval));
        assert_eq!(regions.hit(4, 14), None, "outside every area");
        assert_eq!(regions.hit(40, 4), None, "one column past the right edge");
    }

    #[test]
    fn the_last_registration_wins() {
        let mut regions = Regions::new();
        regions.register(rect(0, 0, 40, 20), Target::Chat);
        regions.register(rect(2, 5, 10, 3), Target::Completion);
        assert_eq!(regions.hit(6, 6), Some(Target::Completion));
        assert_eq!(regions.hit(20, 6), Some(Target::Chat));
    }

    #[test]
    fn clearing_drops_the_previous_frame() {
        let mut regions = Regions::new();
        regions.register(rect(0, 0, 40, 10), Target::Chat);
        regions.clear();
        assert_eq!(regions.hit(4, 4), None);
    }

    #[test]
    fn empty_areas_are_not_registered() {
        let mut regions = Regions::new();
        regions.register(rect(0, 0, 0, 0), Target::Completion);
        assert_eq!(regions.hit(0, 0), None);
    }
}
