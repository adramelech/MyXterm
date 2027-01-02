//! Whether an open tab is still where its saved session leads. A session edited to lead elsewhere isn't open in its old tab:
//! that one is another machine (GHSA-46cm-f6wh-mw2h, BUG-314). Every lookup that brings a session's tab to the front, or
//! says that it is open, asks here. So does every tab that takes over the safety of its edited session ([`keeps_prod`]).

use super::*;

/// BUG-315: whether an open tab keeps the safety it has, whatever its saved session says now. `prod`: the tab is PROD;
/// `here`: whether it is where the session leads. A PROD tab that stayed at the old place is still on the PROD machine: an
/// edit of the session, which is about another place now, only ever adds PROD to it. The tab takes the session's safety
/// again when it connects to where the session leads. At the same place an edit counts at once, both ways.
pub(crate) fn keeps_prod(prod: bool, here: impl FnOnce() -> bool) -> bool {
    prod && !here()
}

impl Workspace {
    /// What pane `p` enforces: its saved session's state as it is now, unless [`keeps_prod`]. Asked at every keystroke of
    /// multi-input and in every frame, so the places are compared only when the two differ.
    pub(super) fn pane_safety(&self, p: &Pane, cx: &App) -> Safety {
        if p.prod_cluster {
            return Safety {
                prod: true,
                env: Some("prod".into()),
            };
        }
        let Some(id) = p.session.as_deref() else {
            return Safety::default();
        };
        let own = {
            let v = p.view.read(cx);
            Safety {
                prod: v.link().prod(),
                env: v.environment().map(str::to_string),
            }
        };
        let entry = self.entry_by_id(id);
        let next = own.now(entry.map(|e| self.guarded(e)).as_deref());
        match (next, entry) {
            (Some(_), Some(e)) if keeps_prod(own.prod, || self.pane_leads_to(p, e, cx)) => own,
            (next, _) => next.unwrap_or(own),
        }
    }

    /// The safety of a new pane at `at` for saved session `session`. A copy of a tab that stayed at the old place (a
    /// split, a duplicate) is on the same PROD machine as that one.
    pub(super) fn first_safety(&self, session: Option<&str>, at: &Identity, cx: &App) -> Safety {
        let Some(e) = session.and_then(|id| self.entry_by_id(id)) else {
            return Safety::default();
        };
        let now = Safety::of(&self.guarded(e));
        if now.prod || self.leads_to(at, e) {
            return now;
        }
        (self.tabs.iter())
            .filter_map(|t| match t {
                Tab::Terminal(t) => Some(&t.panes),
                _ => None,
            })
            .flatten()
            .filter(|p| p.session.as_deref() == session && !p.prod_cluster)
            .map(|p| self.pane_safety(p, cx))
            .find(|s| s.prod)
            .unwrap_or(now)
    }

    /// Whether pane `p` of a terminal tab is where session `e` leads.
    pub(super) fn pane_leads_to(&self, p: &Pane, e: &Entry, cx: &App) -> bool {
        self.leads_to(p.view.read(cx).identity(), e)
    }

    /// Whether session `e` leads to `at`.
    fn leads_to(&self, at: &Identity, e: &Entry) -> bool {
        use crate::terminal_view::is_device_of;
        match at {
            Identity::Ssh(t) => still_leads_to(e, t),
            // The SSH session it goes through may lead to another server by now.
            at @ Identity::Telnet { via: Some(v), .. } => {
                is_device_of(at, e)
                    && (self.telnet_via(e)).is_ok_and(|now| now.is_some_and(|now| now.same_way(v)))
            }
            at @ (Identity::Telnet { via: None, .. } | Identity::Serial { .. }) => {
                is_device_of(at, e)
            }
            Identity::Rlogin(p) => {
                e.kind == Kind::Rlogin
                    && crate::rlogin::Plan::of(e, &self.via_session_of(e))
                        .is_ok_and(|now| now.same_destination(p))
            }
            Identity::Mosh { label, .. } => {
                e.kind == Kind::Mosh && crate::mosh_tab::label(e).is_ok_and(|now| now == *label)
            }
            Identity::Local { .. } => e.kind == Kind::Local,
            // Opened from a list of pods, never by a saved session.
            Identity::Pod { .. } => true,
        }
    }

    /// Whether pane `p` is still what saved session `id` opens. `entry`: that session, if it still exists.
    pub(super) fn shows_session(
        &self,
        p: &Pane,
        id: &str,
        entry: Option<&Entry>,
        cx: &App,
    ) -> bool {
        p.is_session(id, cx) && entry.is_none_or(|e| self.pane_leads_to(p, e, cx))
    }

    /// Whether tab `t`, one without terminal panes, is where session `e` leads.
    pub(super) fn tab_leads_to(&self, t: &Tab, e: &Entry, cx: &App) -> bool {
        match t {
            Tab::Rdp(v) => {
                let v = v.read(cx);
                v.leads_there(Some(e)) && v.goes_through(self.vnc_via(e))
            }
            Tab::Vnc(v) => v.read(cx).leads_there(e, self.vnc_via(e)),
            Tab::Web(v) => v.read(cx).leads_there(e),
            Tab::Commander(v) => match self.ssh_files.get(&v.entity_id()) {
                Some(c) => c.leads_there(e, cx),
                None => v.read(cx).login_is_at(e, cx),
            },
            _ => true,
        }
    }

    /// Whether tab `t`, one without terminal panes, is the tab of session `id` and still where the session leads.
    pub(super) fn shows_tab(&self, t: &Tab, id: &str, cx: &App) -> bool {
        self.is_tab_of(t, id) && (self.entry_by_id(id)).is_none_or(|e| self.tab_leads_to(t, e, cx))
    }

    /// Whether open tab or pane `view` is elsewhere than session `e` leads now.
    pub(super) fn moved_on(&self, view: gpui::EntityId, e: &Entry, cx: &App) -> bool {
        self.ssh_files_moved(view, e, cx)
            || self.tabs.iter().any(|t| {
                let of = match t {
                    Tab::Terminal(tt) => {
                        return (tt.panes.iter())
                            .any(|p| p.view.entity_id() == view && !self.pane_leads_to(p, e, cx));
                    }
                    Tab::Rdp(v) => v.entity_id(),
                    Tab::Vnc(v) => v.entity_id(),
                    Tab::Web(v) => v.entity_id(),
                    Tab::Commander(v) => v.entity_id(),
                    _ => return false,
                };
                of == view && !self.tab_leads_to(t, e, cx)
            })
    }
}

#[cfg(test)]
#[path = "tab_place_tests.rs"]
mod tests;
