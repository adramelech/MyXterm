//! Issue #342 step 3 (TAB_DETACH_342 §8, Fable M8): a dragged tab leaves its window.
//!
//! - Released outside every MyXterm window: it opens in a window of its own there.
//! - Released over another MyXterm window: it goes to that one.
//! - "New window" at the end of the tab strip, there only during such a drag: the way with a maximized window, and the
//!   only one on Wayland, where a program doesn't learn where its windows are.
//!
//! The window the drag started in gets the mouse until the button is up, also outside of it; GPUI hands a drag to no
//! other window. So everything is decided there, at the release. The moves are those of the tab menu: nothing
//! reconnects.

use super::strips::{MAIN_STRIP, WinId};
use super::tab_menu_view::DraggedTab;
use super::*;
use gpui::{AnyWindowHandle, Bounds, DragMoveEvent, Pixels, Point};
use myxterm_l10n::tr;

/// How far outside the window (px) a release must be: a slip over the edge while sorting tabs moves nothing.
const MARGIN: f32 = 24.0;
/// Where the new window's top left corner is, seen from the pointer: the pointer is on its tab strip.
const GRAB: (f32, f32) = (90.0, 14.0);

/// Whether `p` is more than [`MARGIN`] outside a window of `size`.
pub(super) fn far_outside(p: Point<Pixels>, size: gpui::Size<Pixels>) -> bool {
    let (x, y) = (f32::from(p.x), f32::from(p.y));
    x < -MARGIN
        || y < -MARGIN
        || x >= f32::from(size.width) + MARGIN
        || y >= f32::from(size.height) + MARGIN
}

/// The window at `p` among `wins` (all in one coordinate system). `front`: the windows from front to back, where the
/// system says; without it two at the same place can't be told apart, and none is taken.
fn window_at<T: PartialEq + std::marker::Copy>(
    p: Point<Pixels>,
    wins: &[(T, Bounds<Pixels>)],
    front: Option<&[T]>,
) -> Option<T> {
    let here: Vec<T> = wins
        .iter()
        .filter(|(_, b)| b.contains(&p))
        .map(|(w, _)| *w)
        .collect();
    match front {
        Some(order) => order.iter().find(|w| here.contains(w)).copied(),
        None => (here.len() == 1).then(|| here[0]),
    }
}

/// Windows gives each window's place in units of that window's own scale; everywhere else they share one.
fn unit(window: &Window, cx: &App) -> f32 {
    if crate::platform::IS_WINDOWS {
        window.scale_factor() / myxterm_ui_scale::current(cx)
    } else {
        1.0
    }
}

fn times(p: Point<Pixels>, k: f32) -> Point<Pixels> {
    gpui::point(p.x * k, p.y * k)
}

impl Workspace {
    /// Follows a tab drag of the window whose root is `root`, outside of it too.
    pub(super) fn follow_tab_drag(root: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        root.on_drag_move(
            cx.listener(|ws, ev: &DragMoveEvent<DraggedTab>, window, cx| {
                let away = !crate::platform::wayland()
                    && far_outside(ev.event.position, window.viewport_size());
                if let Some(d) = &mut ws.tab_drag
                    && d.away != away
                {
                    d.away = away;
                    cx.notify();
                }
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|ws, ev: &gpui::MouseUpEvent, window, cx| {
                ws.tab_released_outside(ev.position, window, cx)
            }),
        )
    }

    /// "New window", at the end of strip `s` while one of its tabs that can have a window of its own is dragged.
    pub(super) fn new_window_target(
        &self,
        s: usize,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let drag = self.tab_drag.as_ref().filter(|_| cx.has_active_drag())?;
        let i = self.tab_index(drag.key)?;
        if self.strip_of(i) != s || self.new_window_blocked(i).is_some() {
            return None;
        }
        let lit =
            |s: gpui::StyleRefinement| s.bg(c(color::SELECTED)).border_color(c(color::ACCENT));
        Some(
            div()
                .id("tab-new-window")
                .debug_selector(|| "tab-new-window".into())
                .occlude()
                .absolute()
                .right(px(4.0))
                .top(px(3.0))
                .bottom(px(3.0))
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(size::R_MD))
                .bg(c(color::RAISED))
                .border_1()
                .border_color(c(color::CONTROL_BORDER))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .when(drag.away, |d| {
                    d.bg(c(color::SELECTED)).border_color(c(color::ACCENT))
                })
                .drag_over::<DraggedTab>(move |style, _, _, _| lit(style))
                .on_drop(cx.listener(|ws, d: &DraggedTab, window, cx| {
                    ws.tab_drag = None;
                    if let Some(i) = ws.tab_index(d.key) {
                        ws.move_tab_to_new_window(i, window, cx);
                    }
                }))
                .child(icon("desktop", 14.0, color::TEXT_SECONDARY))
                .child(tr!(ctx = "drop a tab here", "New window")),
        )
    }

    /// The button went up outside the window the drag is in.
    fn tab_released_outside(
        &mut self,
        p: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::platform::wayland()
            || !cx.has_active_drag()
            || !far_outside(p, window.viewport_size())
        {
            return;
        }
        let Some(i) = self.tab_drag.take().and_then(|d| self.tab_index(d.key)) else {
            return;
        };
        cx.notify();
        // On the screen, in the units of this window.
        let u = myxterm_ui_scale::current(cx);
        let at = window.bounds().origin + myxterm_ui_scale::point_to_os(p, u);
        match self.other_window_at(times(at, unit(window, cx)), window, cx) {
            Some(win) => self.move_tab_to_window(i, win, window, cx),
            None => self.move_tab_to_new_window_at(
                i,
                Some(at - gpui::point(px(GRAB.0), px(GRAB.1))),
                window,
                cx,
            ),
        }
    }

    /// The other MyXterm window at `p` of the screen.
    fn other_window_at(&self, p: Point<Pixels>, window: &Window, cx: &mut App) -> Option<WinId> {
        let here = window.window_handle();
        let mut wins: Vec<(AnyWindowHandle, Bounds<Pixels>)> = Vec::new();
        for s in 0..self.strips.len() {
            let handle = if s == MAIN_STRIP {
                Some(self.main)
            } else {
                self.strips[s].handle
            };
            let Some(h) = handle.filter(|h| *h != here) else {
                continue;
            };
            let place = h.update(cx, |_, w, cx| {
                let (b, k) = (w.bounds(), unit(w, cx));
                Bounds::new(
                    times(b.origin, k),
                    gpui::size(b.size.width * k, b.size.height * k),
                )
            });
            if let Ok(b) = place {
                wins.push((h, b));
            }
        }
        let front = cx.window_stack();
        let h = window_at(p, &wins, front.as_deref())?;
        if h == self.main {
            return Some(WinId::MAIN);
        }
        self.strip_of_handle(h).map(|s| self.strips[s].win)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    fn b(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn a_slip_over_the_edge_is_not_outside() {
        let s = size(px(800.0), px(600.0));
        for (x, y, out) in [
            (400.0, 300.0, false),
            (400.0, -20.0, false),
            (400.0, -25.0, true),
            (823.0, 300.0, false),
            (824.0, 300.0, true),
            (-30.0, 700.0, true),
        ] {
            assert_eq!(far_outside(point(px(x), px(y)), s), out, "{x} {y}");
        }
    }

    #[test]
    fn the_front_window_takes_it_and_an_unclear_one_does_not() {
        let wins = [
            (1, b(0.0, 0.0, 500.0, 500.0)),
            (2, b(300.0, 0.0, 500.0, 500.0)),
        ];
        let at = |x: f32, front: Option<&[i32]>| window_at(point(px(x), px(100.0)), &wins, front);
        assert_eq!(at(100.0, None), Some(1));
        assert_eq!(
            at(400.0, None),
            None,
            "both, and nobody says which is in front"
        );
        assert_eq!(at(400.0, Some(&[2, 1])), Some(2));
        assert_eq!(at(400.0, Some(&[1, 2])), Some(1));
        assert_eq!(at(400.0, Some(&[1])), Some(1), "2 is minimized");
        assert_eq!(at(900.0, Some(&[1, 2])), None);
    }
}
