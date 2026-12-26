//! Keeping what was pasted into this terminal, to paste it again (TERM-118). What may be kept is
//! [`myxterm_suggest::pastes`]'s; here is the wait until the terminal shows the text.

use super::*;
use myxterm_suggest::pastes::{Mark, Pastes, worth_keeping};
use std::sync::Arc;
use std::time::Duration;

/// All terminals together, in memory only, gone at quit.
#[derive(Default)]
pub(crate) struct Kept(pub Pastes);
impl gpui::Global for Kept {}

/// When the screen is looked at after a paste. A text that isn't there by the last look (a password prompt, a very
/// slow link) is not kept.
const LOOKS: [Duration; 4] = [
    Duration::from_millis(150),
    Duration::from_millis(450),
    Duration::from_millis(1400),
    Duration::from_millis(3000),
];

impl TerminalView {
    /// Called before `text` is sent.
    pub(super) fn keep_paste(&mut self, text: &str, cx: &mut Context<Self>) {
        let off = (cx.try_global::<crate::cmd_history::History>()).is_some_and(|h| h.paused);
        let prompt = (self.session.line_before_cursor(200)).map_or(String::new(), |l| l.text);
        if off || !worth_keeping(text, &prompt) || crate::paste_guard::check(text).hidden > 0 {
            return;
        }
        let Some(mark) = Mark::of(text) else {
            return;
        };
        let before = mark.seen(&self.session.screen_squeezed());
        let text: Arc<str> = text.into();
        cx.spawn(async move |this, cx| {
            for wait in LOOKS {
                cx.background_executor().timer(wait).await;
                let done = this.update(cx, |t, cx| {
                    let shown = mark.came(before, &t.session.screen_squeezed());
                    if shown {
                        cx.default_global::<Kept>().0.keep(text.clone());
                    }
                    shown
                });
                if !matches!(done, Ok(false)) {
                    return;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::super::scrollbar_tests::{pane_fed, settle};
    use super::*;
    use gpui::TestAppContext;
    use std::io::Write as _;

    fn kept(cx: &mut App) -> Vec<String> {
        (cx.default_global::<Kept>().0.iter())
            .map(|t| t.to_string())
            .collect()
    }

    /// A paste is kept once the terminal shows it; at a prompt that shows nothing it never is.
    #[gpui::test]
    fn only_a_paste_the_terminal_shows_is_kept(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (term, _wire, mut feed, cx) = pane_fed(cx, b"$ ");
        settle(cx);
        let last = LOOKS.iter().sum::<Duration>();
        term.update(cx, |t, cx| t.paste_text(Some("uptime -p".into()), cx));
        feed.write_all(b"uptime -p").expect("echo");
        settle(cx);
        cx.executor().advance_clock(last);
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| kept(cx)), ["uptime -p"]);

        for prompt in ["Passcode? ", "PIN: "] {
            feed.write_all(format!("\r\n{prompt}").as_bytes())
                .expect("prompt");
            settle(cx);
            term.update(cx, |t, cx| t.paste_text(Some("hunter2-hunter2".into()), cx));
            settle(cx);
            cx.executor().advance_clock(last);
            cx.run_until_parked();
        }
        assert_eq!(cx.update(|_, cx| kept(cx)), ["uptime -p"]);

        // Nothing while the command history is paused.
        cx.update(|_, cx| {
            cx.default_global::<crate::cmd_history::History>().paused = true;
        });
        term.update(cx, |t, cx| t.paste_text(Some("whoami --x".into()), cx));
        feed.write_all(b"whoami --x").expect("echo");
        settle(cx);
        cx.executor().advance_clock(last);
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| kept(cx)), ["uptime -p"]);
    }
}
