//! "Watch only" (SAFE-002): the pane goes on showing what its program writes, and nothing from here reaches the program.
//!
//! What is closed is decided in one place, `myxterm_terminal::Session::admits`: every way of writing to a session asks
//! it, and `watch_only_tests.rs` lists those ways. Here is the switch, the plate on the strip and what a refused key says.
//! The lock belongs to the pane, not to its connection: it survives a reconnect and a move to another window.

use super::*;
use crate::multi_input::{ARM_MAX, ARM_MIN};
use std::time::Instant;

/// The plate on the strip and the tab: a word, never colour alone.
pub(crate) const TAG: &str = "LOCKED"; // l10n: not-ui a plate: English in every language

#[derive(Default)]
pub(super) struct Watch {
    on: bool,
    /// PROD and ADMIN: the first press of an unlock.
    armed: Option<(Instant, Task<()>)>,
}

fn locked_note() -> StripNote {
    let why = myxterm_l10n::tr!(
        safety,
        "Nothing was sent: this pane is watch only. To unlock,"
    );
    let tail = use_key(crate::keybinds::label("watch-only"), "watch-only");
    StripNote {
        text: format!("{why} {tail}"),
        err: true,
        keep: tail.len(),
        short: Some(myxterm_l10n::tr!(safety, "Not sent, watch only:").into()),
    }
}

impl TerminalView {
    pub(crate) fn watch_only(&self) -> bool {
        self.watch.on
    }

    /// An unlock waits for its second press.
    pub(super) fn watch_asks(&self) -> bool {
        self.watch.armed.is_some()
    }

    /// Whether the pane is locked; then it says so. Every act of the user that would send something asks first.
    pub(super) fn locked_out(&mut self, cx: &mut Context<Self>) -> bool {
        if self.watch.on {
            self.break_note = Some(locked_note());
            cx.notify();
        }
        self.watch.on
    }

    /// The new session of a pane that is locked is locked before anything can be sent to it.
    pub(super) fn lock_session(&self) {
        self.session.set_watch_only(self.watch.on);
    }

    pub(super) fn toggle_watch(
        &mut self,
        _: &ToggleWatchOnly,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The key that locked and stays down doesn't unlock, nor answer the question on PROD.
        if !crate::held_key::shortcut_repeats(cx) {
            let composing = self.pending_paste.is_some();
            self.press_watch(cx);
            if composing && self.watch.on {
                // The box that had it is gone; the same key unlocks.
                window.focus(&self.focus, cx);
            }
        }
    }

    /// Locks at once. Unlocking a PROD or ADMIN pane takes a second press, not sooner than half a second after the first
    /// and not later than ten.
    pub(crate) fn press_watch(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if !self.watch.on {
            // What was on its way ends here instead of coming out at the unlock.
            self.stop_slow(cx);
            self.keep_compose_draft(cx);
            self.pending_paste = None;
            self.drop_type_ahead(cx);
            self.end_mouse_press(cx);
            self.set_watch(true, cx);
            return;
        }
        if crate::admin::strict_paste(self.link.prod(), self.admin()) {
            match self.watch.armed.as_ref().map(|a| now.duration_since(a.0)) {
                Some(age) if age < ARM_MIN => return,
                Some(age) if age <= ARM_MAX => {}
                _ => {
                    let forget = cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(ARM_MAX).await;
                        let _ = this.update(cx, |v, cx| {
                            v.watch.armed = None;
                            cx.notify();
                        });
                    });
                    self.watch.armed = Some((now, forget));
                    return cx.notify();
                }
            }
        }
        self.set_watch(false, cx);
    }

    fn set_watch(&mut self, on: bool, cx: &mut Context<Self>) {
        self.watch = Watch { on, armed: None };
        self.lock_session();
        self.break_note = None;
        // The tab has the plate too, and a multi-input group counts this pane out.
        cx.emit(TerminalEvent::TitleChanged);
        cx.notify();
    }

    /// What the plate says: LOCKED, or the question of an unlock that waits for its second press.
    pub(super) fn watch_words(&self, host: &str, env: Option<&str>) -> Option<String> {
        self.watch.on.then(|| {
            if self.watch.armed.is_none() {
                return TAG.into();
            }
            let tag = env.unwrap_or(crate::admin::TAG);
            crate::strip_fit::words::unlock_armed(&mi_host(host), tag)
        })
    }

    /// The plate is the switch too, for the mouse.
    pub(super) fn watch_plate(
        &self,
        words: String,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let col = if self.watch.armed.is_some() {
            color::PROD
        } else {
            color::WARN
        };
        let tip = myxterm_l10n::tr!(
            safety,
            "Watch only: nothing you type, paste or send reaches this program. Press to unlock."
        );
        let keys = crate::keybinds::caps("watch-only");
        div()
            .id("strip-watch")
            .debug_selector(|| "strip-watch".into())
            .flex_none()
            .cursor_pointer()
            .role(gpui::Role::Button)
            .aria_label(tip)
            .tooltip(crate::files_panel::tip(tip, keys))
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.press_watch(cx);
            }))
            .child(crate::workspace::plate(words, col, true))
    }
}

#[cfg(test)]
#[path = "watch_only_tests.rs"]
mod tests;
