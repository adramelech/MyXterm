//! Tab, Shift+Tab or an arrow key moved focus to a control that is scrolled out of sight: its page scrolls there, by the
//! least that shows it (WCAG 2.2 "focus not obscured"; review OPEN_IN_RUNNING_464_R1, question 2). One mechanism for
//! every page, instead of code each page has to remember (BUG-180 was the sign-in card's).
//!
//! It acts once per move of the focus, never per frame: a page that redraws, a wheel that scrolls the control away, a
//! click, a closing sheet or a window that comes back leave the scroll position alone. At rest nothing is recorded and
//! nothing is added to any element. The steps:
//!
//! 1. [`Watch::look`], in the page's frame: focus is somewhere else than in the last frame, and the last key was a
//!    navigation key. So one more frame is drawn, with [`WANTED`] on;
//! 2. in that frame every control ([`mark`]) and text field ([`field`]) notes where it is drawn;
//! 3. [`RevealFocused`] goes through the focused control and what contains it: the control says where it is, a row
//!    ([`row`]) widens that to itself, each scrolling region ([`region`]) from the inside out moves just enough.

use gpui::{
    AnyWindowHandle, App, Bounds, FocusHandle, InteractiveElement, KeystrokeEvent, ParentElement,
    Pixels, ScrollHandle, StatefulInteractiveElement, Styled, WeakFocusHandle, Window, canvas,
    point, px,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

gpui::actions!(
    myxterm,
    [
        /// Sent to the focused control by this module only.
        RevealFocused
    ]
);

/// Kept free around the control: its focus ring, and a little of what comes next.
const MARGIN: f32 = 12.0;

thread_local! {
    /// The last key pressed moves focus.
    static MOVED: Cell<bool> = const { Cell::new(false) };
    /// The window whose next frame notes where its controls are.
    static WANTED: Cell<Option<AnyWindowHandle>> = const { Cell::new(None) };
    /// Where the focused control is, on its way through the regions around it.
    static AT: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
}

/// Notes which keys move focus. Once, at start.
pub(crate) fn watch_keys(cx: &mut App) {
    cx.intercept_keystrokes(|ev: &KeystrokeEvent, _, _| {
        let k = &ev.keystroke;
        let m = k.modifiers;
        let moves = matches!(k.key.as_str(), "tab" | "up" | "down" | "left" | "right");
        MOVED.set(moves && !(m.control || m.alt || m.platform));
    })
    .detach();
}

/// A page's memory of the focus it saw in its last frame; `None` before the first.
#[derive(Clone, Default)]
pub(crate) struct Watch(Rc<RefCell<Option<Option<WeakFocusHandle>>>>);

impl Watch {
    /// Call in the prepaint of every frame that draws the page.
    pub(crate) fn look(&self, window: &mut Window, cx: &mut App) {
        let now = Some(window.focused(cx).map(|h| h.downgrade()));
        let before = self.0.replace(now.clone());
        if WANTED.get() == Some(window.window_handle()) {
            // Everybody's place is known once this frame is drawn.
            window.defer(cx, send);
        } else if before.is_some()
            && before != now
            && MOVED.get()
            && window.last_input_was_keyboard()
        {
            window.defer(cx, |window, _| {
                WANTED.set(Some(window.window_handle()));
                window.refresh();
            });
        }
    }
}

/// The program gave the keyboard to a control that has to be in sight (a new line of a box that is higher than its
/// pane): the pages around it scroll there, as after Tab.
pub(crate) fn ask(window: &mut Window) {
    WANTED.set(Some(window.window_handle()));
    window.refresh();
}

fn send(window: &mut Window, cx: &mut App) {
    if WANTED.take().is_none() {
        return;
    }
    // A text field has put itself in `AT` already.
    if let Some(h) = window.focused(cx) {
        h.dispatch_action(&RevealFocused, window, cx);
    }
    #[cfg(test)]
    tests::SHOWN.set(AT.get());
    AT.set(None);
}

/// A control Tab can reach: called by the shared focus helpers.
pub(crate) fn mark<E: InteractiveElement + StatefulInteractiveElement>(e: E) -> E {
    if WANTED.get().is_none() {
        return e;
    }
    // Only read for where it was drawn: the control itself scrolls nothing.
    let place = ScrollHandle::new();
    e.track_scroll(&place)
        .on_action(move |_: &RevealFocused, _, cx| {
            let b = place.bounds();
            if AT.get().is_none() && !b.is_empty() {
                AT.set(Some(b));
            }
            cx.propagate();
        })
}

/// A text field, drawn at `b`.
pub(crate) fn field(focus: &FocusHandle, b: Bounds<Pixels>, window: &Window) {
    if WANTED.get().is_some() && focus.is_focused(window) {
        AT.set(Some(b));
    }
}

/// A row whose controls say nothing without it ("Remove…" of which key?): the whole row is shown.
pub(crate) fn row<E: InteractiveElement + ParentElement + Styled>(e: E) -> E {
    if WANTED.get().is_none() {
        return e;
    }
    let place = Rc::new(Cell::new(None));
    let seen = place.clone();
    e.relative()
        .child(
            canvas(move |b, _, _| seen.set(Some(b)), |_, _, _, _| {})
                .absolute()
                .inset_0(),
        )
        .on_action(move |_: &RevealFocused, _, cx| {
            if let (Some(at), Some(row)) = (AT.get(), place.get()) {
                AT.set(Some(at.union(&row)));
            }
            cx.propagate();
        })
}

/// What scrolls (or a block around just that): `handle` is its position.
pub(crate) fn region<E: InteractiveElement>(e: E, handle: &ScrollHandle) -> E {
    if WANTED.get().is_none() {
        return e;
    }
    let handle = handle.clone();
    e.on_action(move |_: &RevealFocused, window, cx| {
        cx.propagate();
        let Some(at) = AT.get() else { return };
        let (view, old) = (handle.bounds(), handle.offset());
        let y = offset_for(
            f32::from(old.y),
            f32::from(handle.max_offset().y),
            (f32::from(view.top()), f32::from(view.bottom())),
            (f32::from(at.top()), f32::from(at.bottom())),
        );
        if y != f32::from(old.y) {
            handle.set_offset(point(old.x, px(y)));
            AT.set(Some(Bounds::new(
                point(at.origin.x, at.origin.y + px(y) - old.y),
                at.size,
            )));
            window.refresh();
        }
    })
}

/// Draws nothing; for a page without a [`crate::page_scroll::PageScroll`], which does this itself.
pub(crate) fn look(watch: &Watch) -> impl gpui::IntoElement + use<> {
    let watch = watch.clone();
    canvas(move |_, window, cx| watch.look(window, cx), |_, _, _, _| {})
        .absolute()
        .size_0()
}

/// The scroll offset (≤ 0, at least `-max`) that shows `at` (top, bottom) inside `view` (top, bottom), moving as little
/// as possible. All in window coordinates. Something taller than the view shows its top.
pub(crate) fn offset_for(offset: f32, max: f32, view: (f32, f32), at: (f32, f32)) -> f32 {
    let y = if at.0 - MARGIN < view.0 || at.1 - at.0 + 2.0 * MARGIN > view.1 - view.0 {
        offset + (view.0 - (at.0 - MARGIN))
    } else if at.1 + MARGIN > view.1 {
        offset - (at.1 + MARGIN - view.1)
    } else {
        offset
    };
    y.clamp(-max.max(0.0), 0.0)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::page_scroll::PageScroll;
    use gpui::{IntoElement, Modifiers, MouseButton, div, size};

    thread_local! {
        /// Where the control the last Tab went to is, after the scroll. `None`: it didn't say.
        pub(crate) static SHOWN: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
    }

    #[test]
    fn a_page_moves_just_enough() {
        // Viewport 100..500, content can scroll 300 px.
        let view = (100.0, 500.0);
        // Visible field: no change.
        assert_eq!(offset_for(0.0, 300.0, view, (200.0, 230.0)), 0.0);
        // Field under the footer (480..510): up by 22 (to 12 px above the bottom).
        assert_eq!(offset_for(0.0, 300.0, view, (480.0, 510.0)), -22.0);
        // Field above the top after scrolling down: back down.
        assert_eq!(offset_for(-200.0, 300.0, view, (60.0, 90.0)), -148.0);
        // Never past either end.
        assert_eq!(offset_for(0.0, 300.0, view, (1000.0, 1030.0)), -300.0);
        assert_eq!(offset_for(-10.0, 300.0, view, (0.0, 30.0)), 0.0);
        assert_eq!(offset_for(0.0, 0.0, view, (480.0, 510.0)), 0.0);
        // Taller than the page: its top.
        assert_eq!(offset_for(0.0, 300.0, view, (300.0, 900.0)), -188.0);
    }

    /// Twenty buttons, 100 px apart, in a 300 px high page; `row` puts the button at the bottom of an 80 px row.
    struct Page {
        scroll: PageScroll,
        rows: bool,
        redraws: usize,
        focus: FocusHandle,
    }

    impl gpui::Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            self.redraws += 1;
            let mut page = div()
                .id("page")
                .size_full()
                .overflow_y_scroll()
                .flex()
                .flex_col();
            for i in 0..20usize {
                let button =
                    crate::workspace::focusable_flat(div().id(("b", i)).h(px(20.0)).w(px(90.0)));
                let line = div()
                    .flex_none()
                    .h(px(100.0))
                    .flex()
                    .flex_col()
                    .justify_end()
                    .child(button);
                page = page.child(if self.rows { row(line) } else { line });
            }
            div()
                .size_full()
                .track_focus(&self.focus)
                .on_action(|_: &crate::FocusNextControl, window, cx| window.focus_next(cx))
                .on_action(|_: &crate::FocusPrevControl, window, cx| window.focus_prev(cx))
                .child(self.scroll.wrap(page))
        }
    }

    fn page(
        cx: &mut gpui::TestAppContext,
        rows: bool,
    ) -> (gpui::Entity<Page>, PageScroll, &mut gpui::VisualTestContext) {
        cx.update(|cx| {
            watch_keys(cx);
            cx.bind_keys([
                gpui::KeyBinding::new("tab", crate::FocusNextControl, None),
                gpui::KeyBinding::new("shift-tab", crate::FocusPrevControl, None),
            ]);
        });
        let scroll = PageScroll::new();
        let s = scroll.clone();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Page {
                scroll: s,
                rows,
                redraws: 0,
                focus,
            }
        });
        cx.simulate_resize(size(px(400.0), px(300.0)));
        cx.run_until_parked();
        (view, scroll, cx)
    }

    fn y(s: &PageScroll) -> f32 {
        f32::from(s.handle.offset().y)
    }

    fn tab(cx: &mut gpui::VisualTestContext, times: usize) {
        for _ in 0..times {
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
        }
    }

    /// Button `i` is drawn from `100 i + 80` to `100 i + 100`.
    #[gpui::test]
    fn tab_scrolls_to_a_control_out_of_sight_and_back_up(cx: &mut gpui::TestAppContext) {
        let (_, s, cx) = page(cx, false);
        tab(cx, 2);
        assert_eq!(y(&s), 0.0, "in sight: nothing moves");
        tab(cx, 2);
        assert_eq!(y(&s), -112.0, "the fourth button, 12 px above the bottom");
        tab(cx, 1);
        assert_eq!(y(&s), -212.0);
        for _ in 0..4 {
            cx.simulate_keystrokes("shift-tab");
            cx.run_until_parked();
        }
        assert_eq!(y(&s), -68.0, "the first button again, 12 px below the top");
    }

    #[gpui::test]
    fn a_control_of_a_row_shows_its_row(cx: &mut gpui::TestAppContext) {
        let (_, s, cx) = page(cx, true);
        tab(cx, 5);
        assert_eq!(y(&s), -212.0);
        for _ in 0..4 {
            cx.simulate_keystrokes("shift-tab");
            cx.run_until_parked();
        }
        assert_eq!(y(&s), 0.0, "the whole first row, not its button only");
    }

    /// The control scrolled away on purpose stays away: redraws and a window that comes back don't fetch it.
    #[gpui::test]
    fn only_a_move_of_the_focus_scrolls(cx: &mut gpui::TestAppContext) {
        let (view, s, cx) = page(cx, false);
        tab(cx, 5);
        assert_eq!(y(&s), -212.0);
        s.handle.set_offset(point(px(0.0), px(-900.0)));
        for _ in 0..3 {
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        cx.deactivate_window();
        cx.run_until_parked();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert_eq!(y(&s), -900.0);
        // The next Tab does.
        tab(cx, 1);
        assert_eq!(y(&s), -568.0);
    }

    #[gpui::test]
    fn a_click_or_the_program_moving_focus_scrolls_nothing(cx: &mut gpui::TestAppContext) {
        let (_, s, cx) = page(cx, false);
        tab(cx, 1);
        // Half of the fourth button shows at the bottom.
        s.handle.set_offset(point(px(0.0), px(-90.0)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let at = point(px(20.0), px(295.0));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(y(&s), -90.0, "a click");
        // A key that isn't for moving, then focus elsewhere (a sheet that closes with Esc).
        tab(cx, 1);
        s.handle.set_offset(point(px(0.0), px(-1200.0)));
        cx.simulate_keystrokes("escape");
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        assert_eq!(y(&s), -1200.0, "the program");
    }

    /// One more frame per move, and nothing left behind.
    #[gpui::test]
    fn a_page_at_rest_draws_nothing_more(cx: &mut gpui::TestAppContext) {
        let (view, _, cx) = page(cx, false);
        tab(cx, 5);
        assert!(WANTED.get().is_none() && AT.get().is_none());
        let n = view.read_with(cx, |p, _| p.redraws);
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |p, _| p.redraws), n);
    }
}
