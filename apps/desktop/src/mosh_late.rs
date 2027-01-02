//! What a pane of the built-in Mosh client (PROTO-112) does to its own input: it ends a paste, and it asks before input from
//! before a long gap goes out. The words are in `mosh_tab`.

use super::*;
use crate::mosh_tab::{late_question, stopped};
use myxterm_l10n::tr;

impl TerminalView {
    /// What was typed isn't what the host has: the line isn't one for the history.
    pub(crate) fn forget_line(&mut self) {
        self.line_buf.poison();
    }

    /// Ends a paste that is still going out. Its end mark comes from the client itself, as soon as the host confirms.
    pub(crate) fn stop_mosh_paste(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.mosh.as_ref().filter(|m| m.live.sending().is_some()) else {
            return;
        };
        let n = m.live.stop_sending();
        self.line_buf.poison();
        self.add_note(NoteLevel::Warn, stopped(n), cx);
    }

    /// Where a key must not run by accident, input from before a long gap doesn't go out by itself either.
    pub(crate) fn mosh_late_rule(&self) {
        if let Some(m) = &self.mosh {
            m.live
                .ask_before_late(self.link.prod() || self.watch_only());
        }
    }

    /// The question about late input waits (tab badge).
    pub(crate) fn mosh_asks(&self) -> bool {
        self.mosh.as_ref().is_some_and(|m| m.asks) && !self.exited()
    }

    /// The yes to late input.
    pub(crate) fn send_mosh_late(&mut self, cx: &mut Context<Self>) {
        if self.locked_out(cx) || self.session.input_dropped() {
            return;
        }
        let Some(m) = &self.mosh else { return };
        self.line_buf.poison();
        m.live.send_late();
        cx.notify();
    }

    /// The question, over the terminal's first line, which keeps its size. It never takes the focus, and no key typed
    /// into the terminal answers it.
    pub(crate) fn mosh_card(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let m = self.mosh.as_ref().filter(|_| !self.exited())?;
        let text: gpui::SharedString = late_question(m.live.waits_for_yes()?).into();
        let stop = |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut gpui::App| {
            cx.stop_propagation();
        };
        let button = |id, label| {
            crate::workspace::focusable_flat(Self::strip_button(id, label))
                .debug_selector(move || id.into())
                .flex_none()
        };
        let card = div()
            .debug_selector(|| "mosh-late".into())
            .occlude()
            .on_mouse_down(MouseButton::Left, stop)
            .on_mouse_down(MouseButton::Right, stop)
            .on_mouse_down(MouseButton::Middle, stop)
            .min_w_0()
            .h(px(30.0))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(size::R_SM))
            .border_1()
            .border_color(c(color::BORDER))
            .bg(c(color::SURFACE))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
            .child(crate::assets::icon("warning", 13.0, color::WARN))
            .child(
                div()
                    .id("mosh-late-text")
                    .role(gpui::Role::Status)
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .tooltip(crate::files_panel::tip(text.clone(), &[]))
                    .child(text),
            )
            .child(
                button("mosh-late-send", tr!(button, "Send now")).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.send_mosh_late(cx);
                        window.focus(&this.focus, cx);
                    },
                )),
            )
            .child(
                button("mosh-late-close", tr!(button, "Close tab"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalEvent::CloseRequested))),
            );
        let row = div().absolute().top_2().left_2().right_2();
        Some(row.flex().justify_end().child(card))
    }
}
