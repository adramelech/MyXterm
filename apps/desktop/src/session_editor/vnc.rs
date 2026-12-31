//! What only a VNC session in a tab has: how exact its picture is (issue #422) and whether it shares the clipboard
//! (PROTO-114).

use super::*;

impl SessionEditor {
    /// Drawn where the MyXterm tab opens the session.
    pub(super) fn vnc_choices(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.vnc_picture(cx))
            .child(self.vnc_clipboard(cx))
            .child(self.keep_alive_choices(cx))
    }

    fn vnc_picture(&self, cx: &mut Context<Self>) -> gpui::Div {
        let items = [
            ("vnc-exact", tr!(ctx = "vnc picture", "Exact"), false),
            ("vnc-fast", tr!(ctx = "vnc picture", "Faster (JPEG)"), true),
        ]
        .into_iter()
        .map(|(id, label, value)| {
            let on = self.fast_picture == value;
            (
                Self::chip(id.into(), label.to_string(), on, cx),
                on,
                pick(move |this, _, _| this.fast_picture = value),
            )
        })
        .collect();
        self.vnc_row(
            tr!(ctx = "session editor", "Picture"),
            Group::VncPicture,
            items,
            (
                color::TEXT_TERTIARY,
                tr!(
                    "Faster sends photos and videos as JPEG, for slow lines and servers such as TurboVNC and TigerVNC; small text can look a little soft. Used from the next connection. MyXterm tab only."
                ),
            ),
            cx,
        )
    }

    fn vnc_clipboard(&self, cx: &mut Context<Self>) -> gpui::Div {
        let prod = self.editor_prod();
        let items = [
            (
                "vnc-clip-default",
                if prod {
                    tr!(ctx = "vnc clipboard", "Off (PROD)")
                } else {
                    tr!(ctx = "vnc clipboard", "On, unless PROD")
                },
                (None, false),
            ),
            (
                "vnc-clip-on",
                tr!(ctx = "vnc clipboard", "Always on"),
                (Some(true), false),
            ),
            (
                "vnc-clip-click",
                tr!(ctx = "vnc clipboard", "On, and sent when I click in"),
                (Some(true), true),
            ),
            (
                "vnc-clip-off",
                tr!(ctx = "vnc clipboard", "Off"),
                (Some(false), false),
            ),
        ]
        .into_iter()
        .map(|(id, label, value)| {
            let on = (self.vnc_clipboard, self.vnc_clip_click) == value;
            (
                Self::chip(id.into(), label.to_string(), on, cx),
                on,
                pick(move |this, _, _| (this.vnc_clipboard, this.vnc_clip_click) = value),
            )
        })
        .collect();
        let note = if prod && self.vnc_clipboard == Some(true) {
            (
                color::WARN,
                tr!(
                    safety,
                    "PROD: your text goes there only when you paste, and several lines need a second paste press."
                ),
            )
        } else if self.vnc_clip_click {
            (
                color::WARN,
                tr!(
                    safety,
                    "An older server, which can't ask for your text, gets everything on your clipboard as soon as you click into the desktop. Never over a connection without encryption, and not what a password manager marks as secret (macOS and Windows; on Linux MyXterm can't tell)."
                ),
            )
        } else {
            (
                color::TEXT_TERTIARY,
                tr!(
                    "Text only, both ways, up to 1 MB. Older servers can't ask for your text: they get it when you paste in the desktop or choose Send clipboard, and take Western European letters only. MyXterm tab only."
                ),
            )
        };
        self.vnc_row(
            tr!(ctx = "session field", "Shared clipboard"),
            Group::VncClipboard,
            items,
            note,
            cx,
        )
    }

    fn vnc_row(
        &self,
        label: &'static str,
        group: Group,
        items: Vec<(gpui::Stateful<gpui::Div>, bool, Pick)>,
        (tone, note): (u32, &'static str),
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(label))
            .child(self.choices(group, div().flex().flex_wrap().gap_1(), items, cx))
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(tone))
                    .child(note),
            )
    }
}
