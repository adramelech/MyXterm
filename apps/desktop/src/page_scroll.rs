//! The tool pages' scrollbar (BUG-110, QA B27; issues #175 and #203): Settings, Updates, Workspaces, About, Tunnels,
//! Credentials, SSH keys, Network tools and Run on hosts.
//!
//! GPUI's `overflow_y_scroll` moves a page with the wheel but draws no bar, so on a small window nothing showed that
//! the page went on, and there was nothing to drag. Each page now gets the terminal's overlay bar (issue #175): a
//! thumb over the page's right edge, never part of the layout. It is shown whenever the page is taller than its
//! area (no timer, so a page at rest costs nothing), is wider while pointed at or dragged, follows the pointer when
//! dragged, and a press on the track above or below it moves the page by one screen.
//!
//! The scroll position lives in the page's own [`ScrollHandle`] (not in GPUI's per-element state), so the page keeps
//! it from one frame to the next whatever else the window redraws, and tests can read it.

use crate::theme::{c, color};
use gpui::{
    App, Bounds, DispatchPhase, Div, Hitbox, HitboxBehavior, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, ScrollHandle, Stateful,
    StatefulInteractiveElement, Styled, Window, canvas, div, fill, point, px, size,
};
use std::cell::Cell;
use std::rc::Rc;

/// The thumb's width at rest and while pointed at or dragged; its gap to the page's edge and the track's ends.
const WIDTH: f32 = 6.0;
const WIDTH_HOVER: f32 = 10.0;
const INSET: f32 = 2.0;
/// The strip at the right edge that takes presses and drags (wider than the thumb, easy to hit).
const HIT: f32 = 14.0;
const MIN_THUMB: f32 = 24.0;

/// A page's scroll position and its bar.
#[derive(Clone, Default)]
pub struct PageScroll {
    pub handle: ScrollHandle,
    hover: Rc<Cell<bool>>,
    /// Dragging the thumb: where on it (px from its top) it was grabbed.
    drag: Rc<Cell<Option<f32>>>,
}

/// The thumb in a track `track` px tall, for a page area `view` px tall whose content scrolls `max` px, at `offset`
/// (0 at the top, `-max` at the bottom): (top, height) in px from the track's top. `None` when nothing scrolls.
pub fn thumb(view: f32, max: f32, offset: f32, track: f32) -> Option<(f32, f32)> {
    if !(max >= 1.0 && view > 0.0 && track > 0.0) {
        return None;
    }
    let h = (track * view / (view + max))
        .max(MIN_THUMB.min(track))
        .min(track);
    let frac = (-offset / max).clamp(0.0, 1.0);
    Some(((track - h) * frac, h))
}

/// The page offset that puts the thumb's top `top` px below the track's top.
pub fn offset_at(top: f32, thumb_h: f32, track: f32, max: f32) -> f32 {
    let room = track - thumb_h;
    if room <= 0.0 {
        return 0.0;
    }
    -(top / room).clamp(0.0, 1.0) * max
}

/// What one frame of the bar needs: the strip, the track and the thumb (window px).
struct Frame {
    hitbox: Hitbox,
    track_top: f32,
    track: f32,
    thumb: (f32, f32),
    view: f32,
    max: f32,
    offset: f32,
    right: Pixels,
}

impl PageScroll {
    pub fn new() -> PageScroll {
        PageScroll::default()
    }

    /// `page`: the page's scroll container (an id, `size_full`, `overflow_y_scroll`). Returns it with its scroll
    /// position kept in [`PageScroll::handle`] and the bar over its right edge.
    pub fn wrap(&self, page: Stateful<Div>) -> gpui::AnyElement {
        let bar = self.clone();
        div()
            .relative()
            .size_full()
            .child(page.track_scroll(&self.handle))
            .child(
                // Laid out after the page, so the handle already holds this frame's size and position.
                canvas(
                    {
                        let bar = bar.clone();
                        move |_, window, _| bar.prepaint(window)
                    },
                    move |_, frame, window, cx| {
                        if let Some(frame) = frame {
                            bar.paint(frame, window, cx);
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element()
    }

    fn prepaint(&self, window: &mut Window) -> Option<Frame> {
        let b = self.handle.bounds();
        let view = f32::from(b.size.height);
        let max = f32::from(self.handle.max_offset().y);
        let offset = f32::from(self.handle.offset().y);
        let track = view - 2.0 * INSET;
        let Some(thumb) = thumb(view, max, offset, track) else {
            self.hover.set(false);
            self.drag.set(None);
            return None;
        };
        let strip = Bounds::new(
            point(b.right() - px(HIT), b.top()),
            size(px(HIT), b.size.height),
        );
        Some(Frame {
            hitbox: window.insert_hitbox(strip, HitboxBehavior::Normal),
            track_top: f32::from(b.top()) + INSET,
            track,
            thumb,
            view,
            max,
            offset,
            right: b.right(),
        })
    }

    fn paint(&self, f: Frame, window: &mut Window, _cx: &mut App) {
        let wide = self.hover.get() || self.drag.get().is_some();
        let w = if wide { WIDTH_HOVER } else { WIDTH };
        let rect = Bounds::new(
            point(f.right - px(INSET + w), px(f.track_top + f.thumb.0)),
            size(px(w), px(f.thumb.1)),
        );
        let role = if wide {
            color::TEXT_SECONDARY
        } else {
            color::SEPARATOR_STRONG
        };
        window.paint_quad(fill(rect, c(role)).corner_radii(px(w / 2.0)));

        let (hitbox, track_top, track, (t, h)) = (f.hitbox.clone(), f.track_top, f.track, f.thumb);
        let (view, max, offset) = (f.view, f.max, f.offset);
        let bar = self.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || e.button != MouseButton::Left
                || !hitbox.is_hovered(window)
            {
                return;
            }
            let y = f32::from(e.position.y) - track_top;
            if y >= t && y <= t + h {
                bar.drag.set(Some(y - t));
            } else {
                // The track: one screen toward the press.
                let step = if y < t { view } else { -view };
                let to = (offset + step).clamp(-max, 0.0);
                bar.handle.set_offset(point(bar.handle.offset().x, px(to)));
            }
            bar.hover.set(true);
            window.refresh();
            cx.stop_propagation();
        });
        let (bar, hitbox) = (self.clone(), f.hitbox);
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if let Some(grab) = bar.drag.get() {
                let top = f32::from(e.position.y) - track_top - grab;
                let to = offset_at(top, h, track, max);
                bar.handle.set_offset(point(bar.handle.offset().x, px(to)));
                window.refresh();
                cx.stop_propagation();
                return;
            }
            let near = hitbox.is_hovered(window);
            if near != bar.hover.get() {
                bar.hover.set(near);
                window.refresh();
            }
        });
        let bar = self.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, _| {
            if phase == DispatchPhase::Bubble
                && e.button == MouseButton::Left
                && bar.drag.take().is_some()
            {
                window.refresh();
            }
        });
    }

    /// Tests: the thumb's centre in window px, if a bar is drawn.
    #[cfg(test)]
    pub fn thumb_centre(&self) -> Option<gpui::Point<Pixels>> {
        let b = self.handle.bounds();
        let view = f32::from(b.size.height);
        let track = view - 2.0 * INSET;
        let (t, h) = thumb(
            view,
            f32::from(self.handle.max_offset().y),
            f32::from(self.handle.offset().y),
            track,
        )?;
        Some(point(
            b.right() - px(INSET + WIDTH / 2.0),
            b.top() + px(INSET + t + h / 2.0),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thumb_follows_the_page_and_back() {
        // Nothing to scroll: no bar.
        assert_eq!(thumb(500.0, 0.0, 0.0, 496.0), None);
        assert_eq!(thumb(500.0, 0.4, 0.0, 496.0), None);
        // A page twice the area: a thumb half the track, at the top, then at the bottom.
        let (t, h) = thumb(500.0, 500.0, 0.0, 496.0).unwrap();
        assert_eq!((t, h), (0.0, 248.0));
        let (t, _) = thumb(500.0, 500.0, -500.0, 496.0).unwrap();
        assert_eq!(t, 248.0);
        // A very long page keeps a thumb big enough to grab.
        let (_, h) = thumb(500.0, 50_000.0, 0.0, 496.0).unwrap();
        assert_eq!(h, MIN_THUMB);
        // Dragging the thumb to a place gives the offset that draws it there.
        for off in [0.0, -125.0, -250.0, -500.0] {
            let (t, h) = thumb(500.0, 500.0, off, 496.0).unwrap();
            assert!((offset_at(t, h, 496.0, 500.0) - off).abs() < 0.01, "{off}");
        }
        // Past either end: clamped to the page.
        assert_eq!(offset_at(-50.0, 248.0, 496.0, 500.0), 0.0);
        assert_eq!(offset_at(1000.0, 248.0, 496.0, 500.0), -500.0);
    }
}
