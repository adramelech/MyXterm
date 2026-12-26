//! Focus events (TERM-114, DEC mode 1004): a program that asked for them, such as vim or tmux, hears when its terminal
//! gets and loses the keyboard. Nothing goes out unless the program asked, and nothing where a key wouldn't get through.

use super::TerminalView;
use gpui::{Context, Window};

impl TerminalView {
    /// Called when the pane's focus or its window's activation may have changed.
    pub(super) fn tell_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let now = window.is_window_active() && self.focus.is_focused(window);
        if std::mem::replace(&mut self.focus_told, now) == now || !self.session.wants_focus() {
            return;
        }
        // A paste that goes line by line isn't cut in two either.
        if self.exited
            || self.watch_only()
            || self.slow.is_some()
            || self.input_blocked(cx)
            || self.session.input_dropped()
        {
            return;
        }
        // Not marked in the line buffer: Windows' own console asks in every local tab and keeps the report to itself.
        let report: &[u8] = if now { b"\x1b[I" } else { b"\x1b[O" };
        self.session.write(report);
    }
}

#[cfg(test)]
mod tests {
    use super::super::scrollbar_tests::{pane_fed, settle};
    use gpui::TestAppContext;
    use std::io::Write as _;

    #[gpui::test]
    fn only_a_program_that_asked_hears_of_the_focus(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (term, wire, mut feed, cx) = pane_fed(cx, b"$ ");
        let sent = || {
            String::from_utf8_lossy(&std::mem::take(&mut *wire.0.lock().expect("wire")))
                .into_owned()
        };
        cx.update(|w, cx| {
            w.activate_window();
            term.read(cx).focus.clone().focus(w, cx);
        });
        settle(cx);
        cx.update(|w, cx| w.blur(cx));
        settle(cx);
        assert_eq!(sent(), "", "nobody asked");

        feed.write_all(b"\x1b[?1004h").expect("ask");
        settle(cx);
        let focus = |cx: &mut gpui::VisualTestContext| {
            cx.update(|w, cx| term.read(cx).focus.clone().focus(w, cx));
            settle(cx);
        };
        focus(cx);
        assert_eq!(sent(), "\x1b[I");
        cx.update(|w, cx| w.blur(cx));
        settle(cx);
        assert_eq!(sent(), "\x1b[O", "once");
        focus(cx);
        cx.deactivate_window();
        settle(cx);
        assert_eq!(sent(), "\x1b[I\x1b[O", "another window came to the front");
        cx.update(|w, _| w.activate_window());
        settle(cx);
        assert_eq!(sent(), "\x1b[I");

        term.update(cx, |t, cx| t.press_watch(cx));
        cx.update(|w, cx| w.blur(cx));
        settle(cx);
        assert_eq!(sent(), "", "watch only: nothing at all");
    }
}
