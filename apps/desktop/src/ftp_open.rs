//! Opening FTP and FTPS sessions from the workspace (PROTO-006, issue #474): a Commander tab with a connection of its
//! own. The steps before the connection are in `ftp_conn.rs`, their cards in `ftp_card.rs`; this is the wiring. One
//! tab per saved session: opening it again shows that tab. Bulk open and a restored workspace make tabs that wait for
//! their own Connect, PROD or not: each of them may ask for a password or a certificate.

use super::*;
use crate::file_conn::ConnEvent;
use crate::file_conn::ftp::FtpTarget;

impl Workspace {
    /// Opens a saved FTP session after one press of Open: its tab, connecting (or asking what it has to ask first).
    pub(super) fn open_ftp(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.ftp_tab_of(&entry.id) {
            self.activate(i, window, cx);
            // Opening it is asking for it, as for a dropped SSH tab (issue #327). On PROD its own button is pressed.
            if let Some(Tab::Commander(v)) = self.tabs.get(i)
                && !entry.is_prod()
                && v.read(cx).ftp_idle(cx)
            {
                let v = v.clone();
                v.update(cx, |v, cx| v.ftp_open(window, cx));
            }
            return;
        }
        match self.ftp_tab_at_end(entry, cx) {
            Ok(view) => {
                self.activate(self.strip_range(MAIN_STRIP).end - 1, window, cx);
                view.update(cx, |v, cx| v.ftp_open(window, cx));
            }
            Err(why) => {
                self.banner = Some(tr!(
                    "Can't open \"{name}\": {why}",
                    name = entry.name,
                    why = why
                ));
                cx.notify();
            }
        }
    }

    /// Bulk open's FTP sessions: each gets a tab that waits for its own Connect.
    pub(super) fn open_ftp_many(
        &mut self,
        entries: &[Entry],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = self.strip_range(MAIN_STRIP).end;
        let mut bad = Vec::new();
        for e in entries {
            if !self.is_open(&e.id) && self.ftp_tab_at_end(e, cx).is_err() {
                bad.push(e.name.clone());
            }
        }
        if self.strip_range(MAIN_STRIP).end > first {
            self.activate(first, window, cx);
        }
        if !bad.is_empty() {
            let names = crate::lang::and_list(bad);
            self.push_toast(
                tr!("Not opened, the host isn't valid: {names}", names = names),
                cx,
            );
        }
    }

    fn ftp_tab_of(&self, id: &str) -> Option<usize> {
        self.tabs.iter().position(
            |t| matches!(t, Tab::Commander(v) if self.ftp_ids.get(&v.entity_id()).is_some_and(|s| s == id)),
        )
    }

    /// A new tab of `entry` at the end of the tab bar, not shown and not connected.
    pub(super) fn ftp_tab_at_end(
        &mut self,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Result<Entity<CommanderView>, String> {
        let target = FtpTarget::of(entry)?;
        let env = entry.environment.clone();
        let fc = cx.new(|cx| FileConn::new_ftp(target, env, cx));
        let sub = self.hub_subscribe(&fc, cx, |ws, _, ev: &ConnEvent, _, cx| {
            if let ConnEvent::AssignCredential {
                session,
                credential,
                label,
            } = ev
            {
                ws.assign_remembered(session, credential, label, cx);
            }
        });
        self._subs.push(sub);
        let name = entry.name.clone();
        let view = cx.new(|cx| CommanderView::new_ftp(fc, name, cx));
        self.ftp_ids.insert(view.entity_id(), entry.id.clone());
        self.push_tab(MAIN_STRIP, Tab::Commander(view.clone()));
        Ok(view)
    }

    /// How many transfers and file operations of the FTP tabs among `tabs` a close would stop.
    pub(super) fn ftp_work_of(&self, tabs: &[usize], cx: &App) -> usize {
        tabs.iter()
            .filter_map(|&i| match self.tabs.get(i) {
                Some(Tab::Commander(v)) => Some(v.read(cx).work_lost_on_close(cx)),
                _ => None,
            })
            .sum()
    }
}

#[cfg(test)]
#[path = "ftp_ui_tests.rs"]
mod ftp_ui_tests;
