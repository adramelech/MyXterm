//! Whether an open tab is still where its saved session leads. A session edited to lead elsewhere isn't open in its old tab:
//! that one is another machine (GHSA-46cm-f6wh-mw2h, BUG-314). Every lookup that brings a session's tab to the front, or
//! says that it is open, asks here.

use super::*;

impl Workspace {
    /// Whether pane `p` of a terminal tab is where session `e` leads.
    pub(super) fn pane_leads_to(&self, p: &Pane, e: &Entry, cx: &App) -> bool {
        use crate::terminal_view::is_device_of;
        match p.view.read(cx).identity() {
            Identity::Ssh(t) => still_leads_to(e, t),
            // The SSH session it goes through may lead to another server by now.
            at @ Identity::Telnet { via: Some(v), .. } => {
                is_device_of(at, e)
                    && (self.telnet_via(e)).is_ok_and(|now| now.is_some_and(|now| now.same_way(v)))
            }
            at @ (Identity::Telnet { via: None, .. } | Identity::Serial { .. }) => {
                is_device_of(at, e)
            }
            Identity::Mosh { label, .. } => {
                e.kind == Kind::Mosh && connect::mosh_label(e).is_ok_and(|now| now == *label)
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
            Tab::Rdp(v) => v.read(cx).leads_there(Some(e)),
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
