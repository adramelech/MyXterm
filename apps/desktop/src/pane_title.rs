//! The title a program gives its pane (TERM-110): how often the app looks at it. What a tab shows of it is the
//! workspace's (`Workspace::shown_title`).

use super::*;

/// After a new title the next one is looked at only after this time, so a program that sets titles without end changes
/// the tab at most four times a second. The last title always arrives.
pub(crate) const REST: std::time::Duration = std::time::Duration::from_millis(250);

impl TerminalView {
    /// Listeners hear about a title only when it really changed (a program that sets the same one at every prompt
    /// redraws nothing).
    pub(super) fn title_notice(&mut self, cx: &mut Context<Self>) {
        if self.title_rest.is_some() {
            return;
        }
        let Some(reported) = self.session.take_title() else {
            return;
        };
        // Text of a command, not of a shell that names its place.
        if matches!(&self.identity, crate::terminal_view::Identity::Rlogin(p) if p.is_command()) {
            return;
        }
        let default = || self.identity.default_title();
        if let Some(title) = next_title(&self.title, reported, default) {
            self.title = title;
            cx.emit(TerminalEvent::TitleChanged);
            cx.notify();
        }
        self.title_rest = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let _ = this.update(cx, |v, cx| {
                v.title_rest = None;
                v.title_notice(cx);
            });
        }));
    }

    /// The title the program set, cleaned; `None` while it has set none.
    pub(crate) fn program_title(&self) -> Option<&str> {
        (self.title != self.identity.default_title()).then_some(self.title.as_str())
    }

    #[cfg(test)]
    pub(crate) fn title_for_test(&mut self, title: &str, cx: &mut Context<Self>) {
        self.title = title.into();
        cx.emit(TerminalEvent::TitleChanged);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::super::scrollbar_tests::{pane_fed, settle};
    use gpui::TestAppContext;
    use std::io::Write as _;

    #[gpui::test]
    fn titles_are_clean_and_come_at_most_four_times_a_second(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (term, _wire, mut feed, cx) = pane_fed(cx, b"");
        let title = |cx: &mut gpui::VisualTestContext| {
            term.read_with(cx, |t, _| t.program_title().map(str::to_string))
        };
        settle(cx);
        assert_eq!(title(cx), None);
        feed.write_all("\x1b]2;web\u{202e}-1\u{200b}:  ~\x07".as_bytes())
            .expect("feed");
        settle(cx);
        assert_eq!(title(cx).as_deref(), Some("web-1: ~"));
        for i in 0..50 {
            feed.write_all(format!("\x1b]2;t{i}\x07").as_bytes())
                .expect("feed");
        }
        settle(cx);
        assert_eq!(title(cx).as_deref(), Some("web-1: ~"), "not yet");
        cx.executor().advance_clock(super::REST);
        cx.run_until_parked();
        assert_eq!(title(cx).as_deref(), Some("t49"), "the last one, at once");
        cx.executor().advance_clock(super::REST);
        cx.run_until_parked();
        // Blank: the program gives it back.
        feed.write_all("\x1b]2; \u{200b}\x07".as_bytes())
            .expect("feed");
        settle(cx);
        assert_eq!(title(cx), None);
    }
}
