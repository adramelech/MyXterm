//! Opening files-only sessions (FTP and FTPS: PROTO-006, issue #474; S3: PROTO-007) from the workspace: a Commander tab
//! with a connection of its own. The steps before the connection are in the `myxterm-file-login` crate (wired up in
//! `ftp_conn.rs`), their cards in `ftp_card.rs`. One
//! tab per saved session: opening it again shows that tab. Bulk open and a restored workspace make tabs that wait for
//! their own Connect, PROD or not: each of them may ask for a password or a certificate.

use super::*;
use crate::file_conn::ConnEvent;
use crate::file_conn::own::problem_text;
use myxterm_file_login::Target;

impl Workspace {
    /// Opens a saved FTP or S3 session after one press of Open: its tab, connecting (or asking what it has to ask first).
    pub(super) fn open_files_session(
        &mut self,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(i) = self.files_tab_of(entry, cx) {
            self.activate(i, window, cx);
            // Opening it is asking for it, as for a dropped SSH tab (issue #327). On PROD its own button is pressed.
            if let Some(Tab::Commander(v)) = self.tabs.get(i)
                && !entry.is_prod()
                && v.read(cx).login_idle(cx)
            {
                let v = v.clone();
                v.update(cx, |v, cx| v.login_open(window, cx));
            }
            return;
        }
        match self.files_tab_at_end(entry, cx) {
            Ok(view) => {
                self.activate(self.strip_range(MAIN_STRIP).end - 1, window, cx);
                view.update(cx, |v, cx| v.login_open(window, cx));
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

    /// Bulk open's files-only sessions: each gets a tab that waits for its own Connect.
    pub(super) fn open_files_sessions(
        &mut self,
        entries: &[Entry],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = self.strip_range(MAIN_STRIP).end;
        let mut bad = Vec::new();
        for e in entries {
            if !self.is_open(&e.id, cx)
                && (connect::team_settled(e).is_err() || self.files_tab_at_end(e, cx).is_err())
            {
                bad.push(e.name.clone());
            }
        }
        if self.strip_range(MAIN_STRIP).end > first {
            self.activate(first, window, cx);
        }
        if !bad.is_empty() {
            let names = crate::lang::and_list(bad);
            self.push_hint(
                tr!(
                    "Not opened, their settings aren't valid: {names}",
                    names = names
                ),
                cx,
            );
        }
    }

    /// The tab of FTP or S3 session `e`. One that is still where the session led before it was edited isn't: those are
    /// another server's files (BUG-314).
    fn files_tab_of(&self, e: &Entry, cx: &App) -> Option<usize> {
        self.tabs.iter().position(|t| {
            matches!(t, Tab::Commander(v) if (self.files_ids.get(&v.entity_id())).is_some_and(|s| *s == e.id)
                && self.tab_leads_to(t, e, cx))
        })
    }

    /// A new tab of `entry` at the end of the tab bar, not shown and not connected.
    pub(super) fn files_tab_at_end(
        &mut self,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Result<Entity<CommanderView>, &'static str> {
        let target = Target::of(entry).map_err(problem_text)?;
        let place = |t: &Target| (t.place.clone(), t.user.clone());
        let env = entry.environment.clone();
        let fc = cx.new(|cx| FileConn::new_own(target, env, cx));
        let sub = self.hub_subscribe(&fc, cx, move |ws, fc, ev: &ConnEvent, _, cx| {
            if let ConnEvent::AssignCredential {
                session,
                credential,
                label,
            } = ev
            {
                // Another window may have saved the session meanwhile, and this tab hasn't followed yet.
                let made_for = ws.entry_by_id(session).filter(|e| {
                    let was = fc.read(cx).login().map(|l| place(l.target()));
                    Target::of(e).is_ok_and(|t| Some(place(&t)) == was)
                });
                let made_for = made_for.map(crate::place::of).unwrap_or_default();
                ws.assign_remembered(session, &made_for, credential, label, cx);
                // It wasn't written (a read-only file, a session edited meanwhile): the tab follows what is saved, or
                // it would refuse its own login from now on.
                let real = ws.entry_by_id(session).and_then(|e| e.credential.clone());
                if real.as_ref() != Some(credential) {
                    fc.update(cx, |fc, _| fc.login_not_assigned(credential, real));
                }
            }
        });
        self._subs.push(sub);
        let name = entry.name.clone();
        let view = cx.new(|cx| CommanderView::new_own(fc, name, cx));
        self.wire_commander(&view, cx);
        self.files_ids.insert(view.entity_id(), entry.id.clone());
        self.push_tab(MAIN_STRIP, Tab::Commander(view.clone()));
        Ok(view)
    }

    /// How many transfers and file operations of the files-only tabs among `tabs` a close would stop.
    pub(super) fn files_work_of(&self, tabs: &[usize], cx: &App) -> usize {
        tabs.iter()
            .filter_map(|&i| match self.tabs.get(i) {
                Some(Tab::Commander(v)) => Some(v.read(cx).work_lost_on_close(cx)),
                _ => None,
            })
            .sum()
    }

    /// Files whose unfinished uploads only the tabs among `tabs` know of: a few names, and how many there are.
    pub(super) fn files_left_by(&self, tabs: &[usize], cx: &App) -> (Vec<String>, usize) {
        let (mut names, mut all) = (Vec::new(), 0);
        for &i in tabs {
            if let Some(Tab::Commander(v)) = self.tabs.get(i) {
                let (some, n) = v.read(cx).leftover_names(cx);
                all += n;
                names.extend(some);
            }
        }
        names.truncate(crate::close_sheet::MAX_HOST_LINES);
        (names, all)
    }
}

#[cfg(test)]
#[path = "ftp_ui_tests.rs"]
mod ftp_ui_tests;
