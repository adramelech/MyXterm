//! A terminal that shows one pane of a tmux session (TERM-113), as its view sees it: tmux sets its size, takes its
//! pastes and answers its programs. Which panes there are and where they go is the workspace's (`tmux_tabs.rs`).

use super::*;
use myxterm_tmux::layout::Metrics;
use myxterm_tmux_tabs::Client;
use std::time::Instant;

/// A terminal's place in a tmux session.
pub(crate) struct Seat {
    pub(crate) client: Client,
    /// `None` in the pane that opened the connection, until tmux has said which one it shows.
    pub(crate) pane: Option<u32>,
    /// The sign-in of the connection, when another pane has it: this pane's strip says the same about the host.
    auth: Option<Entity<AuthPane>>,
    /// The keyboard came here because another pane went away, and nobody chose this one: the last key since then.
    /// While they come without a pause they belong to the line begun there, and go nowhere.
    hold: Option<Instant>,
}

/// The sign-in of a connection, for the panes that share it.
#[derive(Default)]
pub(crate) struct SignIn {
    auth: Option<Entity<AuthPane>>,
    record: Option<myxterm_ssh::timeline::Recorder>,
}

impl TerminalView {
    pub(crate) fn tmux(&self) -> Option<&Seat> {
        self.tmux.as_ref()
    }

    /// tmux's number of the pane shown here.
    pub(crate) fn tmux_pane(&self) -> Option<u32> {
        self.tmux.as_ref().and_then(|t| t.pane)
    }

    /// The sign-in of this pane's own connection, for the panes that share it.
    pub(crate) fn sign_in_facts(&self) -> SignIn {
        SignIn {
            auth: self.vouching().cloned(),
            record: self.record.clone(),
        }
    }

    /// The sign-in that says how sure this pane's host is.
    pub(super) fn vouching(&self) -> Option<&Entity<AuthPane>> {
        let shared = || self.tmux.as_ref().and_then(|t| t.auth.as_ref());
        self.auth.as_ref().or_else(shared)
    }

    /// This terminal shows a pane of `client`'s session. `from`: the sign-in, for a pane without one of its own.
    pub(crate) fn set_tmux(
        &mut self,
        client: Client,
        pane: Option<u32>,
        from: Option<&SignIn>,
        cx: &mut Context<Self>,
    ) {
        if self.tmux.is_none() {
            // A transfer inside tmux can't work: it draws the output anew.
            self.zm = None;
            let _ = self.session.set_output_filter(None);
        }
        if let Some(from) = from {
            self.record = from.record.clone();
        }
        self.tmux = Some(Seat {
            client,
            pane,
            auth: from.and_then(|f| f.auth.clone()),
            hold: None,
        });
        cx.notify();
    }

    /// The pane the user was typing into is gone and this one has the keyboard now: the rest of that line must not
    /// run here. Until typing has paused, or a click.
    pub(crate) fn tmux_hold(&mut self) {
        if let Some(s) = &mut self.tmux {
            s.hold = Some(Instant::now());
        }
    }

    pub(super) fn tmux_free(&mut self) {
        if let Some(s) = &mut self.tmux {
            s.hold = None;
        }
    }

    /// [`Self::tmux_holds`], without counting as something typed.
    pub(super) fn tmux_rests(&self) -> bool {
        let hold = self.tmux.as_ref().and_then(|s| s.hold);
        hold.is_some_and(|last| last.elapsed() < crate::auth_card::TYPE_AHEAD_GRACE)
    }

    /// Something typed now goes nowhere.
    pub(super) fn tmux_holds(&mut self) -> bool {
        let Some(hold) = self.tmux.as_mut().map(|s| &mut s.hold) else {
            return false;
        };
        let now = Instant::now();
        *hold = hold.and_then(|last| {
            (now.duration_since(last) < crate::auth_card::TYPE_AHEAD_GRACE).then_some(now)
        });
        hold.is_some()
    }

    /// The connection is there again: this ended terminal shows its pane once more.
    pub(crate) fn tmux_again(
        &mut self,
        client: Client,
        pane: u32,
        from: &SignIn,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        self.link.begin();
        let spec = client.pane(pane);
        self.set_tmux(client, Some(pane), Some(from), cx);
        let identity = self.identity.clone();
        self.restart(Launch::Stream(spec), identity, cx)
    }

    #[cfg(test)]
    pub(crate) fn bounds_for_test(&self) -> Option<gpui::Bounds<gpui::Pixels>> {
        self.bounds
    }

    #[cfg(test)]
    pub(crate) fn write_for_test(&self, bytes: &[u8]) {
        self.session.write(bytes.to_vec());
    }

    #[cfg(test)]
    pub(crate) fn forget_bounds_for_test(&mut self) {
        self.bounds = None;
    }

    /// Whether the user typed or pasted here after `then`.
    pub(crate) fn typed_since(&self, then: Instant) -> bool {
        self.typed_at.is_some_and(|t| t > then)
    }

    /// Whether the user asked for a connection that isn't there yet.
    pub(crate) fn reconnecting(&self) -> bool {
        self.exited && self.link.phase() == crate::reconnect::Phase::Reconnecting
    }

    /// Pastes through tmux, which knows whether the program wants pastes marked; `false`: not a tmux pane, or too much
    /// for one piece.
    pub(super) fn tmux_paste(&mut self, text: &str) -> bool {
        let Some(Seat {
            client,
            pane: Some(pane),
            ..
        }) = &self.tmux
        else {
            return false;
        };
        // Watch only, a locked input: the session drops it, as everywhere.
        let pasted = !self.session.input_dropped() && client.paste(*pane, text);
        self.typed_at = Some(Instant::now());
        pasted
    }

    /// The size of a cell, and what this pane needs beside its cells when all of it is `height` high: its strip, its
    /// notes and the space around the text. `None` before it was drawn.
    pub(crate) fn tmux_room(&self, height: f32) -> Option<(Metrics, (f32, f32))> {
        let b = self.bounds?;
        let (x, y) = (f32::from(self.fit_pad.0), f32::from(self.fit_pad.1));
        let above = (height - f32::from(b.size.height)).max(0.0);
        let m = Metrics {
            cell_w: f32::from(self.cell.0),
            cell_h: f32::from(self.cell.1),
            gap: crate::splits::GAP,
        };
        Some((m, (2.0 * x, above + 2.0 * y)))
    }
}
