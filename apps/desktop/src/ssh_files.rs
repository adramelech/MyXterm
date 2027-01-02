//! Files-only SSH tabs (SFTP-110, docs/design/SSH_FILES_ONLY.md) from the workspace: a Commander tab with an SSH
//! connection of its own that asks for no terminal and no shell. Every one of them starts as a tab that isn't connected
//! yet ([`ColdTab`]) and takes its place, so the questions before a connection (a team's new address, who signs in), the
//! saved logins and the PROD rules are the ones of every other tab. The connection is made by [`Workspace::ssh_view`],
//! as for a terminal, and reconnects by [`Workspace::reconnect_pane`].

use super::workspaces_view::{ColdTab, Plan, Why};
use super::*;
use crate::reconnect::{Ask, Press};
use myxterm_sessions::workspaces::{SavedPane, SavedTab};

/// The connection of a files-only tab, by the tab's view.
pub(super) struct Carrier {
    pub pane: gpui::WeakEntity<TerminalView>,
    pub session: Option<String>,
    /// What the workspace hears from the pane, for as long as the tab is there.
    _events: gpui::Subscription,
}

impl Carrier {
    /// Whether session `e` leads to where this connection is.
    pub(super) fn leads_there(&self, e: &Entry, cx: &App) -> bool {
        (self.pane.upgrade()).is_none_or(|p| match p.read(cx).identity() {
            Identity::Ssh(t) => still_leads_to(e, t),
            _ => false,
        })
    }
}

impl Workspace {
    /// Opens the files of saved SSH session `e`, after one press: the tab they are open in, or a new one. It is the
    /// normal way to open a session set to "Files only", and "Open files only" in the menu for any other.
    pub(super) fn open_ssh_files(
        &mut self,
        e: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if e.kind != Kind::Ssh {
            return;
        }
        if let Some(i) = self.ssh_files_tab_of(e, cx) {
            self.activate(i, window, cx);
            let pane = match self.tabs.get(i) {
                Some(Tab::Commander(v)) => v.read(cx).carrier().cloned(),
                _ => None,
            };
            // Opening it is asking for it, as for a dropped terminal: PROD arms first.
            if let Some(pane) = pane.filter(|p| p.read(cx).link().is_down()) {
                self.press_reconnect(&pane, &e.name, cx);
            }
            return;
        }
        if let Some(text) = self.sync_connecting(&e.id, cx) {
            self.info = Some(text);
        }
        // A tab that waits for its Connect with nothing else in it.
        let waits = self.tabs.iter().position(|t| {
            matches!(t, Tab::Cold(c) if c.saved.panes.len() == 1
                && c.has_session(&e.id)
                && (c.files_once || e.opens_files()))
        });
        if let Some(i) = waits {
            self.activate(i, window, cx);
            self.connect_cold(i, Why::Asked, window, cx);
            return;
        }
        let pane = SavedPane::session(&e.id, &e.name, e.environment.as_deref());
        self.open_waiting(pane, None, !e.opens_files(), window, cx);
    }

    /// "Open files only" for session `id`, or the reason it can't be.
    pub(super) fn open_files_only(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.entry_by_id(id).cloned() {
            Some(e) if e.kind == Kind::Ssh => {
                if let Some(why) = crate::edition::refusal(crate::edition::STORE, &e) {
                    return self.open_edition(Some(why), window, cx);
                }
                crate::app_settings::push_recent(&mut self.recent, &e.id);
                self.save_settings();
                self.note_last(&e.id, myxterm_sessions::last::Outcome::Opened, cx);
                self.web.disarm();
                self.open_ssh_files(&e, window, cx)
            }
            Some(e) if e.kind.files_only() => self.open_entry(&e, false, window, cx),
            _ => {
                self.info = Some(tr!("Select a saved SSH session first").to_owned());
                cx.notify();
            }
        }
    }

    /// "Open files" in terminal pane `view`, whose account has no terminal (BUG-313): a files-only tab for the same
    /// account, which signs in anew. The pane stays as it is.
    pub(super) fn open_files_of(
        &mut self,
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Identity::Ssh(target) = view.read(cx).identity().clone() else {
            return;
        };
        let entry = (self.session_of_pane(view).flatten())
            .and_then(|id| self.entry_by_id(&id))
            .cloned();
        match entry {
            // The button is about the account in this pane, never about another place that the session names now.
            Some(e) if moved_from(&e, &target) => {
                self.banner = Some(
                    tr!("The session was changed and leads somewhere else now: open its files from the session tree.")
                        .to_owned(),
                );
                cx.notify();
            }
            Some(e) => self.open_files_only(&e.id, window, cx),
            // Typed, or its session is gone: where the pane went, by the same way.
            None => {
                let pane = SavedPane::ssh(&target.label());
                let quick = who_view::Quick {
                    target,
                    save: false,
                };
                self.open_waiting(pane, Some(quick), true, window, cx)
            }
        }
    }

    /// Whether "Open files only" can act on the selected session.
    pub(super) fn selected_has_files(&self) -> bool {
        (self.selected.as_deref())
            .and_then(|id| self.entry_by_id(id))
            .is_some_and(|e| e.kind == Kind::Ssh || e.opens_files())
    }

    /// The files-only tab of session `e`. One that is still where the session led before it was edited isn't: that is
    /// another machine (GHSA-46cm-f6wh-mw2h, review R1 B1).
    pub(super) fn ssh_files_tab_of(&self, e: &Entry, cx: &App) -> Option<usize> {
        self.tabs.iter().position(|t| {
            matches!(t, Tab::Commander(v) if (self.ssh_files.get(&v.entity_id()))
                .is_some_and(|c| c.session.as_deref() == Some(e.id.as_str()) && c.leads_there(e, cx)))
        })
    }

    /// Whether `view` is the connection of a files-only tab that is elsewhere than session `e` leads now.
    pub(super) fn ssh_files_moved(&self, view: gpui::EntityId, e: &Entry, cx: &App) -> bool {
        (self.ssh_files.values()).any(|c| c.pane.entity_id() == view && !c.leads_there(e, cx))
    }

    /// The files-only tab that holds `pane`.
    pub(super) fn files_tab_of_pane(
        &self,
        pane: &Entity<TerminalView>,
    ) -> Option<(usize, Entity<CommanderView>)> {
        self.tabs.iter().enumerate().find_map(|(i, t)| match t {
            Tab::Commander(v) => (self.ssh_files.get(&v.entity_id()))
                .is_some_and(|c| c.pane.entity_id() == pane.entity_id())
                .then(|| (i, v.clone())),
            _ => None,
        })
    }

    /// The saved session of `pane`: a pane of a terminal tab, or the connection of a files-only tab. `None`: neither.
    pub(super) fn session_of_pane(&self, pane: &Entity<TerminalView>) -> Option<Option<String>> {
        let panes = self.tabs.iter().filter_map(|t| match t {
            Tab::Terminal(t) => t.panes.iter().find(|p| p.view == *pane),
            _ => None,
        });
        panes.map(|p| p.session.clone()).next().or_else(|| {
            (self.ssh_files.values())
                .find(|c| c.pane.entity_id() == pane.entity_id())
                .map(|c| c.session.clone())
        })
    }

    /// Whether open tab or pane `view` holds files and no terminal, for one of an SSH session.
    pub(super) fn is_ssh_files(&self, view: gpui::EntityId) -> bool {
        self.ssh_files.values().any(|c| c.pane.entity_id() == view)
    }

    /// Whether cold tab `t` opens files instead of a terminal when it connects.
    pub(super) fn opens_files(&self, t: &ColdTab) -> bool {
        let [p] = t.saved.panes.as_slice() else {
            return false;
        };
        t.files_once
            || (p.session.as_deref())
                .and_then(|id| self.entry_by_id(id))
                .is_some_and(|e| e.kind == Kind::Ssh && e.opens_files())
    }

    /// The last step of connecting cold tab `i`: its files-only tab takes its place. `Err`: nothing was started, and the
    /// card says why.
    pub(super) fn files_into_cold(
        &mut self,
        i: usize,
        plan: Plan,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(Tab::Cold(t)) = self.tabs.get(i) else {
            return Err(String::new());
        };
        let (uid, once) = (t.uid, t.files_once);
        let (target, session) = match plan {
            Plan::Entry(e) => (target_of(&e)?, Some(e.id.clone())),
            Plan::Named(t, id) => (*t, Some(id)),
            Plan::Ssh(t) => (*t, None),
            Plan::Local(_) => return Err(tr!("this tab has no files to open").to_owned()),
        };
        let entry = (session.as_deref())
            .and_then(|id| self.entry_by_id(id))
            .cloned();
        if let Some(why) =
            (entry.as_ref()).and_then(|e| crate::edition::refusal(crate::edition::STORE, e))
        {
            return Err(crate::edition::see_more(why));
        }
        let target = target.for_files();
        target.can_carry_files()?;
        let (pane, link) = (self.ssh_view(target.clone(), session.as_deref(), None, cx))
            .map_err(|e| e.to_string())?;
        let events = self.wire_carrier(&pane, session.as_deref(), cx);
        let env = self.session_env(session.as_deref());
        // Who signs in may be known only from the saved login.
        let target = match pane.read(cx).identity() {
            Identity::Ssh(t) => t.clone(),
            _ => target,
        };
        let fc = cx.new(|cx| FileConn::new(&target, link, env, cx));
        let name = entry
            .as_ref()
            .map_or_else(|| target.label(), |e| e.name.clone());
        let view = cx.new(|cx| CommanderView::new_ssh(fc, pane.clone(), name, cx));
        self.wire_commander(&view, cx);
        let key = view.entity_id();
        if let Some(id) = session.clone().filter(|_| !once) {
            self.files_ids.insert(key, id);
        }
        let carrier = Carrier {
            pane: pane.downgrade(),
            session: session.clone(),
            _events: events,
        };
        self.ssh_files.insert(key, carrier);
        if let Some(id) = &session {
            crate::app_settings::push_recent(&mut self.recent, id);
            self.save_settings();
        }
        let handle = view.focus_handle(cx);
        self.groups.rekey(uid, key.as_u64());
        self.forget_tab(uid);
        self.tabs[i] = Tab::Commander(view);
        // The tab keeps its place in the most-recently-used order under its new key.
        for k in self.tab_mru.iter_mut().filter(|k| **k == uid) {
            *k = key.as_u64();
        }
        if focus {
            window.focus(&handle, cx);
        }
        if !self.tabs.iter().any(|t| matches!(t, Tab::Cold(_))) {
            self.wsp.bar = false;
        }
        self.tabs_changed(cx);
        cx.notify();
        Ok(())
    }

    /// What the workspace does for the pane behind a files-only tab: what [`Workspace::wire_pane`] does about the
    /// connection, and nothing about a terminal (multi-input, logs, the Files dock, history).
    fn wire_carrier(
        &mut self,
        pane: &Entity<TerminalView>,
        session: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui::Subscription {
        let sub = self.hub_subscribe(
            pane,
            cx,
            |ws, pane, ev: &TerminalEvent, window, cx| match ev {
                TerminalEvent::TitleChanged => cx.notify(),
                TerminalEvent::Exited | TerminalEvent::Attention => {
                    ws.note_signed_in(pane, cx);
                    ws.note_last_of(pane, cx);
                    cx.notify()
                }
                TerminalEvent::CloseRequested => {
                    if let Some((i, _)) = ws.files_tab_of_pane(pane) {
                        ws.request_close(vec![i], window, cx)
                    }
                }
                TerminalEvent::ReconnectRequested(req) => ws.reconnect_pane(pane, req, cx),
                TerminalEvent::ConnectionDetails => ws.open_conn_details_of(pane, window, cx),
                TerminalEvent::OpenCredentials => ws.open_credentials(window, cx),
                TerminalEvent::EditSession => {
                    if let Some(id) = ws.session_of_pane(pane).flatten() {
                        ws.open_editor(Some(id), Vec::new(), window, cx);
                    }
                }
                TerminalEvent::AssignCredential {
                    session,
                    made_for,
                    credential,
                    label,
                } => ws.assign_remembered(session, made_for, credential, label, cx),
                // Of a terminal, a split or an automatic reconnect, which a files-only tab has none of. "Reconnect" on a
                // note is for what waited because the host's key was replaced: nothing of it is asked for here.
                TerminalEvent::Output
                | TerminalEvent::Alert(_)
                | TerminalEvent::Input(_)
                | TerminalEvent::Pasted { .. }
                | TerminalEvent::PasteStopped
                | TerminalEvent::FilesWanted
                | TerminalEvent::CwdChanged
                | TerminalEvent::Submitted
                | TerminalEvent::AutoUp(_)
                | TerminalEvent::AutoChanged
                | TerminalEvent::TakenBack
                | TerminalEvent::ReconnectLive
                | TerminalEvent::OpenFiles
                | TerminalEvent::DuplicateRequested
                | TerminalEvent::ContextMenu { .. }
                | TerminalEvent::Log(_)
                | TerminalEvent::Pane(_)
                | TerminalEvent::MultiInputPress(_)
                | TerminalEvent::ConnectTo(_)
                | TerminalEvent::OpenAddress(..)
                | TerminalEvent::LinkWaits
                | TerminalEvent::BringBack(_)
                | TerminalEvent::BackStop
                | TerminalEvent::Command { .. } => {}
            },
        );
        let prod = self.session_is_prod(session);
        let env = self.session_env(session);
        let (colours, options) = (self.session_colours(session), self.session_options(session));
        pane.update(cx, |v, cx| {
            v.set_saved(session.is_some(), cx);
            v.bind_session(session.map(str::to_string), prod, env);
            v.set_colours(colours, cx);
            v.set_options(options, cx);
        });
        sub
    }

    /// The reconnect bar's Reconnect, asked for from elsewhere (PROD: it arms, and the window says so).
    pub(super) fn press_reconnect(
        &mut self,
        pane: &Entity<TerminalView>,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let p = pane.update(cx, |v, cx| v.press(Ask::Reconnect, cx));
        if matches!(p, Press::Armed(_)) {
            self.banner = Some(tr!(
                safety,
                "\"{name}\" is PROD: open it again, or press R in the pane, to reconnect.",
                name = name
            ));
        }
        cx.notify();
    }

    /// `pane` was connected anew: when it is behind a files-only tab, the files go on over the new connection.
    pub(super) fn rebind_ssh_files(
        &mut self,
        pane: &Entity<TerminalView>,
        link: Option<myxterm_sshterm::EngineLink>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, view)) = self.files_tab_of_pane(pane) else {
            return false;
        };
        view.update(cx, |v, cx| v.carrier_restarted(link, cx));
        true
    }

    /// Saved sessions or labels changed: each files-only SSH tab follows its session as [`Workspace::rebind_open`] does
    /// for a terminal. A session that became PROD guards at once.
    pub(super) fn sync_ssh_files(&mut self, cx: &mut Context<Self>) {
        let mut next = Vec::new();
        for t in &self.tabs {
            let Tab::Commander(v) = t else { continue };
            let Some(c) = self.ssh_files.get(&v.entity_id()) else {
                continue;
            };
            let (Some(pane), Some(id)) = (c.pane.upgrade(), c.session.as_deref()) else {
                continue;
            };
            let bound = {
                let p = pane.read(cx);
                Safety {
                    prod: p.link().prod(),
                    env: p.environment().map(str::to_string),
                }
            };
            let entry = self.entry_by_id(id);
            // Its new name is the new place's: the tab keeps the one it was opened with, and its PROD guards.
            let here = entry.filter(|e| c.leads_there(e, cx));
            let keeps = tab_place::keeps_prod(bound.prod, || here.is_some());
            next.push((
                v.clone(),
                pane,
                bound.now(entry.filter(|_| !keeps)),
                here.map(|e| e.name.clone()),
                self.session_colours(Some(id)),
                self.session_options(Some(id)),
            ));
        }
        for (view, pane, safety, name, colours, options) in next {
            let fc = view.read(cx).connection().clone();
            if let Some(s) = safety {
                let became_prod = s.prod && !pane.read(cx).link().prod();
                let env = s.env.clone();
                pane.update(cx, |p, cx| p.rebind_safety(s.prod, s.env, cx));
                fc.update(cx, |f, cx| f.set_environment(env, cx));
                if let Some(l) = fc.read(cx).link().filter(|_| became_prod) {
                    l.became_prod();
                }
            }
            pane.update(cx, |p, cx| {
                p.set_colours(colours, cx);
                p.set_options(options, cx);
            });
            if let Some(name) = name {
                view.update(cx, |v, cx| v.rename_carrier(name, cx));
            }
        }
    }

    /// A tab of one pane that waits, is shown, and connects now ([`ColdTab::files_once`]).
    pub(super) fn open_waiting(
        &mut self,
        pane: SavedPane,
        quick: Option<who_view::Quick>,
        files_once: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let i = self.put_waiting(pane, quick, files_once, window, cx);
        self.connect_cold(i, Why::Asked, window, cx);
        self.tabs_changed(cx);
        cx.notify();
    }

    /// The tab of [`Self::open_waiting`] in front, and nothing connects before its own Connect.
    pub(super) fn put_waiting(
        &mut self,
        pane: SavedPane,
        quick: Option<who_view::Quick>,
        files_once: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let saved = SavedTab {
            panes: vec![pane],
            ..SavedTab::default()
        };
        let mut t = self.new_cold(saved, cx);
        t.ask.quick = quick;
        t.files_once = files_once;
        // Cold tabs live in the main window (issue #342). Asked for in a detached one, that window gives the keyboard
        // up at once: what is typed on must not reach the shell shown there.
        if self.strip_in(window) != MAIN_STRIP {
            window.blur(cx);
        }
        let i = self.push_tab(MAIN_STRIP, Tab::Cold(t));
        self.activate(i, window, cx);
        self.tabs_changed(cx);
        cx.notify();
        i
    }
}

#[cfg(test)]
#[path = "ssh_files_tests.rs"]
pub(crate) mod tests;
