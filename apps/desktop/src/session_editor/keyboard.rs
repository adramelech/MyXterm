//! "Keyboard layout" of an RDP session (issue #544): this computer's, or the remote computer's with the one it starts with.

use super::*;
use myxterm_rdp::layout;
use myxterm_sessions::RdpKeyboard;

/// The list's row for "as on this computer"; the others have the layout's id in hex.
const AS_HERE: &str = "";

impl SessionEditor {
    fn as_here(cx: &App) -> String {
        match layout::from_os(cx.keyboard_layout().id()) {
            Some(id) => tr!("As on this computer: {layout}", layout = layout::name(id)),
            None => tr!("As on this computer").to_string(),
        }
    }

    pub(super) fn keyboard_choices(&self, cx: &mut Context<Self>) -> gpui::Div {
        let there = self.rdp_keyboard.is_some();
        let items = [
            (
                "keyboard-here",
                tr!(ctx = "keyboard layout", "This computer's"),
                false,
            ),
            (
                "keyboard-there",
                tr!(ctx = "keyboard layout", "The remote computer's"),
                true,
            ),
        ]
        .into_iter()
        .map(|(id, label, to)| {
            (
                Self::chip(id.into(), label.to_string(), there == to, cx),
                there == to,
                pick(move |this, _, _| {
                    this.rdp_keyboard =
                        to.then(|| this.rdp_keyboard.unwrap_or(RdpKeyboard::Remote));
                    this.layout_menu = None;
                }),
            )
        })
        .collect();
        let told: SharedString = match self.rdp_keyboard {
            Some(RdpKeyboard::RemoteAs(id)) => layout::name(id).into(),
            _ => Self::as_here(cx).into(),
        };
        let hint = if there {
            tr!(
                "MyXterm sends the keys you press; the remote computer makes the characters with the layout chosen there. Right for a remote desktop inside this one. Used from the next connection. MyXterm tab only."
            )
        } else {
            tr!(
                "MyXterm sends the characters you type. The remote computer needs the English (US) layout for Latin letters and signs."
            )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!("Keyboard layout")))
            .child(self.choices(
                Group::RdpKeyboard,
                div().flex().flex_wrap().gap_1(),
                items,
                cx,
            ))
            .when(there, |d| {
                d.child(Self::label(tr!("Layout it starts with")))
                    .child(self.drop_down(
                        Button::RdpLayout,
                        "se-rdp-layout",
                        None,
                        told,
                        self.layout_menu.as_ref(),
                        Self::toggle_layout_menu,
                        cx,
                    ))
            })
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(hint),
            )
    }

    fn toggle_layout_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layout_menu.is_some() {
            self.close_layout_menu(window, cx);
            return;
        }
        let row = |id: String, label: String, words: &str| crate::list_picker::PickItem {
            id: id.into(),
            label: label.into(),
            detail: None,
            swatch: None,
            font: None,
            icon: None,
            words: (!words.is_empty()).then(|| words.to_owned().into()),
        };
        let mut items = vec![row(AS_HERE.into(), Self::as_here(cx), "")];
        items.extend(
            layout::choices().map(|l| row(format!("{:x}", l.id), l.name.into(), l.english)),
        );
        let now = match self.rdp_keyboard {
            Some(RdpKeyboard::RemoteAs(id)) => format!("{id:x}"),
            _ => AS_HERE.into(),
        };
        let name = tr!(ctx = "list name", "Keyboard layout");
        let menu =
            cx.new(|cx| crate::list_picker::ListPicker::new(name, items, now.into(), true, cx));
        let sub = cx.subscribe_in(
            &menu,
            window,
            |this, _, ev: &crate::list_picker::PickerEvent, window, cx| {
                if let crate::list_picker::PickerEvent::Picked(id) = ev {
                    let id = u32::from_str_radix(id, 16).ok();
                    this.rdp_keyboard = Some(id.map_or(RdpKeyboard::Remote, RdpKeyboard::RemoteAs));
                }
                this.close_layout_menu(window, cx);
            },
        );
        window.focus(&menu.read(cx).focus_handle(cx), cx);
        self.layout_menu = Some((menu, sub));
        cx.notify();
    }

    fn close_layout_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layout_menu.take().is_some() {
            if let Some(h) = self.stop_handle(Button::RdpLayout.into(), cx) {
                window.focus(&h, cx);
            }
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    /// Issue #544: whose layout counts, and which one the remote computer starts with, by keyboard; for RDP only.
    #[gpui::test]
    fn the_keyboard_layout_is_picked_and_saved(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("desk", "192.0.2.10", Some("admin"), None);
        e.kind = Kind::Rdp;
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            let e = cx.update(|_, cx| ed.read(cx).build(cx)).expect("valid");
            e.desktop.keyboard
        };
        let focus = |stop: Stop, cx: &mut VisualTestContext| {
            let h = (ed.read_with(cx, |e, cx| e.stop_handle(stop, cx))).expect("handle");
            cx.update(|window, cx| window.focus(&h, cx));
            cx.run_until_parked();
        };
        let list = Stop::Button(Button::RdpLayout);
        let has_list = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| tab_order(&ed.read(cx).shape(cx)).contains(&list))
        };
        assert_eq!(saved(cx), None);
        assert!(!has_list(cx));
        focus(Stop::Group(Group::RdpKeyboard), cx);
        cx.simulate_keystrokes("right");
        cx.run_until_parked();
        assert_eq!(saved(cx), Some(RdpKeyboard::Remote));
        assert!(has_list(cx));
        focus(list, cx);
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        cx.simulate_input("russian");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(saved(cx), Some(RdpKeyboard::RemoteAs(0x419)));
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        cx.simulate_keystrokes("home enter");
        cx.run_until_parked();
        assert_eq!(saved(cx), Some(RdpKeyboard::Remote), "as on this computer");
        ed.update(cx, |e, _| e.kind = Kind::Vnc);
        assert_eq!(saved(cx), None, "not for VNC");
    }
}
