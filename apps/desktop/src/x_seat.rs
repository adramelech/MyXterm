//! MyXterm's own X server as the terminal pane of its connection sees it (SSH-018): the pane tells it that the person used
//! the terminal, offers to start it, and shows quietly that it runs.

use super::*;
use myxterm_l10n::trn;
use myxterm_sshterm::own_x::XServerSeat;

pub(super) struct XHere {
    seat: XServerSeat,
    _changes: Task<()>,
}

impl TerminalView {
    /// This connection has an X server of its own.
    pub(crate) fn x_server_is(&mut self, seat: XServerSeat, cx: &mut Context<Self>) {
        let mut changes = seat.clone();
        let task = cx.spawn(async move |this, cx| {
            loop {
                let more = changes.changed().await;
                let runs = changes.is_running();
                let done = this.update(cx, |v, cx| {
                    // It runs, or never will again: nothing to start.
                    if runs || !more {
                        (v.notes).retain(|n| n.action != Some(NoteAction::StartXServer));
                    }
                    cx.notify();
                });
                if done.is_err() || !more {
                    return;
                }
            }
        });
        self.x_server = Some(XHere {
            seat,
            _changes: task,
        });
    }

    pub(crate) fn x_seat(&self) -> Option<XServerSeat> {
        self.x_server.as_ref().map(|x| x.seat.clone())
    }

    /// A key or a paste of the person goes to the session now. Before its bytes, so that a program they start is asked
    /// about and not refused. Never from [`Self::send_input`], [`Self::send_paste`] or [`Self::insert_command`].
    pub(super) fn person_typed(&self) {
        if let Some(x) = &self.x_server {
            x.seat.person_typed();
        }
    }

    /// The palette's "Start MyXterm's X server": the keyboard's way to the line's button.
    pub(super) fn start_x_server(
        &mut self,
        _: &StartXServer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notes
            .retain(|n| n.action != Some(NoteAction::StartXServer));
        window.focus(&self.focus, cx);
        if let Some(x) = &self.x_server {
            x.seat.start();
        }
        cx.notify();
    }

    /// The plate in the identity strip while the server runs, also without a window and so without a tab.
    pub(super) fn x_running(&self) -> bool {
        self.x_server.as_ref().is_some_and(|x| x.seat.is_running())
    }

    /// Its text on hover, made when it is shown.
    pub(super) fn x_words(&self) -> String {
        let n = self.x_server.as_ref().map_or(0, |x| x.seat.programs());
        trn!(
            n = n,
            one = "MyXterm's X server runs for this connection. {n} remote program is connected.",
            other =
                "MyXterm's X server runs for this connection. {n} remote programs are connected."
        )
    }
}
