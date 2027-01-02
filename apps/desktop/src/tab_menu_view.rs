//! The tab context menu and the tab-strip menu in the workspace (TAB_MENU_R1). Which rows a tab gets is decided in
//! [`crate::tab_menu`] (pure, tested); this file gathers the facts, draws the rows and runs them.
//!
//! The menu owns the keyboard while open (R1 M3): opening it remembers what had focus and focuses the menu; Esc,
//! a click outside and the rows that finish here (copy, close) give focus back exactly. Rows whose result is on the
//! tab (reconnect, rename, edit, Files, split) activate the tab first: a user's click, not a background event.
//! The target is the tab's key, resolved when a row runs (R1 M1).

use super::*;
use crate::admin_launch;
use crate::tab_menu::{self, Action, Facts, Row, TabKind};
use myxterm_elevation::shells::AdminShell;
use myxterm_l10n::tr;
use myxterm_spawn_lock::SpawnAlone as _;

/// Issue #360: the administrator rows' state on this copy: `None` hides them (not Windows), `Err` greys them with the
/// reason (found once per run, see [`admin_launch::current`]).
fn admin_row() -> Option<Result<(), &'static str>> {
    admin_launch::current().map(admin_launch::Offer::row)
}

/// Runs `ssh … -O exit` off the UI thread and reaps it (bounded: ssh answers from the local socket).
fn end_control_master(args: Vec<String>) {
    let program = crate::platform::ssh_program();
    std::thread::spawn(move || {
        let child = std::process::Command::new(program)
            .args(&args)
            .env_remove("BW_SESSION")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn_alone();
        if let Ok(mut c) = child {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if let Ok(Some(_)) = c.try_wait() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    });
}

/// A tab being dragged along the strip (by key: the tab set may change while it is in the air).
#[derive(Clone)]
pub(crate) struct DraggedTab {
    pub key: u64,
    /// Its place when the drag started: the drop marker goes on the side the tab will land.
    pub from: usize,
    pub title: gpui::SharedString,
}

/// What follows the pointer while a tab is dragged.
pub(crate) struct TabChip(pub gpui::SharedString);

impl Render for TabChip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .h(px(24.0))
            .flex()
            .items_center()
            .rounded(px(size::R_MD))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::ACCENT))
            .shadow(theme::elevation(2))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(self.0.clone())
    }
}

impl Workspace {
    /// Issue #360: the administrator shell that matches a local tab, by name only: its saved session's shell, else
    /// the shell it runs. The elevated program resolves the path itself.
    fn local_admin_shell(&self, t: &TermTab, cx: &App) -> AdminShell {
        let saved = t
            .pane()
            .session
            .as_deref()
            .and_then(|id| self.entry_by_id(id))
            .and_then(|e| e.shell.clone());
        let running = match t.pane().view.read(cx).identity() {
            Identity::Local { shell } => Some(shell.clone()),
            _ => None,
        };
        AdminShell::for_program(saved.or(running).as_deref())
    }
}

impl Workspace {
    /// Opens the tab or strip menu at `at`. `keyboard`: the first row gets the keyboard cursor.
    pub(super) fn open_tab_menu(
        &mut self,
        target: MenuTarget,
        at: gpui::Point<gpui::Pixels>,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.renaming.is_some() {
            self.end_tab_rename(true, false, window, cx);
        }
        let reopened = matches!(
            self.menu.as_ref().map(|m| &m.target),
            Some(
                MenuTarget::Tab(_) | MenuTarget::Strip | MenuTarget::Plus(_) | MenuTarget::Group(_)
            )
        );
        if !reopened {
            self.menu_return = window.focused(cx).filter(|h| *h != self.menu_focus);
        }
        let rows = self.menu_rows(&target, cx);
        if rows.is_empty() {
            return;
        }
        self.menu_section = tab_menu::Section::Main;
        self.menu_cursor =
            keyboard.then(|| rows.iter().position(|r| r.enabled.is_ok()).unwrap_or(0));
        // Read once here (credential index, no secret), never per frame.
        self.menu_password = match &target {
            MenuTarget::Tab(k) => self
                .tab_index(*k)
                .and_then(|i| self.password_tab(i, cx))
                .filter(|id| self.session_password(id).is_some()),
            _ => None,
        };
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        // A new menu starts unarmed (Fable B1): the armed state lives in the menu, never beside it.
        self.menu = Some(ContextMenu {
            target,
            at,
            armed: None,
            win,
            side: None,
        });
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }

    /// The saved session whose password tab `i` may change: not when the session was edited to lead elsewhere, because the
    /// password typed for the machine in this tab would replace the other one's.
    pub(super) fn password_tab(&self, i: usize, cx: &App) -> Option<String> {
        let t = &self.tabs[i];
        let id = self.tab_session(t)?;
        let here = match t {
            Tab::Terminal(tt) => {
                let e = self.entry_by_id(&id);
                tt.panes
                    .iter()
                    .filter(|p| p.session.as_deref() == Some(&id))
                    .all(|p| self.shows_session(p, &id, e, cx))
            }
            _ => (self.entry_by_id(&id)).is_some_and(|e| self.tab_leads_to(t, e, cx)),
        };
        here.then_some(id)
    }

    /// Shift+F10 / the Menu key on a tab, and "Tab actions…": the menu opens under the tab (the Hosts tab: the
    /// strip's menu, so the key never does nothing).
    pub(super) fn open_tab_menu_by_key(
        &mut self,
        key: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.tab_index(key) else {
            return;
        };
        let target = if matches!(self.tabs[i], Tab::Home) {
            MenuTarget::Strip
        } else {
            MenuTarget::Tab(key)
        };
        let at = match self.tab_bounds.borrow().get(&key) {
            Some(b) => gpui::point(b.origin.x, b.origin.y + b.size.height + px(2.0)),
            // A tab in the overflow list isn't drawn: under the strip, at its start.
            None => gpui::point(
                px(if !self.sidebar_right {
                    self.sidebar_space(window)
                } else {
                    0.0
                } + 8.0),
                px(self.bar_height() + size::TAB_BAR),
            ),
        };
        self.open_tab_menu(target, at, true, window, cx);
    }

    /// A saved session (not an imported, unsaved or detached one) by id.
    pub(super) fn stored_session(&self, id: &str) -> Option<&myxterm_sessions::Entry> {
        self.entry_by_id(id)
            .filter(|e| e.origin == myxterm_sessions::Origin::Saved)
    }

    /// The saved sessions the "+" menu offers (issue #356): the recent ones that are still saved, newest first.
    pub(super) fn plus_sessions(&self) -> Vec<String> {
        self.recent
            .iter()
            .filter(|id| self.stored_session(id).is_some())
            .take(tab_menu::PLUS_RECENT_MAX)
            .cloned()
            .collect()
    }

    /// The "+" menu at `at` (a right click on "+", or its arrow). `keyboard`: opened from the keyboard.
    pub(super) fn open_plus_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.plus_sessions();
        self.open_tab_menu(MenuTarget::Plus(ids), at, keyboard, window, cx);
    }

    /// The arrow after "+", or "+" itself with [`crate::app_settings::PlusOpens::Menu`].
    pub(super) fn plus_menu_click(
        &mut self,
        ev: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (at, keyboard) = match ev {
            gpui::ClickEvent::Keyboard(k) => (k.bounds.bottom_left(), true),
            _ => (ev.position(), false),
        };
        self.open_plus_menu(at, keyboard, window, cx);
    }

    /// Whether "+" has its own arrow: not when a click on it opens the same menu.
    pub(super) fn plus_has_arrow(&self) -> bool {
        self.plus_opens != crate::app_settings::PlusOpens::Menu
    }

    /// A click on "+" (issue #356): what Settings → "New tab button" says. A saved session that is gone opens the
    /// host picker with a note, never something else in its place.
    pub(super) fn plus_click(
        &mut self,
        ev: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::app_settings::PlusOpens;
        match self.plus_opens {
            PlusOpens::Menu => self.plus_menu_click(ev, window, cx),
            PlusOpens::Local => self.open_local(window, cx),
            PlusOpens::NewSession => self.open_editor(None, Vec::new(), window, cx),
            PlusOpens::Connect => self.open_palette_with(connect_placeholder(), "", window, cx),
            PlusOpens::Saved => {
                let entry = self
                    .plus_session
                    .as_deref()
                    .and_then(|id| self.stored_session(id))
                    .cloned();
                match entry {
                    Some(e) => self.open_entry(&e, false, window, cx),
                    None => {
                        self.info = Some(match self.plus_session {
                            Some(_) => tr!("The saved session for \u{201c}+\u{201d} no longer exists: pick a host, or choose another in Settings"),
                            None => tr!("No saved session is chosen for \u{201c}+\u{201d} yet (Settings \u{2192} New tab button): pick a host"),
                        }.into());
                        self.open_palette_with(connect_placeholder(), "", window, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    /// What "+" says it opens, and its shortcut when it has one.
    pub(super) fn plus_tooltip(&self) -> (String, &'static [&'static str]) {
        use crate::app_settings::PlusOpens;
        match self.plus_opens {
            PlusOpens::Local => (
                tr!(ctx = "plus button tooltip", "New local terminal").into(),
                crate::keybinds::caps("a-local"),
            ),
            PlusOpens::NewSession => (
                tr!(ctx = "plus button tooltip", "New session…").into(),
                crate::keybinds::caps("a-new"),
            ),
            PlusOpens::Connect => (tr!("Connect… (pick a host)").into(), &[]),
            PlusOpens::Menu => (
                tr!("Open a terminal, a new session, or a recent saved session").into(),
                &[],
            ),
            PlusOpens::Saved => (
                match self
                    .plus_session
                    .as_deref()
                    .and_then(|id| self.stored_session(id))
                {
                    Some(e) => tr!("Open {name}", name = e.name),
                    None => {
                        tr!("Connect… (no saved session chosen, or it no longer exists)").into()
                    }
                },
                &[],
            ),
        }
    }

    /// Copy, Stop or Start on one forward of tab `i`'s pane (issue #335). A row from another connection (Fable M2)
    /// or a connection that ended (M7) does nothing; Start re-checks the permission first (M12).
    pub(super) fn run_forward_action(
        &mut self,
        i: usize,
        action: Action,
        k: tab_menu::FwdKey,
        cx: &mut Context<Self>,
    ) {
        let Some(Tab::Terminal(t)) = self.tabs.get(i) else {
            return;
        };
        let session = t.pane().session.clone();
        let Some(f) = t.pane().view.read(cx).forwards(cx) else {
            return;
        };
        let Some(row) = f
            .rows
            .iter()
            .find(|r| r.id == k.id)
            .filter(|_| !f.ended && f.control.generation() == k.generation)
            .cloned()
        else {
            self.info = Some(tr!("That forward is gone: the connection changed.").into());
            cx.notify();
            return;
        };
        match action {
            Action::ForwardCopy(_) => {
                if let myxterm_sshterm::ForwardState::Listening(l) = &row.state {
                    let (_, text) = crate::session_forwards::copy_offer(l);
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                    self.info = Some(tr!(
                        ctx = "forward copied",
                        "Copied {address}",
                        address = text
                    ));
                }
            }
            Action::ForwardStop(_) => {
                f.control.stop(k.id);
            }
            Action::ForwardStart(_) => {
                match self.forward_may_start(session.as_deref(), &row.rule) {
                    Ok(()) => {
                        f.control.start(k.id);
                    }
                    Err(why) => self.info = Some(why.to_string()),
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Closes the menu and gives the keyboard back to what had it (R1 M3).
    pub(super) fn dismiss_tab_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.menu_section = tab_menu::Section::Main;
        self.menu_cursor = None;
        self.give_focus_back(window, cx);
        cx.notify();
    }

    pub(super) fn give_focus_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.menu_return.take() {
            Some(h) => window.focus(&h, cx),
            None => self.refocus_active(window, cx),
        }
    }

    /// The rows for a menu target (empty when the tab is gone).
    pub(super) fn menu_rows(&self, target: &MenuTarget, cx: &App) -> Vec<Row> {
        self.menu_rows_in(target, self.menu_section, cx)
    }

    /// The rows `target`'s menu shows in `section`.
    fn menu_rows_in(&self, target: &MenuTarget, section: tab_menu::Section, cx: &App) -> Vec<Row> {
        match target {
            MenuTarget::Strip => tab_menu::strip_rows(self.closed_tabs(), admin_row()),
            MenuTarget::Plus(ids) => {
                let names: Vec<Option<String>> = ids
                    .iter()
                    .map(|id| self.stored_session(id).map(|e| e.name.clone()))
                    .collect();
                tab_menu::plus_rows(&names, admin_row())
            }
            MenuTarget::Tab(k) => self
                .tab_facts(*k, cx)
                .map(|f| tab_menu::section_rows(&f, section))
                .unwrap_or_default(),
            MenuTarget::Group(id) => (self.group_facts(*id))
                .map(|f| tab_menu::label_rows(&f, section))
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// The saved session a tab shows: the focused pane's, or the RDP tab's.
    pub(super) fn tab_session(&self, tab: &Tab) -> Option<String> {
        match tab {
            Tab::Terminal(t) => t.pane().session.clone(),
            Tab::Rdp(v) => self.rdp_ids.get(&v.entity_id()).cloned(),
            Tab::Cold(t) => t.saved.panes.first().and_then(|p| p.session.clone()),
            _ => None,
        }
    }

    /// What the menu needs to know about the tab with `key`.
    pub(super) fn tab_facts(&self, key: u64, cx: &App) -> Option<Facts> {
        let i = self.tab_index(key)?;
        let tab = &self.tabs[i];
        // Close others / left / right and Move left / right are about this tab's window (issue #342): counted in
        // its strip's own positions.
        let s = self.strip_of(i);
        let base = self.strip_start(s);
        let n = self.strip_range(s).len();
        // Pinned tabs stay, too: "Close other tabs" is not about them (APP-126).
        let keys = self.strip_keys(s);
        let stays = |j: usize| {
            matches!(self.tabs.get(base + j), Some(Tab::Home)) || self.groups.is_pinned(keys[j])
        };
        let steps = |left| {
            (self.groups)
                .step(&keys, self.strip_fixed(s), i - base, left)
                .is_some()
        };
        let own = self.groups.group_of(key).map(|g| g.id);
        let saved = self
            .tab_session(tab)
            .and_then(|id| self.entry_by_id(&id).cloned())
            .filter(|e| e.origin == myxterm_sessions::Origin::Saved);
        let edit = match &saved {
            Some(_) => Ok(()),
            None => Err(tr!("Not a saved session")),
        };
        let mut f = Facts {
            kind: TabKind::Tool,
            active: self.is_shown(i),
            dropped: false,
            duplicate: Ok(()),
            edit,
            files: None,
            address: false,
            ssh_command: None,
            password: saved
                .as_ref()
                .is_some_and(|e| self.menu_password.as_deref() == Some(e.id.as_str())),
            live_remote: false,
            muted: None,
            sharing: false,
            typing: match &self.tabs[i] {
                Tab::Rdp(v) => v.read(cx).can_type(),
                Tab::Vnc(v) => v.read(cx).can_type(),
                _ => false,
            },
            others: tab_menu::others(n, i - base, stays).len(),
            left: tab_menu::left_of(n, i - base, stays).len(),
            can_left: steps(true),
            can_right: steps(false),
            right: tab_menu::right_of(n, i - base, stays).len(),
            pinned: self.groups.is_pinned(key),
            group: self.groups.group_of(key).map(|g| g.name.clone()),
            groups: (self.joinable_groups(s, own).into_iter())
                .filter_map(|id| Some(self.groups.group(id)?.name.clone()))
                .collect(),
            forwards: Vec::new(),
            forwards_waiting: false,
            proxy: None,
            proxy_armed: None,
            admin: None,
            panes: 0,
            join_targets: Vec::new(),
            moves: self.move_blocked().map_or(Ok(()), Err),
            new_window: self.new_window_blocked(i).map_or(Ok(()), Err),
            main_window: (self.strip_of(i) != MAIN_STRIP)
                .then(|| self.window_move_blocked(i).map_or(Ok(()), Err)),
        };
        match tab {
            Tab::Home => return None,
            Tab::Terminal(t) => {
                let v = t.pane().view.read(cx);
                // Issue #342: pane and tab moves.
                f.panes = t.panes.len();
                f.join_targets = self
                    .join_targets(key, cx)
                    .into_iter()
                    .map(|(_, label, fits)| (label, fits))
                    .collect();
                f.dropped = t.panes.iter().any(|p| p.view.read(cx).link().is_down());
                f.live_remote = t.panes.iter().any(|p| {
                    let v = p.view.read(cx);
                    !v.exited() && !matches!(v.identity(), Identity::Local { .. })
                });
                match v.identity() {
                    Identity::Local { .. } => {
                        f.kind = TabKind::Local;
                        f.admin = admin_row();
                    }
                    id => {
                        f.kind = TabKind::Remote;
                        f.address = !matches!(id, Identity::Serial { .. });
                        f.duplicate = match id {
                            Identity::Serial { .. } => {
                                Err(tr!("A serial port can only be open in one tab"))
                            }
                            Identity::Telnet { .. } if saved.is_none() => {
                                Err(tr!("Save this Telnet session to duplicate it"))
                            }
                            Identity::Rlogin(p) if p.is_command() => {
                                Err(tr!("The command would run a second time"))
                            }
                            _ => Ok(()),
                        };
                        if let Identity::Ssh(target) = id {
                            // Issue #335: the session's forwards, as this pane sees them.
                            let m =
                                self.forward_menu(&t.pane().view, t.pane().session.as_deref(), cx);
                            (f.forwards, f.forwards_waiting, f.proxy, f.proxy_armed) =
                                (m.rows, m.waiting, m.proxy, m.proxy_armed);
                            f.files = Some(if v.exited() {
                                Err(tr!("The session has ended: reconnect first"))
                            } else {
                                Ok(())
                            });
                            f.ssh_command = Some(
                                tab_menu::ssh_command(
                                    target.user.as_deref(),
                                    &target.host,
                                    target.port,
                                    target.jump.as_deref(),
                                )
                                .map(|_| ()),
                            );
                        }
                    }
                }
            }
            Tab::Rdp(v) => {
                f.kind = TabKind::Rdp;
                f.address = true;
                f.live_remote = v.read(cx).is_live();
                f.dropped = v.read(cx).has_ended();
                f.muted = v.read(cx).muted();
                f.sharing = v.read(cx).sharing();
            }
            Tab::Commander(_) => f.kind = TabKind::Commander,
            // R1 S12: a cold tab's menu has nothing that needs a live pane.
            Tab::Cold(t) => {
                f.kind = TabKind::Cold;
                f.edit = match t.saved.panes.first().and_then(|p| p.session.as_deref()) {
                    Some(id)
                        if self
                            .entry_by_id(id)
                            .is_some_and(|e| e.origin == myxterm_sessions::Origin::Saved) =>
                    {
                        Ok(())
                    }
                    _ => Err(tr!("Not a saved session")),
                };
            }
            _ => {}
        }
        Some(f)
    }

    /// The host a tab is connected to, for "Copy host address" (host only, R1 Q6).
    fn tab_address(&self, tab: &Tab, cx: &App) -> Option<String> {
        match tab {
            Tab::Terminal(t) => match t.pane().view.read(cx).identity() {
                Identity::Ssh(target) => Some(target.host.clone()),
                Identity::Telnet { host, .. } => Some(host.clone()),
                Identity::Rlogin(p) => Some(p.host.clone()),
                Identity::Mosh { label, .. } => Some(tab_menu::host_only(label)),
                Identity::Local { .. } | Identity::Pod { .. } | Identity::Serial { .. } => None,
            },
            Tab::Rdp(v) => Some(v.read(cx).host().to_string()),
            _ => None,
        }
    }

    /// Runs a row. `key`: the tab (None for the strip menu), resolved now; a tab that is gone does nothing.
    pub(super) fn run_menu_action(
        &mut self,
        key: Option<u64>,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Issue #335 (Fable M9, B1): an armed PROD proxy row lasts until the next act in the menu.
        let armed = self.menu.as_mut().and_then(|m| m.armed.take());
        // The close section opens in place: the menu stays, the keyboard cursor goes to its first row.
        if action.opens_section() || action == Action::Back {
            let facts = key.and_then(|k| self.tab_facts(k, cx));
            let page_of = |k| {
                facts
                    .as_ref()
                    .map(|f| tab_menu::forward_page_of(f, k))
                    .unwrap_or(0)
            };
            // Where the section goes, and the row the keyboard cursor lands on there (`None`: its first row after
            // Back).
            let (section, on): (tab_menu::Section, Option<Action>) =
                match (action, self.menu_section) {
                    (Action::CloseMore, _) => (tab_menu::Section::Close, None),
                    (Action::MoveMore, _) => (tab_menu::Section::Move, None),
                    (Action::GroupMore, _) => (tab_menu::Section::Group, None),
                    (Action::ColourMore, _) => (tab_menu::Section::Colour, None),
                    (Action::Back, tab_menu::Section::Group) => {
                        (tab_menu::Section::Move, Some(Action::GroupMore))
                    }
                    (Action::Back, tab_menu::Section::Colour) => {
                        (tab_menu::Section::Main, Some(Action::ColourMore))
                    }
                    (Action::CopyMore, _) => (tab_menu::Section::Copy, None),
                    (Action::ForwardsMore, _) => (tab_menu::Section::Forwards(0), None),
                    (Action::ForwardsPage(from), _) => (tab_menu::Section::Forwards(from), None),
                    (Action::ForwardOpen(k), _) => (tab_menu::Section::Forward(k), None),
                    // Back from one forward lands on that forward's row, on its page (keyboard rules of the review).
                    (Action::Back, tab_menu::Section::Forward(k)) => (
                        tab_menu::Section::Forwards(page_of(k)),
                        Some(Action::ForwardOpen(k)),
                    ),
                    // Back from a later page of forwards: the page before it, on its "More ›" row (Fable B3).
                    (Action::Back, tab_menu::Section::Forwards(from)) => {
                        match tab_menu::forwards_back(from) {
                            Some(prev) => (
                                tab_menu::Section::Forwards(prev),
                                Some(Action::ForwardsPage(from)),
                            ),
                            None => (tab_menu::Section::Main, Some(Action::ForwardsMore)),
                        }
                    }
                    _ => (tab_menu::Section::Main, None),
                };
            let cursor = match on {
                Some(want) => self
                    .menu
                    .as_ref()
                    .map(|m| m.target.clone())
                    .map(|t| self.menu_rows_in(&t, section, cx))
                    .and_then(|rows| rows.iter().position(|r| r.action == want))
                    .unwrap_or(usize::from(section != tab_menu::Section::Main)),
                None => usize::from(action != Action::Back),
            };
            self.menu_section = section;
            self.menu_cursor = Some(cursor);
            cx.notify();
            return;
        }
        // The first press on PROD arms the row; the menu stays open on it. A second press too soon (a double-click,
        // a bounce) does nothing and keeps the arm (Fable B2).
        if action == Action::OpenProxy
            && let Some(k) = key
            && let Some(i) = self.tab_index(k)
            && let Some(Tab::Terminal(t)) = self.tabs.get(i)
        {
            let view = t.pane().view.clone();
            let pane = view.entity_id().as_u64();
            let prod = {
                let v = view.read(cx);
                v.link().prod() || self.session_is_prod(t.pane().session.as_deref())
            };
            let now = std::time::Instant::now();
            let press = tab_menu::proxy_press(
                prod,
                armed.map(|a| (a.pane, now.saturating_duration_since(a.at))),
                pane,
            );
            let keep = match press {
                tab_menu::ProxyPress::Open => None,
                // A click arms released; `tab_menu_key` marks a key's arm as not released yet.
                tab_menu::ProxyPress::Arm => Some(ProxyArm {
                    pane,
                    at: now,
                    released: true,
                }),
                tab_menu::ProxyPress::TooSoon => armed,
            };
            if keep.is_some() {
                if let Some(m) = self.menu.as_mut() {
                    m.armed = keep;
                }
                cx.notify();
                return;
            }
        }
        // The "+" menu's sessions, as captured when it opened (R1 M1: ids, not places in a list that may move).
        let mut label = None;
        let plus_ids = match self.menu.take().map(|m| m.target) {
            Some(MenuTarget::Plus(ids)) => ids,
            Some(MenuTarget::Group(id)) => {
                label = Some(id);
                Vec::new()
            }
            _ => Vec::new(),
        };
        self.menu_cursor = None;
        self.menu_section = tab_menu::Section::Main;
        let i = match key {
            Some(k) => match self.tab_index(k) {
                Some(i) => Some(i),
                None => return self.dismiss_tab_menu(window, cx),
            },
            None => None,
        };
        if let Some(id) = label {
            self.run_group_action(id, action, window, cx);
            cx.notify();
            return;
        }
        if action.activates()
            && let Some(i) = i
        {
            self.menu_return = None;
            self.activate(i, window, cx);
        }
        match (action, i) {
            (Action::ConnectTab, Some(i)) => {
                self.menu_return = None;
                self.connect_cold(i, workspaces_view::Why::Asked, window, cx);
            }
            (Action::Reconnect, Some(i)) => match self.tabs.get(i) {
                Some(Tab::Rdp(v)) => v.clone().update(cx, |v, cx| v.reconnect(cx)),
                _ => self.reconnect_dropped(self.strip_of(i), cx),
            },
            (Action::ToggleMute, Some(i)) => {
                self.give_focus_back(window, cx);
                if let Some(Tab::Rdp(v)) = self.tabs.get(i) {
                    v.clone().update(cx, |v, cx| v.toggle_mute(cx));
                }
            }
            (Action::TypeClipboard, Some(_)) => {
                self.menu_return = None;
                self.type_clipboard(window, cx);
            }
            (Action::StopSharing, Some(i)) => {
                self.give_focus_back(window, cx);
                if let Some(Tab::Rdp(v)) = self.tabs.get(i) {
                    v.clone().update(cx, |v, cx| v.stop_sharing(cx));
                }
            }
            (Action::Duplicate, Some(i)) => {
                self.menu_return = None;
                self.duplicate_tab(i, window, cx);
            }
            (Action::Rename, Some(_)) => {
                if let Some(k) = key {
                    self.start_tab_rename(k, window, cx);
                }
            }
            (Action::EditSession, Some(i)) => {
                if let Some(id) = self.tab_session(&self.tabs[i]) {
                    self.open_editor(Some(id), Vec::new(), window, cx);
                }
            }
            (Action::ChangePassword, Some(i)) => {
                if let Some(id) = self.password_tab(i, cx) {
                    self.menu_return = None;
                    self.open_password_sheet(&id, window, cx);
                }
            }
            (Action::OpenFiles, Some(_)) => {
                let s = self.strip_in(window);
                if !self.dock_visible(s, cx) {
                    // #348: the session's own "Open Files automatically" decides where the panel goes.
                    let auto = self.active_files_auto(s);
                    let ti = self.active_of(s);
                    match self.tabs.get_mut(ti) {
                        Some(Tab::Terminal(t)) if auto => t.pane_mut().dock = Some(true),
                        _ => self.files_open = true,
                    }
                }
                self.ensure_files(s, cx);
            }
            (Action::SplitRight, Some(_)) => self.split(Layout::Columns, window, cx),
            (Action::ForwardInfo, Some(_)) => self.give_focus_back(window, cx),
            (
                Action::ForwardCopy(k) | Action::ForwardStop(k) | Action::ForwardStart(k),
                Some(i),
            ) => {
                self.give_focus_back(window, cx);
                self.run_forward_action(i, action, k, cx);
            }
            (Action::OpenProxy, Some(i)) => {
                self.give_focus_back(window, cx);
                if let Some(Tab::Terminal(t)) = self.tabs.get(i)
                    && let Some(f) = t.pane().view.read(cx).forwards(cx)
                    && !f.ended
                    && f.proxy().is_none()
                {
                    // A full queue drops it (Fable M6); the row stays and can be pressed again.
                    f.control.open_proxy();
                }
            }
            (Action::AllowNetworkForwards, Some(i)) => {
                self.give_focus_back(window, cx);
                if let Some(Tab::Terminal(t)) = self.tabs.get(i)
                    && let Some(id) = t.pane().session.clone()
                {
                    let view = t.pane().view.clone();
                    self.allow_prod_forwards(&id, &view, cx);
                }
            }
            (Action::CopyAddress, Some(i)) => {
                self.give_focus_back(window, cx);
                if let Some(host) = self.tab_address(&self.tabs[i], cx) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(host.clone()));
                    self.info = Some(tr!("Copied {host}", host = host));
                }
            }
            (Action::CopySsh, Some(i)) => {
                self.give_focus_back(window, cx);
                if let Some(Tab::Terminal(t)) = self.tabs.get(i)
                    && let Identity::Ssh(target) = t.pane().view.read(cx).identity()
                {
                    match tab_menu::ssh_command(
                        target.user.as_deref(),
                        &target.host,
                        target.port,
                        target.jump.as_deref(),
                    ) {
                        Ok(cmd) => {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(cmd));
                            self.info =
                                Some(tr!("Copied the ssh command for {host}", host = target.host));
                        }
                        Err(why) => {
                            self.banner = Some(tr!("Can't copy the ssh command: {why}.", why = why))
                        }
                    }
                }
            }
            (Action::Close, Some(i)) => {
                self.give_focus_back(window, cx);
                self.request_close(vec![i], window, cx);
            }
            (Action::CloseOthers, Some(i)) => {
                self.give_focus_back(window, cx);
                let set = self.in_strip_of(i, |n, j, h| tab_menu::others(n, j, h));
                self.request_close(set, window, cx);
            }
            (Action::PaneToTab, Some(i)) => {
                // Focus goes to the moved pane, not back to what had it before the menu.
                self.menu_return = None;
                self.pane_to_new_tab(i, window, cx);
            }
            // Focus goes to the moved tab in its new window; this window's to its neighbour (never back to the
            // moved tab, Fable M4).
            (Action::ToNewWindow, Some(i)) => {
                self.menu_return = None;
                self.move_tab_to_new_window(i, window, cx);
            }
            (Action::ToMainWindow, Some(i)) => {
                self.menu_return = None;
                self.move_tab_to_main(i, window, cx);
            }
            (Action::JoinInto(n), Some(i)) => {
                self.menu_return = None;
                let src = self.tabs[i].key();
                // Resolved now, by the same list the menu showed: a tab that went meanwhile does nothing.
                if let Some((dst, _, _)) = self.join_targets(src, cx).get(usize::from(n)) {
                    let dst = *dst;
                    self.join_tab_into(src, dst, window, cx);
                }
            }
            (Action::TogglePin, Some(i)) => {
                self.give_focus_back(window, cx);
                self.toggle_pin(i, cx);
            }
            (Action::NewGroup, Some(i)) => {
                // The keyboard goes to the new group's name.
                self.menu_return = None;
                self.new_group(i, window, cx);
            }
            (Action::JoinGroup(n), Some(i)) => {
                self.give_focus_back(window, cx);
                let key = self.tabs[i].key();
                let own = self.groups.group_of(key).map(|g| g.id);
                // Resolved now, by the same list the menu showed.
                let there = self.joinable_groups(self.strip_of(i), own);
                if let Some(id) = there.get(usize::from(n)) {
                    self.join_group(i, *id, cx);
                }
            }
            (Action::LeaveGroup, Some(i)) => {
                self.give_focus_back(window, cx);
                self.leave_group(i, cx);
            }
            (Action::MoveLeft | Action::MoveRight, Some(i)) => {
                self.give_focus_back(window, cx);
                self.move_tab_step(i, action == Action::MoveLeft, cx);
            }
            (Action::Disconnect, Some(i)) => {
                self.give_focus_back(window, cx);
                self.request_disconnect(i, window, cx);
            }
            (Action::CloseLeft, Some(i)) => {
                self.give_focus_back(window, cx);
                let set = self.in_strip_of(i, |n, j, h| tab_menu::left_of(n, j, h));
                self.request_close(set, window, cx);
            }
            (Action::CloseRight, Some(i)) => {
                self.give_focus_back(window, cx);
                let set = self.in_strip_of(i, |n, j, h| tab_menu::right_of(n, j, h));
                self.request_close(set, window, cx);
            }
            (Action::NewLocal, _) => {
                self.menu_return = None;
                self.open_local(window, cx);
            }
            // Issue #360: the consent prompt only ever follows one of these two rows (a direct gesture).
            (Action::OpenAsAdmin | Action::NewAsAdmin, i) => {
                self.give_focus_back(window, cx);
                let shell = match i.and_then(|i| self.tabs.get(i)) {
                    Some(Tab::Terminal(t)) if action == Action::OpenAsAdmin => {
                        self.local_admin_shell(t, cx)
                    }
                    _ => AdminShell::for_program(Some(&crate::platform::local_shell().2)),
                };
                if let Some(gesture) = admin_launch::Gesture::from_action(action) {
                    let answer =
                        admin_launch::launch(gesture, shell, crate::platform::window_hwnd(window));
                    cx.spawn(async move |this, cx| {
                        if let Ok(outcome) = answer.await {
                            let _ = this.update(cx, |ws, cx| {
                                ws.push_toast(admin_launch::outcome_text(&outcome), cx);
                            });
                        }
                    })
                    .detach();
                }
            }
            (Action::NewSession, _) => {
                self.menu_return = None;
                self.open_editor(None, Vec::new(), window, cx);
            }
            (Action::Connect, _) => {
                self.menu_return = None;
                self.open_palette_with(connect_placeholder(), "", window, cx);
            }
            (Action::ReopenClosed, _) => {
                self.menu_return = None;
                self.reopen_closed_tab(window, cx);
            }
            (Action::OpenSaved(n), _) => {
                let entry = plus_ids
                    .get(usize::from(n))
                    .and_then(|id| self.stored_session(id))
                    .cloned();
                match entry {
                    Some(e) => {
                        self.menu_return = None;
                        self.open_entry(&e, false, window, cx);
                    }
                    None => self.give_focus_back(window, cx),
                }
            }
            _ => self.give_focus_back(window, cx),
        }
        cx.notify();
    }

    /// Moves the keyboard row by one, wrapping (greyed rows included: their reason shows under the menu).
    pub(super) fn step_menu_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(target) = self.menu.as_ref().map(|m| m.target.clone()) else {
            return;
        };
        if matches!(target, MenuTarget::Pane(_)) {
            // Tab / Shift+Tab in a pane's menu (issue #391): its own rows, greyed ones skipped.
            return self.step_pane_menu(delta, cx);
        }
        if matches!(target, MenuTarget::Files(..)) {
            return self.step_files_menu(delta, cx);
        }
        let n = self.menu_rows(&target, cx).len();
        if n == 0 {
            return;
        }
        self.menu_cursor = Some(match (self.menu_cursor, delta >= 0) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(c), true) => (c + 1) % n,
            (Some(c), false) => (c + n - 1) % n,
        });
        self.disarm_off_the_row(cx);
        cx.notify();
    }

    /// Issue #335 (Fable B1): the keyboard cursor left the armed "Open a SOCKS proxy" row: it is no longer armed.
    fn disarm_off_the_row(&mut self, cx: &App) {
        let Some(target) = self
            .menu
            .as_ref()
            .filter(|m| m.armed.is_some())
            .map(|m| m.target.clone())
        else {
            return;
        };
        let on_it = self
            .menu_cursor
            .and_then(|c| self.menu_rows(&target, cx).get(c).map(|r| r.action))
            == Some(Action::OpenProxy);
        if !on_it && let Some(m) = self.menu.as_mut() {
            m.armed = None;
        }
    }

    /// A key went up while the tab menu owns the keyboard: an armed PROD proxy row may now open by key (Fable N1).
    pub(super) fn tab_menu_key_up(&mut self) {
        if let Some(a) = self.menu.as_mut().and_then(|m| m.armed.as_mut()) {
            a.released = true;
        }
    }

    /// Runs `action` pressed by a key. On the PROD proxy row a key press opens nothing until a key went up since the
    /// row was armed (X11 repeats a held key without marking it held, Fable N1); a key that arms it leaves it not
    /// released.
    fn run_menu_key_action(
        &mut self,
        key: Option<u64>,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action != Action::OpenProxy {
            return self.run_menu_action(key, action, window, cx);
        }
        let before = self.menu.as_ref().and_then(|m| m.armed);
        if before.is_some_and(|a| !a.released) {
            return;
        }
        self.run_menu_action(key, action, window, cx);
        if let Some(a) = self.menu.as_mut().and_then(|m| m.armed.as_mut())
            && before.is_none_or(|b| b.at != a.at)
        {
            a.released = false;
        }
    }

    /// Keys while the tab or strip menu is open: it owns the keyboard (R1 M3), so nothing typed reaches a terminal.
    pub(super) fn tab_menu_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.menu.as_ref().map(|m| m.target.clone()) else {
            return;
        };
        let key = match target {
            MenuTarget::Tab(k) => Some(k),
            _ => None,
        };
        let rows = self.menu_rows(&target, cx);
        let n = rows.len();
        let k = &ev.keystroke;
        match k.key.as_str() {
            "escape" | "left" if self.menu_section != tab_menu::Section::Main => {
                self.run_menu_action(key, Action::Back, window, cx)
            }
            "escape" => self.dismiss_tab_menu(window, cx),
            "right" => {
                if let Some(r) = self.menu_cursor.and_then(|c| rows.get(c))
                    && r.action.opens_section()
                {
                    let a = r.action;
                    self.run_menu_action(key, a, window, cx);
                }
            }
            "down" => self.step_menu_cursor(1, cx),
            "up" => self.step_menu_cursor(-1, cx),
            "home" if n > 0 => {
                self.menu_cursor = Some(0);
                self.disarm_off_the_row(cx);
            }
            "end" if n > 0 => {
                self.menu_cursor = Some(n - 1);
                self.disarm_off_the_row(cx);
            }
            // A held key repeats: one hold is one press, never two (Fable B2).
            "enter" | "space" if ev.is_held => {}
            "enter" | "space" => {
                if let Some(r) = self.menu_cursor.and_then(|c| rows.get(c))
                    && r.enabled.is_ok()
                {
                    self.run_menu_key_action(key, r.action, window, cx);
                }
            }
            _ if ev.is_held && !k.modifiers.modified() => {}
            letter if !k.modifiers.modified() => {
                if let Some(a) = tab_menu::action_for_key(&rows, letter) {
                    self.run_menu_key_action(key, a, window, cx);
                }
            }
            _ => {}
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The rows of the tab / strip menu, drawn into `items`.
    pub(super) fn tab_menu_items(
        &self,
        mut items: gpui::Div,
        target: &MenuTarget,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let key = match target {
            MenuTarget::Tab(k) => Some(*k),
            _ => None,
        };
        let rows = self.menu_rows(target, cx);
        let mut group = None;
        for (ri, r) in rows.iter().enumerate() {
            if group.is_some_and(|g| g != r.group) {
                items = items.child(menu_line());
            }
            group = Some(r.group);
            let on = self.menu_cursor == Some(ri);
            let action = r.action;
            let row = div()
                .id(("tab-menu-row", ri))
                .h(px(28.0))
                .px_2()
                .mx_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(size::R_MD))
                .text_size(px(size::UI_TEXT))
                .when(on, |d| d.bg(c(color::HOVER)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(r.label.clone()),
                )
                .when_some(r.shortcut, |d, s| d.child(menu_shortcut(s)))
                .child(
                    div()
                        .w(px(12.0))
                        .flex_none()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(r.key.to_uppercase()),
                );
            items = items.child(match r.enabled {
                Ok(()) => row
                    .cursor_pointer()
                    .text_color(c(color::TEXT))
                    .hover(|s| s.bg(c(color::HOVER)))
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.run_menu_action(key, action, window, cx);
                    }))
                    .into_any_element(),
                Err(why) => row
                    .text_color(c(color::TEXT_TERTIARY))
                    .tooltip(crate::files_panel::tip(format!("{why}."), &[]))
                    .into_any_element(),
            });
        }
        // A greyed row under the keyboard cursor says why (a tooltip alone can't be reached without a mouse, R1 Q2).
        if let Some(Err(why)) = self
            .menu_cursor
            .and_then(|c| rows.get(c))
            .map(|r| r.enabled)
        {
            items = items.child(
                div()
                    .px_3()
                    .py_1()
                    .max_w(px(300.0))
                    .text_size(px(size::CAPTION))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(format!("{why}.")),
            );
        }
        items
    }

    /// The live remote panes of tab `i` (what a Disconnect ends): views, for the terminal; the RDP view otherwise.
    /// The windows of a tmux session shown as tabs have one connection and end together (TERM-113).
    pub(super) fn disconnect_targets(&self, i: usize, cx: &App) -> Vec<&Pane> {
        self.tmux_siblings(i)
            .into_iter()
            .filter_map(|i| match self.tabs.get(i) {
                Some(Tab::Terminal(t)) => Some(&t.panes),
                _ => None,
            })
            .flatten()
            .filter(|p| {
                let v = p.view.read(cx);
                !v.exited() && !matches!(v.identity(), Identity::Local { .. })
            })
            .collect()
    }

    /// What else rides on the sessions a Disconnect of tab `i` ends: the panes' Files panels, Commander tabs over
    /// them, their transfers and file operations in flight. Tunnels and Run on hosts have their own ssh connections
    /// and never stop with a tab. System-ssh panes to one destination share a control master; the master is ended
    /// only when no other open pane uses it (see `disconnect_now`), so a sibling pane or duplicate keeps working.
    pub(super) fn sharing_of(&self, i: usize, cx: &App) -> crate::close_sheet::Sharing {
        let mut s = crate::close_sheet::Sharing::default();
        for p in self.disconnect_targets(i, cx) {
            let Some(conn) = &p.conn else { continue };
            if p.files.is_some() {
                s.files += 1;
            }
            for t in &self.tabs {
                if let Tab::Commander(v) = t
                    && v.read(cx).uses(conn)
                {
                    s.commanders.push(v.read(cx).title());
                }
            }
            s.transfers += conn.read(cx).transfers.active.len();
            s.operations += conn.read(cx).ops_in_flight();
            // Copies into other servers that read from this one (SFTP-112).
            s.transfers += (self.all_file_conns(cx).iter())
                .map(|o| o.read(cx).reads_from(conn.entity_id()))
                .sum::<usize>();
        }
        s
    }

    /// The live panes of tab `i` as the close sheet describes them.
    fn disconnect_live(&self, i: usize, cx: &App) -> Vec<crate::close_sheet::LivePane> {
        match self.tabs.get(i) {
            Some(Tab::Rdp(v)) => {
                let r = v.read(cx);
                vec![crate::close_sheet::LivePane {
                    remote: Some(crate::close_sheet::Remote {
                        name: r.title(),
                        address: r.close_label(),
                        jump: None,
                    }),
                    env: r.environment(),
                    admin: false,
                }]
            }
            _ => self
                .disconnect_targets(i, cx)
                .into_iter()
                .map(|p| self.closing_pane(p, cx))
                .collect(),
        }
    }

    pub(super) fn disconnect_sheet_text(&self, i: usize, cx: &App) -> crate::close_sheet::Sheet {
        let title = self
            .tabs
            .get(i)
            .map(|t| self.tab_title(t, cx))
            .unwrap_or_default();
        crate::close_sheet::disconnect_sheet(
            &title,
            &self.disconnect_live(i, cx),
            &self.sharing_of(i, cx),
        )
    }

    /// Tab menu Disconnect: at once when nothing else shares the connection and it isn't PROD; otherwise one
    /// confirmation that names the hosts and exactly what else stops (PROD: no keyboard default, as for Close).
    pub(super) fn request_disconnect(
        &mut self,
        i: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reconnect_after = None;
        let live = self.disconnect_live(i, cx);
        if live.is_empty() {
            return;
        }
        if crate::close_sheet::disconnect_asks(&live, &self.sharing_of(i, cx)) {
            if self.sheet_taken_elsewhere(window, cx) {
                return;
            }
            self.claim_sheet(window);
            self.menu = None;
            self.pending_pane = None;
            self.pending_quit = false;
            self.pending_close = Some(self.keys_of(&[i]));
            self.pending_disconnect = true;
            self.close_on_confirm = false;
            window.focus(&self.close_focus, cx);
            cx.notify();
        } else {
            self.disconnect_now(i, cx);
        }
    }

    /// Ends tab `i`'s live remote sessions and keeps the tab: Files and Commander over them stop first (their
    /// transfers are cancelled and partial files removed), then each pane shows "disconnected by you" with Reconnect.
    pub(super) fn disconnect_now(&mut self, i: usize, cx: &mut Context<Self>) {
        let (views, conns): (Vec<Entity<TerminalView>>, Vec<Entity<FileConn>>) = {
            let targets = self.disconnect_targets(i, cx);
            (
                targets.iter().map(|p| p.view.clone()).collect(),
                targets.iter().filter_map(|p| p.conn.clone()).collect(),
            )
        };
        for c in conns {
            c.update(cx, |c, cx| c.disconnect(cx));
        }
        // System ssh: the panes' shared control master (ControlPersist) would outlive them, still signed in. End it
        // when no other live pane uses it (TAB_MENU_R2 M1); a sibling pane or duplicate keeps it.
        let masters: Vec<(String, Vec<String>)> = views
            .iter()
            .filter_map(|v| match v.read(cx).identity() {
                Identity::Ssh(t) => t.control_key().zip(t.control_exit_args()),
                _ => None,
            })
            .collect();
        for v in &views {
            v.update(cx, |v, cx| v.disconnect(cx));
        }
        let still_used: Vec<String> = self
            .tabs
            .iter()
            .filter_map(|t| match t {
                Tab::Terminal(tt) => Some(tt.panes.iter()),
                _ => None,
            })
            .flatten()
            .filter_map(|p| {
                let v = p.view.read(cx);
                match v.identity() {
                    Identity::Ssh(t) if !v.exited() => t.control_key(),
                    _ => None,
                }
            })
            .collect();
        let mut ended: Vec<String> = Vec::new();
        for (key, args) in masters {
            if still_used.contains(&key) || ended.contains(&key) {
                continue;
            }
            ended.push(key);
            end_control_master(args);
        }
        self.tmux_detach(i);
        if let Some(Tab::Rdp(v)) = self.tabs.get(i) {
            v.clone().update(cx, |v, cx| v.disconnect(cx));
        }
        cx.notify();
    }

    /// The close sheet's confirm: a Disconnect keeps the tab, a close closes.
    /// The close sheet's confirm: acts on what the sheet is about now (`pending_tabs`, BUG-091), never on a tab
    /// that was not in the request; when none of it is left, the sheet just goes away.
    pub(super) fn confirm_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tabs) = self.pending_tabs() else {
            self.drop_pending_close();
            self.activate(self.active_in(window), window, cx);
            return;
        };
        self.pending_close = None;
        self.pending_window = None;
        let again = self.reconnect_after.take();
        if std::mem::take(&mut self.pending_tmux_kill) {
            if let Some(&i) = tabs.first() {
                self.tmux_kill(i, cx);
            }
            self.activate(self.active_in(window), window, cx);
            return;
        }
        if std::mem::take(&mut self.pending_disconnect) {
            if let Some(&i) = tabs.first() {
                self.disconnect_now(i, cx);
            }
            // It was a Reconnect button that led here: once agreed, the pane connects again. A PROD pane's bar waits
            // for the user, as after any other end.
            if let Some(v) = again
                && v.read(cx).link().is_down()
                && !v.read(cx).link().prod()
            {
                v.update(cx, |v, cx| v.press(crate::reconnect::Ask::Reconnect, cx));
            }
            self.activate(self.active_in(window), window, cx);
            return;
        }
        // Here and not in `close_now`, which also closes tabs that need no question while this one is open, maybe in
        // another window.
        if let Some(view) = self.pending_pane.take() {
            self.close_pane_of(&view, window, cx);
            return;
        }
        if std::mem::take(&mut self.pending_quit) {
            self.leave(cx);
            return;
        }
        self.close_now(tabs, window, cx);
    }

    /// A pane reconnected without a new engine link (system ssh): Files the user's Disconnect stopped start again.
    pub(super) fn restart_disconnected_files(
        &mut self,
        view: &Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) {
        let conn = self.tabs.iter().find_map(|t| match t {
            Tab::Terminal(tt) => tt
                .panes
                .iter()
                .find(|p| &p.view == view)
                .and_then(|p| p.conn.clone()),
            _ => None,
        });
        if let Some(c) = conn
            && c.read(cx).user_disconnected
        {
            c.update(cx, |c, cx| c.connect(cx));
        }
    }

    /// `f(n, i, stays)` (`tab_menu::others` and the like) over the strip holding tab `i`, in that strip's own
    /// positions; the result as indices into `tabs`.
    fn in_strip_of(
        &self,
        i: usize,
        f: impl Fn(usize, usize, &dyn Fn(usize) -> bool) -> Vec<usize>,
    ) -> Vec<usize> {
        let r = self.strip_range(self.strip_of(i));
        if !r.contains(&i) {
            return Vec::new();
        }
        // Hosts and the pinned tabs stay.
        let stays = |j: usize| {
            (self.tabs.get(r.start + j))
                .is_some_and(|t| matches!(t, Tab::Home) || self.groups.is_pinned(t.key()))
        };
        f(r.len(), i - r.start, &stays)
            .into_iter()
            .map(|j| r.start + j)
            .collect()
    }

    /// Gives strip `s` a new order (owner request 2026-12-01). Only the order changes: sessions, connections, focus and the
    /// active tab stay as they are, and menus and close sheets target tabs by key, so they still mean the same tab
    /// afterwards.
    pub(super) fn order_tabs(&mut self, s: usize, order: &[usize], cx: &mut Context<Self>) {
        self.reorder(s, order);
        self.tabs_changed(cx);
        cx.notify();
    }

    /// Move tab left / right by one place (keyboard, tab menu, palette): never past the pinned tabs, inside its group, and
    /// over another group as a whole.
    pub(super) fn move_tab_step(&mut self, i: usize, left: bool, cx: &mut Context<Self>) {
        let s = self.strip_of(i);
        let r = self.strip_range(s);
        if !r.contains(&i) {
            return;
        }
        let order = (self.groups).step(&self.strip_keys(s), self.strip_fixed(s), i - r.start, left);
        if let Some(order) = order {
            self.order_tabs(s, &order, cx);
        }
    }

    /// A dragged tab dropped on the tab at `onto` (or `onto == len`: the strip's empty end). On a tab of a group it joins
    /// that group.
    pub(super) fn drop_tab(&mut self, d: &DraggedTab, onto: usize, cx: &mut Context<Self>) {
        let Some(from) = self.tab_index(d.key) else {
            return;
        };
        // A drop reorders inside the tab's own window (`onto` may be that strip's end).
        let r = self.strip_range(self.strip_of(from));
        if onto < r.start || onto > r.end {
            return;
        }
        self.drop_tab_on(
            from,
            if onto == r.end {
                myxterm_tab_groups::Onto::End
            } else {
                myxterm_tab_groups::Onto::Tab(onto - r.start)
            },
            cx,
        );
    }

    /// F2 on a tab, or "Rename tab…": an inline field in the pill. Terminal and RDP tabs only (a Commander's title is
    /// its host binding). The tab is activated first, so it is drawn even when it sat in the overflow list.
    pub(super) fn start_tab_rename(
        &mut self,
        key: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.tab_index(key) else {
            return;
        };
        if !matches!(self.tabs[i], Tab::Terminal(_) | Tab::Rdp(_) | Tab::Cold(_)) {
            return;
        }
        if !self.is_shown(i) {
            self.activate(i, window, cx);
        }
        let current = self
            .tab_names
            .get(&key)
            .cloned()
            .unwrap_or_else(|| self.shown_title(&self.tabs[i], cx));
        let input = cx.new(|cx| {
            TextInput::new(tr!("Tab name"), &current, cx)
                .bare()
                .first_line_paste()
                .max_len(tab_menu::MAX_TITLE * 4)
        });
        input.update(cx, |i, cx| i.select_whole(cx));
        let fh = input.focus_handle(cx);
        window.focus(&fh, cx);
        // Leaving the field commits, like the sidebar's rename (one rule).
        let blur = cx.on_blur(&fh, window, |ws, window, cx| {
            ws.end_tab_rename(true, false, window, cx)
        });
        self.renaming = Some(TabRename {
            key,
            input,
            _blur: blur,
        });
        cx.notify();
    }

    /// Ends the inline rename. `commit`: the typed name becomes the tab's (empty, or the automatic title, restores the
    /// automatic one). `refocus`: Enter / Esc give the keyboard back to the tab; leaving by click doesn't.
    pub(super) fn end_tab_rename(
        &mut self,
        commit: bool,
        refocus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(r) = self.renaming.take() else {
            return;
        };
        if commit && let Some(i) = self.tab_index(r.key) {
            let auto = self.shown_title(&self.tabs[i], cx);
            let name = tab_menu::custom_title(&r.input.read(cx).text()).filter(|n| *n != auto);
            // The name of a tmux window is tmux's.
            let there = self.tmux_rename(i, name.as_deref(), cx);
            match name {
                _ if there => {}
                Some(t) => {
                    self.tab_names.insert(r.key, t);
                }
                _ => {
                    self.tab_names.remove(&r.key);
                }
            }
        }
        drop(r);
        if refocus {
            self.refocus_active(window, cx);
        }
        self.tabs_changed(cx);
        cx.notify();
    }

    /// What the tab pill and the tab lists show: the custom name, else the automatic title.
    pub(super) fn tab_label(&self, tab: &Tab, cx: &App) -> String {
        self.tab_names
            .get(&tab.key())
            .cloned()
            .unwrap_or_else(|| self.shown_title(tab, cx))
    }

    /// "Lock tab title" (TERM-110): the tab keeps the title it shows now as a name of its own, whatever the program
    /// sets. Again, or an empty name in "Rename tab…": it follows its session again.
    pub(super) fn toggle_title_lock(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(tab @ Tab::Terminal(_)) = self.tabs.get(i) else {
            return;
        };
        let key = tab.key();
        if self.tab_names.remove(&key).is_none()
            && let Some(name) = tab_menu::custom_title(&self.shown_title(tab, cx))
        {
            self.tab_names.insert(key, name);
        }
        self.tabs_changed(cx);
        cx.notify();
    }
}
