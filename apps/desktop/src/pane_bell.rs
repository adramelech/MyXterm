//! A program's bell in its pane (TERM-109): how often it counts, and the edge that shows it. Which of mark, edge and
//! sound a bell gets is the workspace's (`pane_alerts.rs`).

use super::*;
use std::time::Duration;

/// A pane's bell counts at most once in this time. Until then the session's bell notice stays pending, so a program
/// that rings without end wakes nothing here.
pub(crate) const REST: Duration = Duration::from_secs(1);

/// The edge stays a little longer than that: under a bell that never stops it is steady instead of blinking. It comes
/// and goes at once, without any movement, so there is nothing to switch off for people who want less motion.
const EDGE: Duration = Duration::from_millis(1250);

#[derive(Default)]
pub(super) struct Bell {
    rest: Option<Task<()>>,
    edge: Option<Task<()>>,
}

impl TerminalView {
    /// The saved session's own terminal options.
    pub(crate) fn options(&self) -> &myxterm_sessions::terminal::TerminalOptions {
        &self.options
    }

    pub(crate) fn set_options(
        &mut self,
        options: myxterm_sessions::terminal::TerminalOptions,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = &options.picture {
            crate::term_picture::retry(p, cx);
        }
        if self.options.picture != options.picture {
            cx.notify();
        }
        self.look_of_session(&options, cx);
        self.options = options;
        self.apply_device(cx);
    }

    pub(super) fn bell_notice(&mut self, cx: &mut Context<Self>) {
        if self.bell.rest.is_some() {
            return;
        }
        cx.emit(TerminalEvent::Alert(Alert::Bell));
        self.bell.rest = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let _ = this.update(cx, |v, _| {
                v.bell.rest = None;
                // The next bell is told again.
                v.session.take_bell();
            });
        }));
    }

    /// Another session in this pane: its first bell counts at once.
    pub(super) fn bell_reset(&mut self) {
        self.bell = Bell::default();
    }

    pub(crate) fn show_bell_edge(&mut self, cx: &mut Context<Self>) {
        if self.bell.edge.is_none() {
            cx.notify();
        }
        self.bell.edge = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(EDGE).await;
            let _ = this.update(cx, |v, cx| {
                v.bell.edge = None;
                cx.notify();
            });
        }));
    }

    /// Over the terminal's padding: no text is covered and the grid keeps its size.
    pub(crate) fn bell_edge(&self) -> Option<gpui::Div> {
        self.bell.edge.as_ref()?;
        Some(
            div()
                .debug_selector(|| "bell-edge".into())
                .absolute()
                .inset_0()
                .border_3()
                .border_color(c(color::WARN)),
        )
    }

    /// Tests: BEL as the session's I/O thread reports it.
    #[cfg(test)]
    pub(crate) fn bell_for_test(&mut self, cx: &mut Context<Self>) {
        self.bell_notice(cx);
    }
}
