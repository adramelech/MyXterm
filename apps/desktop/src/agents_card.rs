//! The rules of an approval card (MCP-001 step 3c, design `MCP_STEP3_UI.md` 1.5, review M1, M2, M8, S2). Pure: the
//! view measures, the workspace knows the overlays, and these functions decide; no GPUI context, so every rule has a
//! unit test.
//!
//! - **Presented** (M2) is one predicate: the window is active, the agent tab is selected, the identity line, the
//!   whole command viewport and the button row lie inside the pane, and nothing is painted over them. Anything else
//!   is hidden, and the service refuses a decision on a hidden card.
//! - **Approve** works only once the card is armed (the service's delay since the last presentation), the command has
//!   been read to its end when it overflows (M1), and through a deliberate action: a click, or the approve chord with
//!   focus inside the card's pane and not in the note field. Enter and Space never approve (M8).
//! - **Approve and allow again** is offered only where the service allows repeats and the command is plain ASCII that
//!   fits without scrolling (S2), and never on the chord.

use gpui::{Bounds, Pixels, px};
use std::time::{Duration, Instant};

/// Why a card is not presented now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hidden {
    WindowInactive,
    TabNotSelected,
    /// Not laid out yet (the first frame of the tab).
    NotLaidOut,
    /// Part of the card lies outside the pane: "Make the window larger to decide".
    TooSmall,
    /// A menu, sheet, palette, toast or another overlay is painted over part of it.
    Covered,
}

/// The narrowest command viewport the card decides in: every drawn piece of a line is at most
/// [`crate::agents_card_text::PIECE`] characters, so this width always holds one piece and nothing is cut at the edge.
pub(crate) const MIN_COMMAND_W: f32 = 200.0;

/// Where the card was drawn, in window coordinates: the whole card (nothing may cover any of it, review S1) and its
/// decisive parts (each must lie inside the pane).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Layout {
    pub pane: Bounds<Pixels>,
    pub card: Bounds<Pixels>,
    pub identity: Bounds<Pixels>,
    pub command: Bounds<Pixels>,
    /// The file block, on a card that has one: an approval given while "changed since" is off screen is what the
    /// block is there to prevent (MCP_SCRIPT_FILES 8).
    pub file: Option<Bounds<Pixels>>,
    pub buttons: Bounds<Pixels>,
}

fn inside(outer: &Bounds<Pixels>, inner: &Bounds<Pixels>) -> bool {
    inner.size.width > Pixels::ZERO
        && inner.size.height > Pixels::ZERO
        && inner.origin.x >= outer.origin.x
        && inner.origin.y >= outer.origin.y
        && inner.origin.x + inner.size.width <= outer.origin.x + outer.size.width
        && inner.origin.y + inner.size.height <= outer.origin.y + outer.size.height
}

fn overlaps(a: &Bounds<Pixels>, b: &Bounds<Pixels>) -> bool {
    a.origin.x < b.origin.x + b.size.width
        && b.origin.x < a.origin.x + a.size.width
        && a.origin.y < b.origin.y + b.size.height
        && b.origin.y < a.origin.y + a.size.height
}

/// The one presentation predicate (M2). `covers` is every overlay painted above the tab content this frame (full
/// window sheets as the window's bounds).
pub(crate) fn presence(
    window_active: bool,
    tab_selected: bool,
    layout: Option<&Layout>,
    covers: &[Bounds<Pixels>],
) -> Result<(), Hidden> {
    if !window_active {
        return Err(Hidden::WindowInactive);
    }
    if !tab_selected {
        return Err(Hidden::TabNotSelected);
    }
    let l = layout.ok_or(Hidden::NotLaidOut)?;
    let parts = [l.identity, l.command, l.buttons];
    if !parts.iter().chain(&l.file).all(|p| inside(&l.pane, p))
        || l.command.size.width < px(MIN_COMMAND_W)
    {
        return Err(Hidden::TooSmall);
    }
    if covers.iter().any(|c| overlaps(c, &l.card)) {
        return Err(Hidden::Covered);
    }
    Ok(())
}

/// Where keyboard focus is when the approve chord is pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Focus {
    /// Inside the agent tab's pane, outside the note field.
    Card,
    /// In the reject note field: typing there never approves.
    Note,
    /// Anywhere else (another tab, the sidebar, a sheet).
    Elsewhere,
}

/// Why Approve does nothing now. Shown as the button's disabled reason; never a countdown (M8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Blocked {
    Hidden(Hidden),
    /// Presented less than the arming delay ago: armed again at this instant.
    Arming(Instant),
    /// The command scrolls and the human has not reached its end.
    ReadToEnd,
}

/// One shown card's state in the view. Created when a card comes to the front and dropped when it leaves; the card
/// itself never changes while shown.
#[derive(Debug, Clone)]
pub(crate) struct CardState {
    pub armed_after: Duration,
    /// The start of the current presentation, if presented now.
    presented_at: Option<Instant>,
    /// Whether the command block scrolls (it is taller than its viewport).
    pub overflow: bool,
    /// Whether a human scroll has reached the end of the command (stays true once reached).
    pub read_to_end: bool,
    /// The service's answer to the last refused decision, one line on the card (M8).
    pub refusal: Option<String>,
}

impl CardState {
    pub(crate) fn new(armed_after: Duration) -> Self {
        Self {
            armed_after,
            presented_at: None,
            overflow: false,
            read_to_end: false,
            refusal: None,
        }
    }

    /// The predicate's verdict this frame. Returns `Some(true)` on a transition into presented and `Some(false)` on a
    /// transition out: the caller reports exactly those to the service (`card_presented` / `card_hidden`).
    pub(crate) fn observe(&mut self, presented: bool, now: Instant) -> Option<bool> {
        match (self.presented_at.is_some(), presented) {
            (false, true) => {
                self.presented_at = Some(now);
                Some(true)
            }
            (true, false) => {
                self.presented_at = None;
                Some(false)
            }
            _ => None,
        }
    }

    pub(crate) fn is_presented(&self) -> bool {
        self.presented_at.is_some()
    }

    /// The command block was measured: it overflows when its content is taller than its viewport.
    pub(crate) fn measured(&mut self, overflow: bool) {
        self.overflow = overflow;
    }

    /// A human scroll moved the command block; `at_end` when its last line is in view.
    pub(crate) fn scrolled(&mut self, at_end: bool) {
        self.read_to_end |= at_end;
    }

    /// When the arming delay ends for the current presentation; the view sets one one-shot timer for it.
    pub(crate) fn armed_at(&self) -> Option<Instant> {
        self.presented_at.map(|t| t + self.armed_after)
    }

    /// Whether a click on Approve may go to the service now.
    pub(crate) fn approve_ready(
        &self,
        hidden: Option<Hidden>,
        now: Instant,
    ) -> Result<(), Blocked> {
        if let Some(h) = hidden {
            return Err(Blocked::Hidden(h));
        }
        let Some(armed) = self.armed_at() else {
            return Err(Blocked::Hidden(Hidden::NotLaidOut));
        };
        if now < armed {
            return Err(Blocked::Arming(armed));
        }
        if self.overflow && !self.read_to_end {
            return Err(Blocked::ReadToEnd);
        }
        Ok(())
    }

    /// The approve chord (⌘/Ctrl+Enter): only with focus in the card's pane, never in the note, and only when a click
    /// would work too.
    pub(crate) fn chord_approves(
        &self,
        focus: Focus,
        hidden: Option<Hidden>,
        now: Instant,
    ) -> bool {
        focus == Focus::Card && self.approve_ready(hidden, now).is_ok()
    }

    /// Whether to offer **Approve and allow again…** (S2).
    pub(crate) fn offers_repeat(&self, repeat_allowed: bool, non_ascii: usize) -> bool {
        repeat_allowed && non_ascii == 0 && !self.overflow
    }
}

/// What a key press in the card does. Enter and Space never approve (M8); the chord is the only key path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyAct {
    Approve,
    /// ⌘/Ctrl+Backspace: the keyboard path to Reject (3c recheck).
    Reject,
    /// ⌘/Ctrl+I: check the command's file, or show it once it was checked. Shares no key with Approve, so no slip of a
    /// finger turns looking into approving (code review R2 S1).
    File,
    Nothing,
}

/// The key rule: `key` as GPUI names it, `platform` for ⌘ (macOS) or Ctrl (elsewhere).
pub(crate) fn key_act(key: &str, platform: bool, control: bool, shift: bool, alt: bool) -> KeyAct {
    let chord = if cfg!(target_os = "macos") {
        platform && !control
    } else {
        control && !platform
    };
    match key {
        "enter" if chord && !shift && !alt => KeyAct::Approve,
        "i" if chord && !shift && !alt => KeyAct::File,
        "backspace" if chord && !shift && !alt => KeyAct::Reject,
        _ => KeyAct::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn layout() -> Layout {
        Layout {
            pane: b(200.0, 40.0, 800.0, 600.0),
            card: b(208.0, 36.0, 784.0, 600.0),
            identity: b(200.0, 40.0, 800.0, 24.0),
            command: b(212.0, 380.0, 776.0, 160.0),
            file: Some(b(212.0, 545.0, 776.0, 40.0)),
            buttons: b(212.0, 590.0, 776.0, 32.0),
        }
    }

    #[test]
    fn presented_needs_the_window_the_tab_and_a_laid_out_card() {
        let l = layout();
        assert_eq!(presence(true, true, Some(&l), &[]), Ok(()));
        assert_eq!(
            presence(false, true, Some(&l), &[]),
            Err(Hidden::WindowInactive)
        );
        assert_eq!(
            presence(true, false, Some(&l), &[]),
            Err(Hidden::TabNotSelected)
        );
        assert_eq!(presence(true, true, None, &[]), Err(Hidden::NotLaidOut));
    }

    #[test]
    fn every_decisive_part_must_lie_inside_the_pane() {
        for cut in 0..4 {
            let mut l = layout();
            let part = match cut {
                0 => &mut l.identity,
                1 => &mut l.command,
                2 => l.file.as_mut().unwrap(),
                _ => &mut l.buttons,
            };
            // One pixel past the pane's bottom edge.
            part.origin.y = px(40.0 + 600.0 - 10.0);
            part.size.height = px(11.0);
            assert_eq!(
                presence(true, true, Some(&l), &[]),
                Err(Hidden::TooSmall),
                "part {cut}"
            );
        }
        let mut l = layout();
        l.command.size.height = px(0.0);
        assert_eq!(
            presence(true, true, Some(&l), &[]),
            Err(Hidden::TooSmall),
            "collapsed"
        );
    }

    /// One case per kind of overlay the workspace draws: a menu over the buttons, the palette over the command, a
    /// toast over the identity line, a full-window sheet over everything. An overlay beside the card is fine.
    #[test]
    fn any_overlay_on_a_decisive_part_hides_the_card() {
        let l = layout();
        let menu = b(700.0, 560.0, 220.0, 120.0);
        let palette = b(300.0, 300.0, 600.0, 120.0);
        let toast = b(600.0, 30.0, 380.0, 60.0);
        let sheet = b(0.0, 0.0, 1200.0, 800.0);
        for (name, o) in [
            ("menu", menu),
            ("palette", palette),
            ("toast", toast),
            ("sheet", sheet),
        ] {
            assert_eq!(
                presence(true, true, Some(&l), &[o]),
                Err(Hidden::Covered),
                "{name}"
            );
        }
        let beside = b(0.0, 0.0, 190.0, 800.0);
        let right = b(1000.0, 0.0, 200.0, 800.0);
        assert_eq!(presence(true, true, Some(&l), &[beside, right]), Ok(()));
        // S1: the lines between the command and the buttons (saved passwords, legacy algorithms) count too.
        let facts = b(600.0, 560.0, 100.0, 20.0);
        assert_eq!(
            presence(true, true, Some(&l), &[facts]),
            Err(Hidden::Covered),
            "facts"
        );
        // M3 (code review): a viewport too narrow for one piece of a line fails closed.
        let mut narrow = l;
        narrow.command.size.width = px(MIN_COMMAND_W - 1.0);
        assert_eq!(
            presence(true, true, Some(&narrow), &[]),
            Err(Hidden::TooSmall),
            "too narrow"
        );
        // Touching edges do not overlap.
        let touching = b(212.0, -14.0, 776.0, 50.0);
        assert_eq!(presence(true, true, Some(&l), &[touching]), Ok(()));
    }

    #[test]
    fn transitions_are_reported_once_each_way() {
        let t0 = Instant::now();
        let mut s = CardState::new(Duration::from_millis(800));
        assert_eq!(s.observe(false, t0), None);
        assert_eq!(s.observe(true, t0), Some(true));
        assert_eq!(
            s.observe(true, t0 + Duration::from_millis(5)),
            None,
            "no repeat per frame"
        );
        assert_eq!(s.observe(false, t0), Some(false));
        assert_eq!(s.observe(false, t0), None);
    }

    #[test]
    fn approve_waits_for_the_arming_delay_of_each_presentation() {
        let t0 = Instant::now();
        let d = Duration::from_millis(800);
        let mut s = CardState::new(d);
        assert_eq!(
            s.approve_ready(None, t0),
            Err(Blocked::Hidden(Hidden::NotLaidOut)),
            "never presented"
        );
        s.observe(true, t0);
        assert_eq!(
            s.approve_ready(None, t0 + d / 2),
            Err(Blocked::Arming(t0 + d))
        );
        assert_eq!(s.approve_ready(None, t0 + d), Ok(()));
        assert_eq!(
            s.approve_ready(Some(Hidden::Covered), t0 + d),
            Err(Blocked::Hidden(Hidden::Covered))
        );
        // Hidden and shown again: the delay starts over.
        let t1 = t0 + Duration::from_secs(5);
        s.observe(false, t1);
        s.observe(true, t1);
        assert_eq!(s.approve_ready(None, t1), Err(Blocked::Arming(t1 + d)));
    }

    #[test]
    fn a_long_command_must_be_read_to_its_end() {
        let t0 = Instant::now();
        let mut s = CardState::new(Duration::ZERO);
        s.observe(true, t0);
        s.measured(true);
        assert_eq!(s.approve_ready(None, t0), Err(Blocked::ReadToEnd));
        s.scrolled(false);
        assert_eq!(s.approve_ready(None, t0), Err(Blocked::ReadToEnd));
        s.scrolled(true);
        s.scrolled(false);
        assert_eq!(
            s.approve_ready(None, t0),
            Ok(()),
            "reaching the end once is enough"
        );
    }

    #[test]
    fn the_chord_works_only_from_the_card_and_never_from_the_note() {
        let t0 = Instant::now();
        let mut s = CardState::new(Duration::ZERO);
        s.observe(true, t0);
        assert!(s.chord_approves(Focus::Card, None, t0));
        assert!(!s.chord_approves(Focus::Note, None, t0));
        assert!(!s.chord_approves(Focus::Elsewhere, None, t0));
        assert!(!s.chord_approves(Focus::Card, Some(Hidden::Covered), t0));
    }

    #[test]
    fn enter_and_space_never_approve() {
        let (cmd, ctrl) = if cfg!(target_os = "macos") {
            ((true, false), (false, true))
        } else {
            ((false, true), (true, false))
        };
        assert_eq!(
            key_act("enter", cmd.0, cmd.1, false, false),
            KeyAct::Approve
        );
        assert_eq!(
            key_act("enter", false, false, false, false),
            KeyAct::Nothing
        );
        assert_eq!(
            key_act("space", cmd.0, cmd.1, false, false),
            KeyAct::Nothing
        );
        assert_eq!(
            key_act("space", false, false, false, false),
            KeyAct::Nothing
        );
        assert_eq!(
            key_act("enter", cmd.0, cmd.1, true, false),
            KeyAct::Nothing,
            "shift never approves"
        );
        assert_eq!(key_act("i", cmd.0, cmd.1, false, false), KeyAct::File);
        for (key, shift, alt) in [("i", true, false), ("i", false, true)] {
            assert_eq!(key_act(key, cmd.0, cmd.1, shift, alt), KeyAct::Nothing);
        }
        assert_eq!(key_act("i", false, false, false, false), KeyAct::Nothing);
        assert_eq!(key_act("i", ctrl.0, ctrl.1, false, false), KeyAct::Nothing);
        assert_eq!(
            key_act("enter", cmd.0, cmd.1, false, true),
            KeyAct::Nothing,
            "alt"
        );
        assert_eq!(
            key_act("enter", ctrl.0, ctrl.1, false, false),
            KeyAct::Nothing,
            "the other modifier"
        );
        assert_eq!(
            key_act("enter", true, true, false, false),
            KeyAct::Nothing,
            "both"
        );
        assert_eq!(
            key_act("backspace", cmd.0, cmd.1, false, false),
            KeyAct::Reject
        );
        assert_eq!(
            key_act("backspace", false, false, false, false),
            KeyAct::Nothing
        );
        assert_eq!(
            key_act("escape", cmd.0, cmd.1, false, false),
            KeyAct::Nothing
        );
    }

    #[test]
    fn allow_again_only_for_plain_commands_that_fit() {
        let mut s = CardState::new(Duration::ZERO);
        assert!(s.offers_repeat(true, 0));
        assert!(
            !s.offers_repeat(false, 0),
            "PROD or not allowed by the service"
        );
        assert!(!s.offers_repeat(true, 1), "outside ASCII");
        s.measured(true);
        assert!(!s.offers_repeat(true, 0), "overflowing");
    }
}
