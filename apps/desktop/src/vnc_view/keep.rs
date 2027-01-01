//! Keep-alive of a VNC tab (issue #288), as the RDP tab's: once per interval without input the pointer goes one pixel aside
//! and back. Never a key; never in view only, which sends nothing.

use super::*;

#[derive(Default)]
pub(super) struct Keep {
    mins: Option<u16>,
    task: Option<Task<()>>,
    /// The last nudge. No input: it doesn't let the desktop's text onto the clipboard.
    nudged: Option<Instant>,
}

impl VncView {
    /// The desktop is up: wakes once per interval, and only for a session that asked for it.
    pub(super) fn start_keep_alive(&mut self, cx: &mut Context<Self>) {
        self.keep = Keep {
            mins: self.entry.desktop.keep_alive(),
            ..Keep::default()
        };
        let Some(mins) = self.keep.mins else { return };
        let every = Duration::from_secs(u64::from(mins) * 60);
        self.keep.task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(every).await;
                if this.update(cx, |v, _| v.keep_alive_tick(every)).is_err() {
                    return;
                }
            }
        }));
    }

    /// Hidden tabs too: a desktop that locks while you look at another tab is what this is for.
    pub(super) fn keep_alive_tick(&mut self, every: Duration) {
        let up = self.keep_alive_now().is_some();
        let idle = (self.last_input.max(self.keep.nudged)).is_none_or(|t| t.elapsed() >= every);
        if !crate::rdp_view::keep_alive_due(up, self.mouse.held(), idle) {
            return;
        }
        self.keep.nudged = Some(Instant::now());
        #[cfg(test)]
        self.sent_for_test.push("Nudge".into());
        if let Some(s) = &mut self.session {
            s.nudge();
            let _ = self.drain.unbounded_send(());
        }
    }

    /// The minutes the strip names, while it works.
    pub(super) fn keep_alive_now(&self) -> Option<u16> {
        let up = matches!(self.phase, Phase::Connected) && !self.view_only;
        self.keep.mins.filter(|_| up)
    }
}
