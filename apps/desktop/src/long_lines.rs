//! Long lines without wrapping in a pane (TERM-146): the switch, the bar at the bottom, the wheel and the keys. What the
//! joined view shows is `myxterm_terminal`'s (`long_lines.rs`); this only moves it.
//!
//! The bar lies in the padding below the last row, never over text, and is there only while a line is longer than the
//! pane. The grid never changes its size for it.

use super::{
    Palette, SB_HIT, SB_INSET, SB_MIN_THUMB, Snapshot, TerminalView, autoscroll_lines, fill, gsize,
    lit, point, px,
};
use crate::ToggleLongLines;
use gpui::{
    App, Bounds, Context, DispatchPhase, Entity, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    ScrollEvent, Window,
};
use myxterm_terminal::Sideways;
use std::sync::atomic::{AtomicBool, Ordering};

/// Settings > Terminal: what a pane does until it is told otherwise.
static DEFAULT: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_default(on: bool) {
    DEFAULT.store(on, Ordering::Relaxed);
}

/// The key-context flag of a terminal whose view can move sideways: the default keys work only there.
pub(crate) const CONTEXT: &str = "long_lines";

const HEIGHT: f32 = 4.0;
/// While the pointer is over it or drags it: still inside the padding.
const HEIGHT_HOVER: f32 = 6.0;
/// The strip at the bottom edge that takes the pointer.
const HIT: f32 = 8.0;

#[derive(Default)]
pub(super) struct SideBar {
    /// Parts of a column the wheel has not moved yet.
    acc: f32,
    hover: bool,
    /// Dragging the thumb: how far from its left end it is held.
    drag: Option<f32>,
}

/// The thumb in a track `track` px long: (left, width). `None` if everything fits.
fn thumb(s: Sideways, cols: usize, track: f32) -> Option<(f32, f32)> {
    let more = s.total.checked_sub(cols).filter(|m| *m > 0)?;
    if track <= 0.0 {
        return None;
    }
    let w = (track * cols as f32 / s.total as f32)
        .max(SB_MIN_THUMB)
        .min(track);
    Some(((track - w) * (s.offset as f32 / more as f32).min(1.0), w))
}

/// The first column shown with the thumb's left end at `left`: the inverse of [`thumb`].
fn column_for(s: Sideways, cols: usize, left: f32, track: f32, w: f32) -> usize {
    let travel = track - w;
    if travel <= 0.0 {
        return 0;
    }
    let more = s.total.saturating_sub(cols) as f32;
    ((left / travel).clamp(0.0, 1.0) * more).round() as usize
}

/// (left, length) of the track: up to the strip of the vertical bar.
fn track(b: Bounds<Pixels>) -> (f32, f32) {
    let w = f32::from(b.size.width) - SB_INSET - SB_HIT;
    (f32::from(b.left()) + SB_INSET, w)
}

pub(super) fn paint(
    snapshot: &Snapshot,
    palette: &Palette,
    bounds: Bounds<Pixels>,
    wide: bool,
    window: &mut Window,
) {
    let (left, len) = track(bounds);
    let Some((x, w)) = (snapshot.sideways).and_then(|s| thumb(s, snapshot.cols.into(), len)) else {
        return;
    };
    let h = if wide { HEIGHT_HOVER } else { HEIGHT };
    let rect = Bounds::new(
        point(px(left + x), bounds.bottom() - px(h)),
        gsize(px(w), px(h)),
    );
    let colour = if wide {
        palette.scrollbar_active
    } else {
        palette.scrollbar
    };
    window.paint_quad(fill(rect, lit(colour)).corner_radii(px(h / 2.0)));
}

/// While the thumb is held: follows the pointer anywhere in the window.
pub(super) fn follow_drag(view: &Entity<TerminalView>, window: &mut Window) {
    let v = view.clone();
    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx: &mut App| {
        if phase == DispatchPhase::Bubble {
            v.update(cx, |v, cx| v.side_drag_to(ev.position.x, cx));
        }
    });
    let v = view.clone();
    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx: &mut App| {
        if phase == DispatchPhase::Bubble {
            v.update(cx, |v, cx| {
                v.side.drag = None;
                cx.notify();
            });
        }
    });
}

impl TerminalView {
    /// Room for more scrollback (Settings > Terminal > Lines to scroll back).
    pub(crate) fn keep_more(&self, lines: usize) {
        self.session.keep_more(lines);
    }

    /// Whether this pane is to show long lines without wrapping: its own switch, else the setting.
    pub(crate) fn long_lines(&self) -> bool {
        self.long_lines
            .unwrap_or_else(|| DEFAULT.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(crate) fn set_long_lines_for_test(&mut self) {
        self.long_lines = Some(true);
    }

    #[cfg(test)]
    pub(crate) fn long_lines_shown_for_test(&self) -> bool {
        self.session.sideways().is_some()
    }

    /// Before each frame: the setting may have changed, or the session is a new one (a reconnect).
    pub(super) fn apply_long_lines(&mut self) {
        let on = self.long_lines();
        if self.session.long_lines() != on {
            self.session.set_long_lines(on);
            // The cells under the pointer are others now.
            self.damage_carry = true;
        }
    }

    pub(super) fn toggle_long_lines(
        &mut self,
        _: &ToggleLongLines,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = !self.long_lines();
        self.long_lines = Some(on);
        self.apply_long_lines();
        self.side = SideBar::default();
        cx.notify();
        if !on {
            return;
        }
        let note = if self.session.sideways().is_some() {
            myxterm_l10n::tr!(
                "Long lines are not wrapped here. Move sideways with the trackpad, Shift and the wheel, or the bar at the bottom."
            )
        } else {
            myxterm_l10n::tr!(
                "Long lines will not be wrapped here once the program gives back the whole screen or the mouse."
            )
        };
        self.say(note, cx);
    }

    /// Half a pane to the left or right (the commands).
    pub(super) fn step_sideways(&mut self, right: bool, cx: &mut Context<Self>) {
        let half = i64::from(self.session.size().cols / 2).max(1);
        self.move_sideways(if right { half } else { -half }, cx);
    }

    fn move_sideways(&mut self, columns: i64, cx: &mut Context<Self>) -> bool {
        let moved = self.session.scroll_sideways(columns);
        if moved {
            // The link under the pointer is another one now.
            self.damage_carry = true;
            cx.notify();
        }
        moved
    }

    /// The wheel or the trackpad: whether the turn was a sideways one and is taken.
    pub(super) fn wheel_sideways(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        let d = ev.delta.pixel_delta(self.cell.1);
        let shift = ev.modifiers.shift;
        if !(shift || d.x.abs() > d.y.abs()) || self.session.sideways().is_none() {
            self.side.acc = 0.0;
            return false;
        }
        // Shift+wheel comes as a vertical or as a horizontal turn, depending on the system.
        let d = if d.x == px(0.0) { d.y } else { d.x };
        let step = f32::from(d) / f32::from(self.cell.0);
        if !step.is_finite() {
            return true;
        }
        self.side.acc += step;
        let whole = self.side.acc.trunc();
        self.side.acc -= whole;
        if whole != 0.0 && self.move_sideways(-(whole as i64), cx) && self.selecting {
            let (col, row, side) = self.grid_cell_clamped(ev.position);
            self.session.selection_update(col, row, side);
        }
        true
    }

    /// Columns to move for a selection drag at `pos`, past the left or the right end of the grid.
    pub(super) fn autoscroll_columns(&self, pos: Point<Pixels>) -> i64 {
        let Some(b) = self.bounds.filter(|_| self.session.sideways().is_some()) else {
            return 0;
        };
        let cell = f32::from(self.cell.0);
        let grid = f32::from(self.session.size().cols) * cell;
        let x = f32::from(pos.x - b.origin.x - self.pad.0);
        -2 * i64::from(autoscroll_lines(x, grid, cell))
    }

    fn side_thumb(&self) -> Option<(Sideways, usize, f32, f32, f32, f32)> {
        let (left, len) = track(self.bounds?);
        let (s, cols) = (self.session.sideways()?, self.session.size().cols.into());
        let (x, w) = thumb(s, cols, len)?;
        Some((s, cols, left, len, x, w))
    }

    pub(super) fn side_near(&self, pos: Point<Pixels>) -> bool {
        self.bounds.is_some_and(|b| {
            let (left, len) = track(b);
            let (x, y) = (f32::from(pos.x) - left, f32::from(b.bottom() - pos.y));
            (0.0..=len).contains(&x) && (0.0..=HIT).contains(&y)
        }) && self.side_thumb().is_some()
    }

    pub(super) fn side_set_hover(&mut self, near: bool, cx: &mut Context<Self>) {
        if self.side.hover != near {
            self.side.hover = near;
            cx.notify();
        }
    }

    pub(super) fn side_held(&self) -> bool {
        self.side.drag.is_some()
    }

    pub(super) fn side_wide(&self) -> bool {
        self.side.hover || self.side_held()
    }

    /// A press on the bar: takes the thumb, or moves by a pane towards the press.
    pub(super) fn side_mouse_down(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        self.side.drag = None;
        let Some((_, cols, left, _, x, w)) = self.side_thumb().filter(|_| self.side_near(pos))
        else {
            return false;
        };
        let at = f32::from(pos.x) - left;
        if at >= x && at <= x + w {
            self.side.drag = Some(at - x);
        } else {
            let page = cols as i64;
            self.move_sideways(if at < x { -page } else { page }, cx);
        }
        self.side.hover = true;
        cx.notify();
        true
    }

    fn side_drag_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some((s, cols, left, len, _, w)) = self.side_thumb() else {
            return;
        };
        if let Some(grab) = self.side.drag {
            let to = column_for(s, cols, f32::from(x) - left - grab, len, w);
            self.move_sideways(to as i64 - s.offset as i64, cx);
        }
    }
}

#[cfg(test)]
#[path = "long_lines_tests.rs"]
mod tests;
