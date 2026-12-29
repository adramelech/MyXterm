//! The remote side of a files-only SSH tab (SFTP-110). Its connection belongs to a terminal pane that the Commander holds:
//! the pane is the place where the host's key is checked and every question of the sign-in is asked, for both engines,
//! exactly as in a terminal tab. It is in place of the file list while it signs in, whenever it asks something, and after
//! its connection ended; the list is there in between. Nothing here connects: the workspace does (`ssh_files.rs`).

use super::*;
use crate::files_panel::FilesPanel;
use crate::terminal_view::{Identity, TerminalEvent};

/// What is on the remote side.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// The pane: it signs in, asks something, or its connection ended.
    Pane,
    List,
    /// Single files by path.
    Scp,
}

pub(super) struct Carrier {
    pub pane: Entity<TerminalView>,
    /// The saved session's name, or the address.
    name: String,
    /// The files answered over the present connection: it is signed in. The built-in engine says so itself.
    answered: bool,
    /// What the last frame showed, and what has the keyboard when it isn't the list.
    drawn: Shown,
    root: FocusHandle,
    /// The server has no SFTP: single files by path.
    scp: Option<Entity<FilesPanel>>,
}

impl CommanderView {
    /// A files-only tab over the connection of `pane`, which only this tab shows.
    pub(crate) fn new_ssh(
        fc: Entity<FileConn>,
        pane: Entity<TerminalView>,
        name: String,
        cx: &mut Context<Self>,
    ) -> CommanderView {
        let mut v = Self::build(fc, None, String::new(), None, cx);
        v._subs.push(cx.observe(&pane, |_, _, cx| cx.notify()));
        v._subs
            .push(cx.subscribe(&pane, |v, _, ev: &TerminalEvent, cx| {
                if matches!(ev, TerminalEvent::Submitted | TerminalEvent::Attention) {
                    v.look_again(cx);
                }
            }));
        v.active = Side::Remote;
        v.carrier = Some(Carrier {
            pane,
            name,
            answered: false,
            drawn: Shown::Pane,
            root: cx.focus_handle(),
            scp: None,
        });
        v.carrier_state(cx);
        v
    }

    /// The pane whose connection this tab holds.
    pub(crate) fn carrier(&self) -> Option<&Entity<TerminalView>> {
        self.carrier.as_ref().map(|c| &c.pane)
    }

    pub(super) fn carrier_name(&self) -> Option<&str> {
        self.carrier.as_ref().map(|c| c.name.as_str())
    }

    pub(crate) fn rename_carrier(&mut self, name: String, cx: &mut Context<Self>) {
        if let Some(c) = &mut self.carrier {
            c.name = name;
            cx.notify();
        }
    }

    /// The connection was made anew in the same pane.
    pub(crate) fn carrier_restarted(
        &mut self,
        link: Option<myxterm_sshterm::EngineLink>,
        cx: &mut Context<Self>,
    ) {
        let Some(c) = &mut self.carrier else { return };
        let Identity::Ssh(target) = c.pane.read(cx).identity().clone() else {
            return;
        };
        c.answered = false;
        c.scp = None;
        self.fc.update(cx, |f, cx| f.rebind_to(&target, link, cx));
    }

    /// Whether the connection is up: signed in and not ended.
    pub(crate) fn carrier_up(&self, cx: &App) -> bool {
        self.carrier.as_ref().is_some_and(|c| {
            !c.pane.read(cx).exited()
                && match self.fc.read(cx).link() {
                    Some(l) => l.is_up(),
                    None => c.answered,
                }
        })
    }

    fn carrier_shown(&self, cx: &App) -> Shown {
        match &self.carrier {
            // A question comes with the tab's badge: it is where it can be answered, whenever it comes.
            Some(c) if !self.carrier_up(cx) || c.pane.read(cx).needs_attention(cx) => Shown::Pane,
            Some(c) if c.scp.is_some() && matches!(self.conn, Conn::Scp(_)) => Shown::Scp,
            _ => Shown::List,
        }
    }

    /// The state of the files changed ([`CommanderView::sync_state`]).
    pub(super) fn carrier_state(&mut self, cx: &mut Context<Self>) {
        let fc = self.fc.clone();
        let Some(c) = &mut self.carrier else { return };
        if matches!(self.conn, Conn::Ready | Conn::Scp(_) | Conn::NoSftp(_)) {
            c.answered = true;
        }
        if matches!(self.conn, Conn::Scp(_))
            && c.scp.is_none()
            && let Identity::Ssh(target) = c.pane.read(cx).identity().clone()
        {
            c.scp = Some(cx.new(|cx| FilesPanel::for_commander(fc, &target, cx)));
        }
    }

    /// The files stop waiting for the system's ssh after a while. An answer given to it after that starts them again: no
    /// timer looks for it.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        if !self.carrier_up(cx)
            && self.carrier().is_some_and(|p| !p.read(cx).exited())
            && matches!(self.conn, Conn::Unavailable(_))
        {
            self.fc.update(cx, |f, cx| f.connect(cx));
        }
    }

    /// Before a frame: when the pane gives its place to the list or takes it back, the keyboard goes along if it was
    /// there. It never comes from anywhere else.
    pub(super) fn sync_carrier(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.carrier_shown(cx);
        let Some(c) = &mut self.carrier else { return };
        if c.drawn == shown {
            return;
        }
        let was = std::mem::replace(&mut c.drawn, shown);
        let had = match was {
            Shown::List => {
                self.remote.focus.is_focused(window)
                    || self.card.is_none() && self.card_focus.is_focused(window)
            }
            // An answer gives the keyboard back to the terminal, which the last frame had no place for under the card: a
            // server that lets the user in before the next frame is drawn finds it there.
            Shown::Pane => {
                c.pane.focus_handle(cx).is_focused(window) || c.root.contains_focused(window, cx)
            }
            Shown::Scp => c.root.contains_focused(window, cx),
        };
        if was == Shown::Pane {
            // Hidden with the pane, and maybe not read yet.
            let notes = c.pane.read(cx).note_texts();
            if !notes.is_empty() {
                self.notice = Some(notes.join(" "));
            }
        }
        if had {
            let h = self.side_focus(Side::Remote, cx);
            window.focus(&h, cx);
        }
    }

    /// What has the keyboard on the remote side instead of the list.
    pub(super) fn carrier_focus(&self, cx: &App) -> Option<FocusHandle> {
        let c = self.carrier.as_ref()?;
        match self.carrier_shown(cx) {
            Shown::Pane => Some(c.pane.focus_handle(cx)),
            Shown::Scp => c.scp.as_ref()?.read(cx).scp_focus(),
            Shown::List => None,
        }
    }

    /// What is in place of the list and its rows: the pane, or the SCP mode.
    pub(super) fn carrier_body(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let c = self.carrier.as_ref()?;
        let body: gpui::AnyView = match self.carrier_shown(cx) {
            Shown::Pane => c.pane.clone().into(),
            Shown::Scp => c.scp.clone()?.into(),
            Shown::List => return None,
        };
        Some(
            div()
                .debug_selector(|| "cmd-carrier".into())
                .flex_1()
                .min_h_0()
                .track_focus(&c.root)
                .capture_any_mouse_down(cx.listener(|v, _, _, cx| {
                    if v.active != Side::Remote {
                        v.active = Side::Remote;
                        cx.notify();
                    }
                }))
                .child(body)
                .into_any_element(),
        )
    }

    /// The plate beside the name: how the files travel; the second one: they don't now.
    pub(super) fn carrier_plates(&self, cx: &App) -> (&'static str, bool) {
        let scp = matches!(self.conn, Conn::Scp(_));
        let lost = self.carrier_up(cx) && !matches!(self.conn, Conn::Ready | Conn::Scp(_))
            || self.carrier().is_some_and(|p| p.read(cx).exited());
        let opening = matches!(self.conn, Conn::Starting | Conn::Waiting);
        (if scp { "SCP" } else { "SFTP" }, lost && !opening)
    }
}
