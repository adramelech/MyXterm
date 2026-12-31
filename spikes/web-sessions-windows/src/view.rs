//! The window: a strip, a panel with text that takes keys, beside it one or two pages, over them a menu.

use crate::page::Page;
use gpui::{
    Context, FocusHandle, Focusable as _, KeyDownEvent, NativeView, Render, Window, actions, div,
    prelude::*, px, rgb,
};
use gpui_windows::CompositedView;
use std::{ptr::NonNull, rc::Rc, time::Instant};

actions!(web_spike, [Reserved, Leader]);

pub const STRIP: f32 = 40.;
pub const STRIP_COLOUR: [u8; 3] = [0x26, 0x32, 0x38];
pub const PANEL_COLOUR: [u8; 3] = [0x10, 0x10, 0x18];
pub const MENU_COLOUR: [u8; 3] = [0xff, 0x6d, 0x00];
pub const WAITING: [u8; 3] = [0x55, 0x55, 0x55];
/// The menu, from the left edge of the pages and the window's top.
pub const MENU: [f32; 4] = [60., 100., 160., 120.];

pub fn hex(c: [u8; 3]) -> u32 {
    u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2])
}

pub struct Slot {
    pub page: Rc<Page>,
    pub native: NativeView,
    pub shown: bool,
}

pub struct View {
    pub focus: FocusHandle,
    pub slots: Vec<Slot>,
    pub panel: f32,
    pub menu: bool,
    pub keys: Vec<String>,
    pub actions: Vec<&'static str>,
    /// Draws all the time, as a terminal that is flooded with output.
    pub flood: bool,
    pub frames: Vec<Instant>,
}

impl View {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            slots: Vec::new(),
            panel: 200.,
            menu: false,
            keys: Vec::new(),
            actions: Vec::new(),
            flood: false,
            frames: Vec::new(),
        }
    }

    pub fn add(&mut self, page: Rc<Page>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let view: Rc<dyn CompositedView> = page.clone();
        // SAFETY: a pointer to an `Rc<dyn CompositedView>`, as gpui_windows asks for; it is cloned in the call.
        let native = unsafe { NativeView::new(NonNull::from(&view).cast(), window, cx) };
        let Ok(native) = native else {
            return false;
        };
        native.set_background(rgb(hex(WAITING)), cx);
        native.reserve_action::<Reserved>();
        native.reserve_action::<Leader>();
        self.slots.push(Slot {
            page,
            native,
            shown: true,
        });
        cx.notify();
        true
    }
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.flood {
            self.frames.push(Instant::now());
            window.request_animation_frame();
        }
        let n = self.frames.len();
        let pages: Vec<_> = self
            .slots
            .iter()
            .filter(|s| s.shown)
            .map(|s| div().flex_1().h_full().child(s.native.clone()))
            .collect();
        let focused = self
            .slots
            .iter()
            .any(|s| s.native.focus_handle(cx).is_focused(window));
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|v, _: &Reserved, _, _| v.actions.push("reserved")))
            .on_action(cx.listener(|v, _: &Leader, _, _| v.actions.push("leader")))
            .child(
                div()
                    .h(px(STRIP))
                    .w_full()
                    .bg(rgb(hex(STRIP_COLOUR)))
                    .text_color(rgb(0xffffff))
                    .child(if focused {
                        "page has the keyboard"
                    } else {
                        "panel has the keyboard"
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .w(px(self.panel))
                            .h_full()
                            .overflow_hidden()
                            .bg(rgb(hex(PANEL_COLOUR)))
                            .text_color(rgb(0xc0c0c0))
                            .text_size(px(12.))
                            .track_focus(&self.focus)
                            .on_key_down(cx.listener(|v, e: &KeyDownEvent, _, _| {
                                v.keys.push(e.keystroke.key.clone());
                            }))
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|v, _, window, cx| window.focus(&v.focus, cx)),
                            )
                            .children(
                                (0..40).map(move |i| format!("line {} of the output", n * 40 + i)),
                            ),
                    )
                    .children(pages),
            )
            .when(self.menu, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(self.panel + MENU[0]))
                        .top(px(MENU[1]))
                        .w(px(MENU[2]))
                        .h(px(MENU[3]))
                        .occlude()
                        .bg(rgb(hex(MENU_COLOUR))),
                )
            })
    }
}
