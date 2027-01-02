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
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, ScrollEvent, ScrollHandle,
    Stateful, StatefulInteractiveElement, Styled, Window, canvas, div, fill, point, px, size,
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
    /// Tab to a control out of sight scrolls to it.
    watch: crate::reveal::Watch,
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

/// Page Up or Page Down for what `handle` scrolls.
pub fn by_page(handle: &ScrollHandle, down: bool) {
    let page = (handle.bounds().size.height - px(24.0)).max(px(24.0));
    let at = handle.offset();
    let y = if down { at.y - page } else { at.y + page };
    handle.set_offset(point(at.x, y.clamp(-handle.max_offset().y, px(0.0))));
}

/// What one frame of the bar needs: the strip, the track and the thumb (window px).
struct Frame {
    hitbox: Hitbox,
    /// The whole page, above everything in it and below whatever is drawn over the page (sheets, menus, toasts):
    /// the wheel's fallback asks it whether the pointer is over the page and not covered (BUG-123).
    page: Hitbox,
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
        self.wrap_in(div().size_full(), page)
    }

    /// [`PageScroll::wrap`] in an `outer` block sized by its caller (a flex item that shrinks, a capped width):
    /// `page` fills it.
    pub fn wrap_in(&self, outer: Div, page: Stateful<Div>) -> gpui::AnyElement {
        self.over(outer, page.track_scroll(&self.handle))
    }

    /// The bar for a virtualized list, which tracks `list` itself: see [`PageScroll::over`].
    pub fn of_list(list: &gpui::UniformListScrollHandle) -> PageScroll {
        PageScroll {
            handle: list.0.borrow().base_handle.clone(),
            ..PageScroll::default()
        }
    }

    /// The bar over `page`, which already tracks [`PageScroll::handle`].
    pub fn over(&self, outer: Div, page: impl IntoElement) -> gpui::AnyElement {
        let bar = self.clone();
        crate::reveal::region(outer, &self.handle)
            .relative()
            .child(page)
            .child(
                // Laid out after the page, so the handle already holds this frame's size and position.
                canvas(
                    {
                        let bar = bar.clone();
                        move |_, window, cx| {
                            bar.watch.look(window, cx);
                            bar.prepaint(window)
                        }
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
            page: window.insert_hitbox(b, HitboxBehavior::Normal),
            track_top: f32::from(b.top()) + INSET,
            track,
            thumb,
            view,
            max,
            offset,
            right: b.right(),
        })
    }

    /// BUG-123 (QA B28): a wheel turned anywhere over the page moves it. GPUI moves a scroll container only when the
    /// wheel event reaches the container's own listener with the pointer on its hitbox; anything in the page that
    /// stops the event or covers the page's hitbox (an `occlude`d block, a handler that stops propagation) leaves
    /// the page where it was, which QA saw on parts of Updates, Credentials and Run on hosts. Here the page notes its
    /// offset before the event goes through the page (capture phase) and, once the event is done, moves the page
    /// itself by the same amount if nothing did. Never over a sheet, menu or toast drawn over the page (`page` is
    /// below them), and once only: when GPUI moved the page, this does nothing.
    fn paint_wheel(&self, page: Hitbox, max: f32, window: &mut Window) {
        let handle = self.handle.clone();
        let line = window.line_height();
        let win = window.window_handle();
        window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || !page.should_handle_scroll(window) {
                return;
            }
            // As GPUI's own listener for a container that scrolls up and down only: the vertical turn, or the
            // sideways one (Shift+wheel) when there is no vertical part.
            let d = e.delta.pixel_delta(line);
            let dy = f32::from(if d.y != px(0.0) { d.y } else { d.x });
            if dy == 0.0 {
                return;
            }
            let before = handle.offset();
            let handle = handle.clone();
            cx.defer(move |cx| {
                if handle.offset() != before {
                    return; // the page's own listener moved it
                }
                let y = f32::from(before.y);
                let to = (y + dy).clamp(-max, 0.0);
                if to != y {
                    handle.set_offset(point(before.x, px(to)));
                    let _ = win.update(cx, |_, window, _| window.refresh());
                }
            });
        });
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
        self.paint_wheel(f.page, max, window);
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
            // BUG-123: a drag ends when the button is no longer held, even if its release never reached the page
            // (released over a sheet that stops it, outside the window, or lost on the way through a remote desktop).
            // Before, the page went on following the pointer and undid every wheel turn at the next move.
            if bar.drag.get().is_some() && e.pressed_button != Some(MouseButton::Left) {
                bar.drag.set(None);
                window.refresh();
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

/// The bar over a list or block that has no [`PageScroll`] of its own: a sheet's rows, a card's preview, a panel's
/// list. Its state lives as long as the element is drawn. `id` names that state; `outer` is sized by the caller as the
/// block was before.
pub fn block(id: &'static str, outer: Div, page: Stateful<Div>) -> Barred {
    let page = Page::Block(Box::new(page));
    Barred { id, outer, page }
}

/// [`block`] for one that tracks `handle` already.
pub fn tracked(
    id: &'static str,
    outer: Div,
    handle: &ScrollHandle,
    page: impl IntoElement,
) -> Barred {
    let page = Page::Tracked(handle.clone(), page.into_any_element());
    Barred { id, outer, page }
}

/// [`block`] for a virtualized list that nothing tracks.
pub fn rows(id: &'static str, outer: Div, list: gpui::UniformList) -> Barred {
    let page = Page::Rows(Box::new(list));
    Barred { id, outer, page }
}

/// [`block`] for a virtualized list that tracks `handle` already.
pub fn tracked_rows(
    id: &'static str,
    outer: Div,
    handle: &gpui::UniformListScrollHandle,
    list: impl IntoElement,
) -> Barred {
    let handle = handle.0.borrow().base_handle.clone();
    tracked(id, outer, &handle, list)
}

/// Free room at the right of rows that have buttons there, so the bar's strip never covers one.
pub const ROOM: f32 = HIT;

enum Page {
    Block(Box<Stateful<Div>>),
    Rows(Box<gpui::UniformList>),
    Tracked(ScrollHandle, gpui::AnyElement),
}

/// See [`block`].
#[derive(IntoElement)]
pub struct Barred {
    id: &'static str,
    outer: Div,
    page: Page,
}

impl gpui::RenderOnce for Barred {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        type Kept = (PageScroll, gpui::UniformListScrollHandle);
        let kept = window.use_keyed_state(self.id, cx, |_, _| Kept::default());
        let (mut bar, list) = kept.read(cx).clone();
        match self.page {
            Page::Block(page) => bar.wrap_in(self.outer, *page),
            Page::Rows(page) => {
                bar.handle = list.0.borrow().base_handle.clone();
                bar.over(self.outer, page.track_scroll(&list))
            }
            Page::Tracked(handle, page) => {
                bar.handle = handle;
                bar.over(self.outer, page)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sheet's list and a virtual list, twenty rows of 20 px in 100 px: each has a thumb at its right edge, dragging
    /// it to the end shows the last row, and the bar keeps its grip from one frame to the next.
    #[gpui::test]
    fn a_list_in_a_sheet_has_a_bar_that_can_be_dragged(cx: &mut gpui::TestAppContext) {
        use gpui::{InteractiveElement, Modifiers};
        struct Sheet(ScrollHandle, gpui::UniformListScrollHandle);
        impl gpui::Render for Sheet {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let list = div().id("l").w_full().h(px(100.0)).overflow_y_scroll();
                let list = list.track_scroll(&self.0);
                let list = list.children((0..20).map(|_| div().h(px(20.0))));
                let many = gpui::uniform_list("u", 20, |r, _, _| {
                    r.map(|_| div().h(px(20.0))).collect::<Vec<_>>()
                });
                let many = many.w_full().h(px(100.0)).track_scroll(&self.1);
                let outer = || div().w(px(200.0)).flex().flex_col();
                div()
                    .child(tracked("l-bar", outer(), &self.0, list))
                    .child(tracked_rows("u-bar", outer(), &self.1, many))
            }
        }
        let (plain, many) = (ScrollHandle::new(), gpui::UniformListScrollHandle::new());
        let (_, cx) = cx.add_window_view(|_, _| Sheet(plain.clone(), many.clone()));
        cx.run_until_parked();
        let many = many.0.borrow().base_handle.clone();
        for (handle, top) in [(plain, 0.0), (many, 100.0)] {
            let bar = PageScroll {
                handle: handle.clone(),
                ..Default::default()
            };
            let at = bar.thumb_centre().expect("a thumb");
            assert!(f32::from(at.x) > 190.0 && f32::from(at.y) > top, "{at:?}");
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
            for step in [30.0, 200.0] {
                let to = point(at.x, at.y + px(step));
                cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
                cx.run_until_parked();
            }
            assert_eq!(f32::from(handle.offset().y), -300.0);
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        }
    }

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

    use gpui::prelude::FluentBuilder;

    /// A page with what QA's pages have and worse: a plain header, a block whose wheel handler stops the event, a
    /// block that covers the page (`occlude`), then a long body; optionally a sheet over the whole page.
    struct TestPage {
        scroll: PageScroll,
        sheet: bool,
    }

    impl gpui::Render for TestPage {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            use gpui::InteractiveElement;
            let page = div()
                .id("page")
                .size_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .child(div().flex_none().h(px(60.0)).child("Header"))
                .child(
                    div()
                        .id("swallows")
                        .flex_none()
                        .h(px(80.0))
                        .on_scroll(|_, _, cx| cx.stop_propagation()),
                )
                .child(div().flex_none().h(px(80.0)).occlude())
                .child(div().flex_none().h(px(1500.0)));
            div()
                .size_full()
                .relative()
                .child(self.scroll.wrap(page))
                .when(self.sheet, |d| {
                    d.child(div().absolute().inset_0().occlude())
                })
        }
    }

    fn page(
        cx: &mut gpui::TestAppContext,
        sheet: bool,
    ) -> (PageScroll, &mut gpui::VisualTestContext) {
        let scroll = PageScroll::new();
        let s = scroll.clone();
        let (_, cx) = cx.add_window_view(move |_, _| TestPage { scroll: s, sheet });
        cx.simulate_resize(size(px(400.0), px(300.0)));
        cx.run_until_parked();
        assert!(
            scroll.handle.max_offset().y > px(1000.0),
            "the page scrolls"
        );
        (scroll, cx)
    }

    fn wheel(cx: &mut gpui::VisualTestContext, y: f32, lines: f32) {
        use gpui::{Modifiers, ScrollDelta, TouchPhase};
        let at = point(px(150.0), px(y));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Lines(point(0.0, lines)),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    fn reset(s: &PageScroll, cx: &mut gpui::VisualTestContext) {
        s.handle.set_offset(point(px(0.0), px(0.0)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    /// REG-179 (BUG-123): the wheel moves the page by the same amount over its header, over a block whose handler
    /// stops the wheel event and over a block that covers the page, never twice; and it scrolls back up there too.
    #[gpui::test]
    fn the_wheel_moves_the_page_whatever_is_under_the_pointer(cx: &mut gpui::TestAppContext) {
        let (s, cx) = page(cx, false);
        wheel(cx, 30.0, -3.0);
        let step = s.handle.offset().y;
        assert!(step < px(0.0), "over the header ({step:?})");
        for (y, what) in [
            (100.0, "a block that stops the wheel"),
            (180.0, "a covering block"),
        ] {
            reset(&s, cx);
            wheel(cx, y, -3.0);
            assert_eq!(
                s.handle.offset().y,
                step,
                "over {what}: the same step, once"
            );
            wheel(cx, y, 3.0);
            assert_eq!(s.handle.offset().y, px(0.0), "over {what}: and back up");
            wheel(cx, y, 3.0);
            assert_eq!(
                s.handle.offset().y,
                px(0.0),
                "over {what}: never above the top"
            );
        }
    }

    /// REG-179: a sheet drawn over the page keeps the wheel: the page underneath stays put.
    #[gpui::test]
    fn a_sheet_over_the_page_keeps_the_wheel(cx: &mut gpui::TestAppContext) {
        let (s, cx) = page(cx, true);
        for y in [30.0, 100.0, 180.0, 250.0] {
            wheel(cx, y, -3.0);
            assert_eq!(s.handle.offset().y, px(0.0), "at y {y}");
        }
    }

    /// REG-179: a thumb drag whose release never arrives ends at the next move without the button; after that the
    /// wheel moves the page and moving the pointer doesn't undo it.
    #[gpui::test]
    fn a_drag_without_its_release_ends_and_the_wheel_still_works(cx: &mut gpui::TestAppContext) {
        use gpui::Modifiers;
        let (s, cx) = page(cx, false);
        let thumb = s.thumb_centre().expect("a thumb");
        cx.simulate_mouse_move(thumb, None, Modifiers::none());
        cx.simulate_mouse_down(thumb, MouseButton::Left, Modifiers::none());
        let to = point(thumb.x, thumb.y + px(40.0));
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        cx.run_until_parked();
        let dragged = s.handle.offset().y;
        assert!(dragged < px(0.0), "the drag moved the page");
        // No release: the pointer moves on with no button held, then the wheel.
        cx.simulate_mouse_move(point(px(150.0), px(250.0)), None, Modifiers::none());
        wheel(cx, 250.0, -3.0);
        let wheeled = s.handle.offset().y;
        assert!(wheeled < dragged, "the wheel moved the page ({wheeled:?})");
        cx.simulate_mouse_move(point(px(150.0), px(20.0)), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            s.handle.offset().y,
            wheeled,
            "moving the pointer leaves the page where the wheel put it"
        );
    }
}
