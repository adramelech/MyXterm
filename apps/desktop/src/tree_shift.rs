//! Sideways scrolling of the session tree (issue #448, erfaenda): when a name doesn't fit, a bar under the list (or a
//! sideways wheel) moves the names. The marks at the right edge (PROD, the environment, the open ring, a folder's
//! count) stay where they are: they must never scroll out of view.
//!
//! The rows keep their own width and an ellipsis at rest; [`Workspace::tree_shift`] px of each row's body are pushed
//! out on the left. How far it can go is measured once per change of the rows: the few names that look longest are
//! shaped, never all of them (10,000 rows), and a change of the sidebar's width only compares their widths.

use super::*;
use crate::session_tree::{self as st, Row};
use gpui::{DispatchPhase, DragMoveEvent, ScrollEvent, canvas};
use unicode_width::UnicodeWidthStr;

/// One press of Shift+Left / Shift+Right in the tree.
pub(super) const KEY_STEP: f32 = 40.0;

/// The bar's height, and the thumb's in it.
const BAR_H: f32 = 10.0;
const THUMB_H: f32 = 6.0;
const MIN_THUMB: f32 = 24.0;
/// The chevron slot and the glyph, the gap after them, the list's inset on both sides and the sidebar's border.
const PREFIX: f32 = 30.0 + 8.0;
const INSETS: f32 = 2.0 * 6.0 + 1.0;
/// The open ring's slot, the gaps and the row's right padding.
const TAIL: f32 = 8.0 + 6.0 + 8.0;

/// What the rows of generation `rows` need, whatever the sidebar's width.
pub(super) struct Needs {
    rows: u64,
    /// The rows that look longest: (estimated px, the name, the px beside it, the row's width once it was shaped).
    long: Vec<(f32, String, f32, Option<f32>)>,
    /// The width from which the address column cuts no name; `None`: not looked at (the sidebar was too narrow).
    addresses: Option<f32>,
}

#[derive(Default)]
pub(super) struct Shift {
    /// px pushed out on the left now, and at most.
    pub at: f32,
    pub max: f32,
    /// The address column is shown.
    pub addresses: bool,
    pub needs: Option<Needs>,
    /// Where on the thumb it was grabbed.
    grab: Option<f32>,
}

/// The thumb in a track `track` px long whose rows can move `max` px and are at `at`: (left, length).
fn thumb(track: f32, max: f32, at: f32) -> (f32, f32) {
    let w = (track * track / (track + max)).max(MIN_THUMB).min(track);
    ((track - w) * (at / max).clamp(0.0, 1.0), w)
}

struct ShiftBar;

struct NoPreview;

impl Render for NoPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// A row's body moved `shift` px to the left: `fill` adds the prefix and the name.
pub(super) fn body(
    shift: f32,
    indent: f32,
    fill: impl FnOnce(gpui::Div) -> gpui::Div,
) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .overflow_hidden()
        .child(fill(
            div()
                .flex_1()
                .min_w_0()
                .ml(px(-shift))
                .pl(px(indent))
                .flex()
                .items_center()
                .gap(px(8.0)),
        ))
}

impl Workspace {
    /// How far the names are pushed to the left now.
    pub(super) fn tree_shift(&self) -> f32 {
        self.tree.shift.at.min(self.tree.shift.max)
    }

    /// Works out how far the rows can move: what they need once per change of the rows, then for the sidebar's width.
    pub(super) fn measure_tree(&mut self, window: &Window) {
        let width = self.sidebar_w(window);
        let wide = width >= sidebar_tree::ADDRESS_MIN_SIDEBAR;
        let mut needs = match self.tree.shift.needs.take() {
            Some(n) if n.rows == self.tree.rows_gen && (!wide || n.addresses.is_some()) => n,
            _ => self.tree_needs(wide),
        };
        let mut most = 0.0f32;
        for (guess, name, beside, shaped) in &mut needs.long {
            if *guess > width {
                let px = *shaped.get_or_insert_with(|| text_w(window, name) + *beside);
                most = most.max(px);
            }
        }
        let max = (most - width).ceil();
        // A px or two is the shaping's rounding, not a name that is cut.
        self.tree.shift.max = if max > 2.0 { max } else { 0.0 };
        self.tree.shift.addresses = wide && needs.addresses.is_some_and(|n| width >= n);
        self.tree.shift.needs = Some(needs);
        self.tree.shift.at = self.tree_shift();
    }

    fn tree_needs(&self, with_addresses: bool) -> Needs {
        let mut long: st::Longest<(&str, f32)> = st::Longest::new();
        let mut addresses = 0.0f32;
        for row in &self.tree.rows {
            let depth = st::tree_depth(row).unwrap_or(0);
            // `beside`: every px of the row that isn't the name.
            let (name, beside, session) = match *row {
                Row::Folder { folder, .. } => {
                    let node = &self.tree.index.folders[folder as usize];
                    // The count, and "N prod" while collapsed.
                    let tail = 40.0 + if node.prod > 0 { 50.0 } else { 0.0 };
                    (node.name(), PREFIX + tail, None)
                }
                Row::Heading { folder, .. } => {
                    let node = &self.tree.index.folders[folder as usize];
                    // The gap and the least of the line after it, and the right padding.
                    (node.heading.as_deref().unwrap_or_default(), 24.0, None)
                }
                Row::Session { entry, .. }
                | Row::Favorite { entry }
                | Row::LocalSaved { entry } => {
                    let Some(e) = self.saved_entries().get(entry as usize) else {
                        continue;
                    };
                    let env = e
                        .environment
                        .as_deref()
                        .map_or(0.0, |v| 8.0 + 12.0 + 7.0 * v.width().min(12) as f32);
                    // The protocol tag, beside the name of a session with its own icon.
                    let tagged = crate::session_icons::row_glyph(e).1.is_some();
                    let tag = if tagged { 44.0 } else { 0.0 };
                    (e.name.as_str(), PREFIX + TAIL + env + tag, Some(e))
                }
                Row::SshConfig { entry } => {
                    let Some(e) = self.imported.get(entry as usize) else {
                        continue;
                    };
                    (e.name.as_str(), PREFIX + TAIL, Some(e))
                }
                _ => continue,
            };
            let beside = beside + INSETS + sidebar_tree::row_x0(depth);
            // The address column is shown only while every name and address fits beside the other (they share a row
            // in halves): a wider sidebar must never cut a name that a narrow one showed.
            if with_addresses && let Some(e) = session {
                let n = 8.0 * name.width() as f32;
                let pair = 2.0 * n.max(7.0 * e.label().width() as f32) + 8.0;
                addresses = addresses.max(pair + beside);
            }
            long.push(st::name_px(name) + beside, (name, beside));
        }
        Needs {
            rows: self.tree.rows_gen,
            long: long
                .top
                .into_iter()
                .map(|(px, (name, beside))| (px, name.to_string(), beside, None))
                .collect(),
            addresses: with_addresses.then_some(addresses),
        }
    }

    pub(super) fn set_tree_shift(&mut self, at: f32, cx: &mut Context<Self>) {
        let at = at.clamp(0.0, self.tree.shift.max);
        if at != self.tree.shift.at {
            self.tree.shift.at = at;
            cx.notify();
        }
    }

    /// Takes a sideways wheel over the list before the list does (it would scroll up and down with it). Drawn
    /// before the list, so its listener is the first.
    pub(super) fn tree_side_wheel(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ws = cx.weak_entity();
        let on = self.tree.shift.max > 0.0;
        canvas(
            |b, window, _| window.insert_hitbox(b, gpui::HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                if !on {
                    return;
                }
                let line = window.line_height();
                window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                        return;
                    }
                    let d = e.delta.pixel_delta(line);
                    // Shift with an up-and-down wheel is a sideways turn (macOS already sends it as one).
                    let dx = if d.x == px(0.0) && e.modifiers.shift {
                        d.y
                    } else {
                        d.x
                    };
                    if dx == px(0.0) || (dx == d.x && d.y.abs() > d.x.abs()) {
                        return;
                    }
                    let _ = ws.update(cx, |ws, cx| {
                        ws.set_tree_shift(ws.tree_shift() - f32::from(dx), cx)
                    });
                    cx.stop_propagation();
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// The bar under the list, while a name doesn't fit.
    pub(super) fn tree_shift_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let max = self.tree.shift.max;
        if max <= 0.0 {
            return None;
        }
        let track = self.sidebar_w(window) - INSETS;
        let (left, len) = thumb(track, max, self.tree_shift());
        let grabbed = self.tree.shift.grab.is_some();
        Some(
            div()
                .id("tree-shift")
                .debug_selector(|| "tree-shift".into())
                .flex_none()
                .relative()
                .mx(px(6.0))
                .h(px(BAR_H))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                        let x = f32::from(ev.position.x - ws.sidebar_x(window)) - 6.0;
                        if (left..=left + len).contains(&x) {
                            ws.tree.shift.grab = Some(x - left);
                        } else {
                            // Beside the thumb: one width toward the press.
                            let by = if x < left { -track } else { track };
                            ws.set_tree_shift(ws.tree_shift() + by, cx);
                        }
                        cx.notify();
                    }),
                )
                .on_drag(ShiftBar, |_, _, _, cx| cx.new(|_| NoPreview))
                .on_drag_move(cx.listener(move |ws, ev: &DragMoveEvent<ShiftBar>, _, cx| {
                    let Some(grab) = ws.tree.shift.grab else {
                        return;
                    };
                    let x = f32::from(ev.event.position.x - ev.bounds.left()) - grab;
                    let room = (track - len).max(1.0);
                    ws.set_tree_shift(x / room * max, cx);
                }))
                .capture_any_mouse_up(cx.listener(|ws, _, _, cx| {
                    if ws.tree.shift.grab.take().is_some() {
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .absolute()
                        .left(px(left))
                        .top(px((BAR_H - THUMB_H) / 2.0))
                        .w(px(len))
                        .h(px(THUMB_H))
                        .rounded(px(THUMB_H / 2.0))
                        .bg(c(if grabbed {
                            color::TEXT_SECONDARY
                        } else {
                            color::SEPARATOR_STRONG
                        })),
                ),
        )
    }
}

/// A name's width as the tree draws it.
fn text_w(window: &Window, text: &str) -> f32 {
    let mut font = gpui::font(theme::UI_FONT);
    font.weight = FontWeight::MEDIUM;
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: c(color::TEXT),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line =
        window
            .text_system()
            .shape_line(text.to_string().into(), px(size::UI_TEXT), &[run], None);
    f32::from(line.width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thumb_covers_the_track_from_end_to_end() {
        let (l, w) = thumb(200.0, 200.0, 0.0);
        assert_eq!((l, w), (0.0, 100.0));
        assert_eq!(thumb(200.0, 200.0, 200.0).0, 100.0);
        assert_eq!(thumb(200.0, 100_000.0, 0.0).1, MIN_THUMB);
    }
}
