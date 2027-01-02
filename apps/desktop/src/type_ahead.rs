//! A card that comes up by itself, after an import for example, can come in the middle of a word for a terminal. Until nobody
//! has typed for a moment its field doesn't get the keyboard, and what is typed goes nowhere. The rule of the sign-in card
//! ([`crate::auth_card`]) for the sheet of Xshell's passwords (SESS-133).

use crate::auth_card::TYPE_AHEAD_GRACE;
use gpui::{Context, Window};
use std::time::Instant;

pub(crate) struct Pause {
    opened: Instant,
    /// The last key that reached the card and no field or button of it.
    last_key: Option<Instant>,
}

impl Pause {
    pub(crate) fn new(now: Instant) -> Pause {
        Pause {
            opened: now,
            last_key: None,
        }
    }

    /// Whether nobody has typed for a moment, nor could have when the card came up.
    pub(crate) fn quiet(&self, now: Instant) -> bool {
        now.duration_since(self.last_key.unwrap_or(self.opened)) >= TYPE_AHEAD_GRACE
    }

    /// A key that reached the card itself. Whether it counts: after a pause, or if it does no harm and the card has been up
    /// for a moment.
    pub(crate) fn key(&mut self, now: Instant, key: &str) -> bool {
        let settled = now.duration_since(self.opened) >= TYPE_AHEAD_GRACE;
        let harmless = matches!(key, "escape" | "pageup" | "pagedown");
        let counts = self.quiet(now) || settled && harmless;
        self.last_key = Some(now);
        counts
    }
}

/// Runs `go` after each [`TYPE_AHEAD_GRACE`] until it says that it is done.
pub(crate) fn after_pause<V: 'static>(
    window: &mut Window,
    cx: &mut Context<V>,
    go: impl Fn(&mut V, &mut Window, &mut Context<V>) -> bool + 'static,
) {
    cx.spawn_in(window, async move |view, cx| {
        loop {
            cx.background_executor().timer(TYPE_AHEAD_GRACE).await;
            if view
                .update_in(cx, |v, window, cx| go(v, window, cx))
                .unwrap_or(true)
            {
                break;
            }
        }
    })
    .detach();
}
