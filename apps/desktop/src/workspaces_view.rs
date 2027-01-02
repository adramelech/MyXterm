//! Workspaces (WS-001) and opening many sessions at once (SESS-102), design review WORKSPACES_R1.
//!
//! - **Save** the window's tabs as a named workspace (`workspaces.toml`; references only, no secrets), list, rename,
//!   duplicate and delete them on the Workspaces page, and **open** one: its tabs are added after the open ones as
//!   **cold tabs**. Switching that parks live tabs is the next increment (R1 S1); nothing here closes a tab.
//! - **Cold tabs** show identity and layout and connect nothing until that tab's Connect (R1 Q2). Local shells start
//!   when looked at (R1 N4). Keys typed on a cold tab are dropped, never replayed after connect (R1 M8).
//! - **Bulk connect** ("Connect all eligible", "Connect restored tabs automatically", Open all / Open selected) runs
//!   through one queue (`cold::ConnectQueue`) and takes only eligible tabs: never PROD, a startup command, an unsaved
//!   host or a missing session (R1 M2/M3/M9).
//! - **Restore last session** (setting, off): the window's tabs are kept in `last-session.toml`, written a few seconds
//!   after the tabs change and at quit; turning the setting off deletes it (R1 S2).
//! - **Templates**: saved sessions and local shells only, no folders or unsaved hosts (R1 Q6).

use super::*;
use crate::cold::{self, Exclusion, PaneFacts, Slot};
use crate::select_text::{list_text, page_text, select_text};
use myxterm_l10n::{tr, trn};
use myxterm_sessions::workspaces::{
    self as wsf, PaneKind, SavedPane, SavedTab, SavedWorkspace, SplitLayout, Workspaces,
};

/// The last session is written this long after the last tab change (coalesced; no timer while nothing changes).
const LAST_WRITE_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

/// A saved tab waiting for its Connect.
pub(super) struct ColdTab {
    pub uid: u64,
    pub saved: SavedTab,
    /// Why each pane can't connect as saved, from the last attempt (shown on the card next to the pane).
    pub errors: Vec<Option<String>>,
    pub icon: &'static str,
    /// Every pane is a local shell: it starts when the tab is looked at (R1 N4).
    pub local_only: bool,
    /// Another start of MyXterm asked for it (discussion #464), nobody here did: until someone connects it, looking at it
    /// starts nothing and the last session doesn't remember it, so it never connects by itself at the next start either.
    pub handed: bool,
    /// Some pane is PROD (current entry or saved snapshot): the keyboard starts on the card, not on Connect.
    pub prod: bool,
    pub connect_focus: FocusHandle,
    pub body_focus: FocusHandle,
    /// Opened "with shared input" (MULTI_HOST_SPLIT.md §3a, memory only): multi-input is Ready when it connects from
    /// that act (its own queue run, or the card's "Connect, shared input ready"), never on.
    pub ready_on_connect: bool,
    /// Set only for the duration of the card's "Connect, shared input ready" (a plain Connect drops shared input; a
    /// failed attempt leaves nothing behind, Fable MI-B S1).
    pub ready_asked: bool,
    /// Queued by the open itself: only that queue run counts as the user's act, not a later "Connect all" (S2).
    pub ready_queued: bool,
    pub ready_focus: FocusHandle,
    /// "Move them here" (MULTI_HOST_SPLIT.md §3a step 8, memory only): saved session id → the connected pane in
    /// another tab that moves into this tab when it connects, or why none can (that session connects anew). Each
    /// move is checked again when it runs.
    pub moves: std::collections::HashMap<String, Result<gpui::EntityId, pane_move::Refusal>>,
    /// Issue #465: a user name to ask for before the tab connects.
    pub ask: Box<who_view::Asking>,
    /// "Open files only" of the one session in it (SFTP-110): this one time its files open instead of a terminal.
    pub files_once: bool,
    /// The records of the panes' saved logins were asked for: it connects with what is known now.
    pub logins_read: bool,
}

#[cfg(test)]
thread_local! {
    /// Tests: cold tabs connect into panes that start no process and no connection (no reader threads), so the
    /// real `connect_cold` path runs under the deterministic test scheduler.
    pub(super) static PARKED_PANES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// For each parked pane: whether a person's press started it.
    pub(super) static PRESSED_SEEN: std::cell::RefCell<Vec<bool>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Tells the gate of `handover` that a request was dealt with.
struct Done(std::sync::Arc<myxterm_open_running::Gate>);

impl Drop for Done {
    fn drop(&mut self) {
        self.0.done();
    }
}

/// The texts that can be selected on the Workspaces page, in the sheet that asks for a name and in the restore bar.
const PAGE: &str = "workspaces";
const NAME_SHEET: &str = "workspace-name";
const RESTORE_BAR: &str = "restore-bar";

impl ColdTab {
    /// Local shells only, opened by a person: they start when the tab is looked at.
    pub fn starts_at_a_look(&self) -> bool {
        self.local_only && !self.handed
    }

    /// Where the keyboard goes when the tab is shown: Connect (one Enter) unless PROD, which needs Tab then Enter.
    pub fn default_focus(&self) -> FocusHandle {
        if self.ask.folder.is_some() {
            return self.body_focus.clone();
        }
        if let Some(q) = &self.ask.who {
            return q.focus.clone();
        }
        match cold::card_start(self.prod) {
            cold::CardFocus::Body | cold::CardFocus::Name => self.body_focus.clone(),
            cold::CardFocus::Connect => self.connect_focus.clone(),
            cold::CardFocus::Ready => self.ready_focus.clone(),
        }
    }

    /// The tab came to the front. A question on it holds typing back for a moment again: what is typed now may still be
    /// meant for the tab that was there.
    pub fn take_keyboard(&self, window: &mut Window, cx: &mut App) {
        let focus = self.default_focus();
        if let Some(q) = &self.ask.who
            && !focus.is_focused(window)
        {
            q.restart(cx.background_executor().now());
        }
        if let Some(q) = &self.ask.folder
            && !focus.is_focused(window)
            && !q.has_focus(window)
        {
            q.restart(cx.background_executor().now());
        }
        window.focus(&focus, cx);
    }

    pub fn has_session(&self, id: &str) -> bool {
        self.saved
            .panes
            .iter()
            .any(|p| p.session.as_deref() == Some(id))
    }
}

/// A closed tab that can come back.
pub(super) struct Closed {
    pub saved: SavedTab,
    /// The whole destination of an unsaved one that a saved address can't hold (jump host, key file). Memory only.
    pub quick: Option<who_view::Quick>,
    /// The group it was in; it goes back there while there is one.
    pub group: Option<myxterm_tab_groups::GroupId>,
}

impl From<SavedTab> for Closed {
    fn from(saved: SavedTab) -> Closed {
        Closed {
            saved,
            quick: None,
            group: None,
        }
    }
}

/// Leaves only the pinned tabs, which are in no group.
fn keep_pinned(w: &mut SavedWorkspace) {
    w.retain_tabs(|t| t.pinned);
    w.groups.clear();
    w.active = 0;
}

/// Whether a saved address would lose the way to `t`: without its jump host or key file the tab would come back
/// connecting straight to the host (BUG-219).
fn loses_way(t: &SshTarget) -> bool {
    t.jump.is_some() || t.identity_file.is_some()
}

/// Why a cold tab is being connected.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Why {
    /// The tab was shown (local shells only).
    Looked,
    /// Its own Connect, its menu, or the user opened that session explicitly: consent for these hosts, PROD included.
    Asked,
    /// The bulk queue: eligible tabs only, checked again now (R1 M3: eligibility at dequeue).
    Queue,
}

/// What the name sheet saves.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum NameMode {
    SaveWorkspace,
    SaveTemplate,
    Rename { id: String, template: bool },
}

/// The one-field sheet for Save workspace / Save as template / Rename (R1 Q9: overwrite is a second state of the
/// same sheet, default Cancel).
pub(super) struct NameSheet {
    mode: NameMode,
    input: Entity<TextInput>,
    error: Option<String>,
    /// The typed name is an existing workspace: "Replace" state (id, name, tab count).
    replace: Option<(String, String, usize)>,
    /// In the replace state, the keyboard is on Replace (false = Cancel, the default).
    on_replace: bool,
    buttons: FocusHandle,
    /// Where the keyboard was before the sheet (given back exactly on close, TAB_MENU_R1 M3).
    ret: Option<FocusHandle>,
    _sub: gpui::Subscription,
}

impl NameSheet {
    /// What has its keyboard, and what had it before.
    pub(super) fn keyboard(&mut self, cx: &App) -> (FocusHandle, &mut Option<FocusHandle>) {
        let at = match self.replace {
            Some(_) => self.buttons.clone(),
            None => self.input.focus_handle(cx),
        };
        (at, &mut self.ret)
    }
}

/// Workspaces state of the window.
pub(super) struct WsState {
    saved: Option<Workspaces>,
    load_error: Option<String>,
    /// The workspace opened or saved last in this window: the default name for Save.
    current: Option<String>,
    pub queue: cold::ConnectQueue,
    /// Tabs the queue connects again in place, with the panes it started: only those tell how the tab is doing (its
    /// other panes may have ended long ago).
    again: std::collections::HashMap<u64, Vec<gpui::EntityId>>,
    /// Waiting tabs that Open all put there, with the sessions it was for: other panes of theirs stay as they are.
    pub(super) ended: std::collections::HashMap<u64, Vec<String>>,
    /// Waiting tabs that a person's own press put into the queue (Open all, Connect all), until each starts.
    pub(super) pressed: cold::Presses,
    /// What opens now was named on the command line, maybe by a script: that is no press.
    pub(super) by_command: bool,
    pub(super) queue_task: Option<gpui::Task<()>>,
    /// The restore bar is up (after a restore or a bulk open); dismissed by the user or when nothing is cold.
    pub(super) bar: bool,
    pub(super) sheet: Option<NameSheet>,
    pub page_focus: FocusHandle,
    /// The keyboard row of the Workspaces page (workspaces, then templates).
    page_cursor: usize,
    last_task: Option<gpui::Task<()>>,
    last_written: Option<String>,
    /// Started to open something named on the command line: this MyXterm neither restores nor remembers the last
    /// session, which belongs to the normal one.
    pub(super) apart: bool,
    /// The workspace that opens at start instead of the last session (its id).
    pub(super) start: Option<String>,
    /// Other starts of MyXterm can hand names to this one while this is kept (discussion #464); dropped at quit.
    pub(super) handed: Option<(myxterm_open_running::Listening, gpui::Task<()>)>,
    told: crate::handover::Told,
    /// Tabs closed in this window, newest last (Reopen closed tab, at most `tab_menu::CLOSED_MAX`).
    pub(super) closed: Vec<Closed>,
}

impl WsState {
    pub fn new(cx: &mut App) -> WsState {
        WsState {
            saved: None,
            load_error: None,
            current: None,
            queue: cold::ConnectQueue::default(),
            again: Default::default(),
            ended: Default::default(),
            pressed: Default::default(),
            by_command: false,
            queue_task: None,
            bar: false,
            sheet: None,
            page_focus: cx.focus_handle(),
            page_cursor: 0,
            last_task: None,
            last_written: None,
            apart: false,
            start: None,
            handed: None,
            told: Default::default(),
            closed: Vec::new(),
        }
    }
}

/// What the restore bar and "Connect all eligible" know about the cold tabs of the window.
#[derive(Default)]
pub(super) struct ColdSummary {
    pub cold: usize,
    pub eligible: Vec<u64>,
    pub excluded: Vec<(Exclusion, usize)>,
}

fn layout_to_saved(l: Layout) -> SplitLayout {
    match l {
        Layout::Columns => SplitLayout::Columns,
        Layout::Rows => SplitLayout::Rows,
        Layout::Grid => SplitLayout::Grid,
    }
}

fn layout_from_saved(l: SplitLayout) -> Layout {
    match l {
        SplitLayout::Columns => Layout::Columns,
        SplitLayout::Rows => Layout::Rows,
        SplitLayout::Grid => Layout::Grid,
    }
}

/// A pane's way to connect, checked before anything starts (so a 4-pane tab with one bad pane starts nothing).
pub(super) enum Plan {
    Entry(Box<Entry>),
    Local(Option<std::path::PathBuf>),
    Ssh(Box<SshTarget>),
    /// A saved session that asks who signs in, with the name that was given (issue #465).
    Named(Box<SshTarget>, String),
}

/// "3 tabs", "1 tab".
fn tabs_n(n: usize) -> String {
    trn!(n = n, one = "{n} tab", other = "{n} tabs")
}

/// The Cancel button of the name sheet (one place for both of its states).
fn cancel_label() -> &'static str {
    tr!(ctx = "workspace sheet", "Cancel")
}

/// "Rename" of the name sheet and of a workspace's row.
fn rename_label() -> &'static str {
    tr!(ctx = "workspace sheet", "Rename")
}

/// The ghost button that drops a missing session from a restored tab.
fn remove_from_tab() -> &'static str {
    tr!("Remove from tab")
}

/// The restore bar's button that stops the rest of a bulk open.
fn cancel_the_rest() -> &'static str {
    tr!("Cancel the rest")
}

/// An unsaved destination from the file, validated like typed input: it must parse and print back the same
/// (R1 M9: a hand-edited `-oProxyCommand=…` never reaches ssh).
pub(super) fn adhoc_target(address: &str) -> Result<SshTarget, String> {
    if !wsf::plausible_address(address) {
        return Err(tr!("The saved address isn't valid").to_owned());
    }
    let t = connect::parse(address)?;
    if t.label() != address || t.jump.is_some() || t.identity_file.is_some() {
        return Err(tr!("The saved address isn't valid").to_owned());
    }
    Ok(t)
}

/// Why a web session has no place in a tab, a restored workspace or a preset (PROTO-008, review M9).
fn web_no_tab() -> &'static str {
    tr!("A web session opens in its own web tab, never in a terminal pane: open it from the tree")
}

/// Why a session that opens files only has no terminal pane: FTP, S3, or SSH set so (PROTO-006, PROTO-007, SFTP-110).
fn files_no_pane() -> &'static str {
    tr!(
        "This session opens files only, in a Commander tab of its own, never in a terminal pane: open it from the tree"
    )
}

/// Restored, in a split of many or from a preset, nothing is sent in the clear by itself, and no command runs a second
/// time (PROTO-101).
fn rlogin_no_pane() -> &'static str {
    tr!("rlogin and rsh sessions open one at a time, from the session list")
}

/// SSH sessions that open files only, in the question before several open at once.
fn files_only_line(n: usize) -> String {
    trn!(
        n = n,
        one = "{n} opens files only: it gets a tab that waits for Connect.",
        other = "{n} open files only: each gets a tab that waits for Connect."
    )
}

/// Whether two saved tabs would open the same; a pin or a group makes no difference.
fn same_tab(a: &SavedTab, b: &SavedTab) -> bool {
    (&a.panes, &a.title, a.layout) == (&b.panes, &b.title, b.layout)
}

impl Workspace {
    // ---------------------------------------------------------------- files

    fn workspaces_path() -> Option<std::path::PathBuf> {
        myxterm_sessions::data_dir().map(|d| d.join("workspaces.toml"))
    }

    fn last_path(&self) -> Option<std::path::PathBuf> {
        if self.demo {
            return None;
        }
        myxterm_sessions::data_dir().map(|d| d.join("last-session.toml"))
    }

    /// The saved workspaces, loaded on first use (lazy: nothing is read at start unless restore is on).
    pub(super) fn saved_workspaces(&mut self) -> Result<&mut Workspaces, String> {
        if self.wsp.saved.is_none() {
            let loaded = if self.demo {
                let mut w = Workspaces::empty(std::env::temp_dir().join("myxterm-demo-ws.toml"));
                w.lock(tr!("Demo mode: workspaces aren't saved"));
                Ok(w)
            } else {
                match Self::workspaces_path() {
                    Some(p) => Workspaces::load(p).map_err(|e| {
                        tr!(
                            "Workspaces couldn't be read ({e}); the file was left untouched.",
                            e = e
                        )
                    }),
                    None => Err(tr!("No home directory: workspaces are unavailable.").to_owned()),
                }
            };
            match loaded {
                Ok(mut w) => {
                    if let Err(why) = myxterm_sessions::data_writable() {
                        w.lock(why);
                    }
                    self.wsp.saved = Some(w);
                    self.wsp.load_error = None;
                }
                Err(e) => {
                    self.wsp.load_error = Some(e.clone());
                    return Err(e);
                }
            }
        }
        self.wsp
            .saved
            .as_mut()
            .ok_or_else(|| tr!("Workspaces are unavailable.").to_owned())
    }

    // ---------------------------------------------------------------- snapshot

    /// A pane as it is saved: a saved-session reference, a plain local shell (with its folder when `transient` and
    /// one is known on this machine), or an unsaved SSH destination without jump hosts or key options.
    /// `None`: not saveable (unsaved Telnet, serial or mosh; an SSH destination the file couldn't reproduce).
    fn saved_pane_of(&self, p: &Pane, transient: bool, cx: &App) -> Option<SavedPane> {
        let v = p.view.read(cx);
        // PROTO-104: it would come back as a shell of the host, under the container's title.
        if v.identity().container().is_some() {
            return None;
        }
        let history = v.history().map(str::to_owned);
        if let Some(id) = &p.session {
            let e = self.entry_by_id(id);
            return Some(SavedPane {
                history,
                ..SavedPane::session(
                    id,
                    e.map_or("", |e| e.name.as_str()),
                    e.and_then(|e| e.environment.as_deref()),
                )
            });
        }
        match v.identity() {
            Identity::Local { .. } => {
                let cwd = transient.then(|| v.local_folder()).flatten();
                Some(SavedPane {
                    history,
                    ..SavedPane::local(cwd.as_deref())
                })
            }
            Identity::Ssh(t) => {
                // A saved address has no jump host and no key file: without them the tab would come back connecting
                // straight to the host, so it isn't saved (BUG-219).
                if loses_way(t) {
                    return None;
                }
                let label = t.label();
                adhoc_target(&label).ok().map(|_| SavedPane::ssh(&label))
            }
            _ => None,
        }
    }

    /// One tab as a workspace saves it, or `None` (a tool tab, or nothing in it can be saved). `transient`: as in
    /// [`Self::snapshot`].
    pub(super) fn saved_tab_of(&self, tab: &Tab, transient: bool, cx: &App) -> Option<SavedTab> {
        let title = self.tab_names.get(&tab.key()).cloned();
        let mut saved = match tab {
            Tab::Terminal(t) => {
                let mut focused = 0;
                let mut panes = Vec::new();
                // A tmux session shown as tabs is kept as one tab of its host.
                let only_one = match self.tmux_saves(t) {
                    Some(false) => return None,
                    first => first.is_some(),
                };
                for (j, p) in t.panes.iter().enumerate() {
                    if only_one && !panes.is_empty() {
                        break;
                    }
                    if let Some(sp) = self.saved_pane_of(p, transient, cx) {
                        if j == t.focused {
                            focused = panes.len();
                        }
                        panes.push(sp);
                    }
                }
                SavedTab {
                    title,
                    layout: layout_to_saved(t.layout),
                    focused: if transient { focused } else { 0 },
                    panes,
                    ..SavedTab::default()
                }
            }
            Tab::Cold(t) => {
                if t.ask.quick.as_ref().is_some_and(|q| loses_way(&q.target)) {
                    return None; // as for a connected one (BUG-219)
                }
                let mut s = t.saved.clone();
                s.title = title;
                if !transient {
                    s.focused = 0;
                }
                s
            }
            Tab::Web(v) => {
                let id = self.web_ids.get(&v.entity_id())?;
                let e = self.entry_by_id(id);
                SavedTab {
                    title,
                    panes: vec![SavedPane::session(
                        id,
                        e.map_or("", |e| e.name.as_str()),
                        e.and_then(|e| e.environment.as_deref()),
                    )],
                    ..SavedTab::default()
                }
            }
            // A VNC tab too, or a waiting one would be lost from its workspace once it is connected (BUG-301).
            Tab::Rdp(_) | Tab::Vnc(_) => {
                let id = match tab {
                    Tab::Rdp(v) => self.rdp_ids.get(&v.entity_id()),
                    Tab::Vnc(v) => self.vnc_ids.get(&v.entity_id()),
                    _ => None,
                }?;
                let e = self.entry_by_id(id);
                SavedTab {
                    title,
                    panes: vec![SavedPane::session(
                        id,
                        e.map_or("", |e| e.name.as_str()),
                        e.and_then(|e| e.environment.as_deref()),
                    )],
                    ..SavedTab::default()
                }
            }
            // A files-only session's own tab (a Commander over an SSH tab isn't in `files_ids`).
            Tab::Commander(v) => {
                let id = self.files_ids.get(&v.entity_id())?;
                let e = self.entry_by_id(id);
                SavedTab {
                    title,
                    panes: vec![SavedPane::session(
                        id,
                        e.map_or("", |e| e.name.as_str()),
                        e.and_then(|e| e.environment.as_deref()),
                    )],
                    ..SavedTab::default()
                }
            }
            // Tool tabs (Settings, Tunnels, …) are window-wide, not part of a workspace.
            _ => return None,
        };
        saved.pinned = self.groups.is_pinned(tab.key());
        // Of the workspace it was opened from; `snapshot` numbers both anew.
        (saved.group, saved.window) = (None, None);
        (!saved.panes.is_empty()).then_some(saved)
    }

    /// The open tabs as a workspace. `transient`: also local folders, the active tab and the windows (a saved workspace
    /// and the last session); a template takes none of them.
    pub(super) fn snapshot(&self, transient: bool, cx: &App) -> SavedWorkspace {
        let mut tabs = Vec::new();
        let mut active = 0;
        let mut groups: Vec<myxterm_tab_groups::GroupId> = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            if transient && matches!(tab, Tab::Cold(t) if t.handed) {
                continue;
            }
            // TERM-101: the drop-down terminal's own shell.
            if self.drop_shell_only(i, cx) {
                continue;
            }
            let Some(mut saved) = self.saved_tab_of(tab, transient, cx) else {
                continue;
            };
            if let Some(g) = self.groups.group_of(tab.key()).map(|g| g.id) {
                let at = groups.iter().position(|x| *x == g).unwrap_or_else(|| {
                    groups.push(g);
                    groups.len() - 1
                });
                saved.group = Some(at);
            }
            if i == self.active_of(MAIN_STRIP) && transient {
                active = tabs.len();
            }
            tabs.push((i, saved));
        }
        let windows = if transient {
            self.windows_of(&mut tabs)
        } else {
            Vec::new()
        };
        let tabs = tabs.into_iter().map(|(_, t)| t).collect();
        let groups = (groups.into_iter())
            .filter_map(|id| self.groups.group(id))
            .map(|g| wsf::SavedGroup {
                name: g.name.clone(),
                colour: g.colour.id().into(),
                folded: g.folded,
            })
            .collect();
        SavedWorkspace {
            active,
            tabs,
            groups,
            windows,
            ..SavedWorkspace::default()
        }
    }

    // ---------------------------------------------------------------- closed tabs

    /// Remembers tab `i` just before it closes, for Reopen closed tab (RC1 S5.04): what a workspace would save of it
    /// (saved sessions by id, local shells with their folder, unsaved SSH destinations). No connection, scrollback or
    /// secret is kept; tool tabs aren't remembered.
    pub(super) fn remember_closed_tab(&mut self, i: usize, cx: &App) {
        if self.tmux_closing(i, cx) {
            return;
        }
        let Some(tab) = self.tabs.get(i) else { return };
        let closed = match self.saved_tab_of(tab, true, cx) {
            Some(saved) => Some(saved.into()),
            None => self.closed_whole(tab, cx),
        };
        if let Some(mut closed) = closed {
            closed.group = self.groups.group_of(tab.key()).map(|g| g.id);
            crate::tab_menu::remember_closed(&mut self.wsp.closed, closed);
        }
    }

    /// An unsaved connection that a saved address can't hold, for as long as the app runs.
    fn closed_whole(&self, tab: &Tab, cx: &App) -> Option<Closed> {
        let target = match tab {
            Tab::Terminal(t) => match t.panes.as_slice() {
                [p] if p.session.is_none() => match p.view.read(cx).identity() {
                    Identity::Ssh(t) if t.container.is_none() => t.clone(),
                    _ => return None,
                },
                _ => return None,
            },
            Tab::Cold(t) => t.ask.quick.as_ref()?.target.clone(),
            _ => return None,
        };
        adhoc_target(&target.label()).ok()?;
        Some(Closed {
            saved: SavedTab {
                title: self.tab_names.get(&tab.key()).cloned(),
                panes: vec![SavedPane::ssh(&target.label())],
                ..SavedTab::default()
            },
            quick: Some(who_view::Quick {
                target,
                save: false,
            }),
            group: None,
        })
    }

    /// How many unsaved connections a saved workspace leaves out because it couldn't keep their way (BUG-219).
    pub(super) fn left_out(&self, cx: &App) -> usize {
        let of = |tab: &Tab| {
            match tab {
            Tab::Terminal(t) => t
                .panes
                .iter()
                .filter(|p| {
                    p.session.is_none()
                        && matches!(p.view.read(cx).identity(), Identity::Ssh(t) if t.container.is_none() && loses_way(t))
                })
                .count(),
            Tab::Cold(t) => usize::from(t.ask.quick.as_ref().is_some_and(|q| loses_way(&q.target))),
            _ => 0,
        }
        };
        self.tabs.iter().map(of).sum()
    }

    /// How many container tabs and panes a saved workspace leaves out (PROTO-104).
    pub(super) fn containers_left_out(&self, cx: &App) -> usize {
        (self.tabs.iter())
            .filter_map(|t| match t {
                Tab::Terminal(t) => Some(&t.panes),
                _ => None,
            })
            .flatten()
            .filter(|p| p.view.read(cx).identity().container().is_some())
            .count()
    }

    /// How many closed tabs can come back.
    pub(super) fn closed_tabs(&self) -> usize {
        self.wsp.closed.len()
    }

    /// Reopen closed tab: the newest one comes back as a waiting tab at the end of the strip. Local shells start when
    /// it is shown (as a restored workspace's do); anything remote waits for its own Connect, PROD rules included.
    pub(super) fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Closed {
            saved,
            quick,
            group,
        }) = self.wsp.closed.pop()
        else {
            self.info = Some(format!("{}.", crate::tab_menu::nothing_closed()));
            cx.notify();
            return;
        };
        let title = saved.title.clone();
        let pinned = saved.pinned;
        let mut cold = self.new_cold(saved, cx);
        cold.ask.quick = quick;
        match group {
            _ if pinned => self.groups.set_pinned(cold.uid, true),
            // Not into one that moved to another window.
            Some(id) if (self.groups.among(&self.strip_keys(MAIN_STRIP))).contains(&id) => {
                self.groups.join(cold.uid, id);
            }
            _ => {}
        }
        if let Some(title) = title {
            self.tab_names.insert(cold.uid, title);
        }
        let i = self.push_tab(MAIN_STRIP, Tab::Cold(cold));
        self.activate(i, window, cx);
        cx.notify();
    }

    // ---------------------------------------------------------------- cold tabs

    /// Whether `p` is PROD for gating: the current entry *or* the saved snapshot (never downgraded, R1 M1).
    pub(super) fn pane_prod(&self, p: &SavedPane) -> bool {
        self.session_is_prod(p.session.as_deref())
            || myxterm_sessions::is_prod_tag(p.environment.as_deref())
    }

    /// A saved (or imported) session by id, for what a cold tab will connect to. Unlike `entry_by_id` this skips the
    /// identities kept for open tabs of deleted sessions: a deleted session is missing here (RC1 S12.06: a
    /// workspace tab of a session deleted while open still showed its endpoint and a working Connect).
    pub(super) fn saved_entry(&self, id: &str) -> Option<&Entry> {
        self.store
            .as_ref()
            .and_then(|s| s.get(id))
            .or_else(|| self.imported.iter().find(|e| e.id == id))
    }

    fn pane_facts(&self, p: &SavedPane) -> PaneFacts {
        match p.kind {
            PaneKind::Local => PaneFacts::default(),
            PaneKind::Ssh => PaneFacts {
                unsaved: true,
                missing: p.address.is_none(),
                ..PaneFacts::default()
            },
            PaneKind::Session => {
                let e = p.session.as_deref().and_then(|id| self.saved_entry(id));
                let command = e.and_then(|e| self.signs_shown(e).remote_command);
                PaneFacts {
                    missing: e.is_none(),
                    prod: self.pane_prod(p),
                    startup_command: command.is_some_and(|c| !c.trim().is_empty()),
                    asks: e.is_some_and(|e| e.kind == Kind::Ssh && e.ssh.ask_sign_in),
                    team: e.is_some_and(|e| connect::team_settled(e).is_err()),
                    folder_login: e.is_some_and(|e| self.folder_offer(&e.id).is_some()),
                    unsaved: false,
                    system_client: e.is_some_and(|e| self.desktop_leaves_app(e)),
                    // Of the whole tab ([`Self::cold_exclusion`]).
                    files: false,
                }
            }
        }
    }

    pub(super) fn cold_exclusion(&self, t: &ColdTab) -> Option<Exclusion> {
        let mut facts: Vec<PaneFacts> =
            (t.saved.panes.iter()).map(|p| self.pane_facts(p)).collect();
        if let [f] = facts.as_mut_slice() {
            f.files = self.opens_files(t);
        }
        cold::exclusion(&facts)
    }

    /// Whether a pane starts a local shell (a plain one or a saved local session).
    fn pane_is_local(&self, p: &SavedPane) -> bool {
        match p.kind {
            PaneKind::Local => true,
            PaneKind::Ssh => false,
            PaneKind::Session => p
                .session
                .as_deref()
                .and_then(|id| self.entry_by_id(id))
                .is_some_and(|e| e.kind == Kind::Local && !e.is_prod()),
        }
    }

    pub(super) fn new_cold(&self, saved: SavedTab, cx: &mut Context<Self>) -> ColdTab {
        let first = saved.panes.first();
        let icon = if saved.panes.len() > 1 {
            "grid"
        } else {
            match first.map(|p| p.kind) {
                Some(PaneKind::Local) => kind_icon(Kind::Local),
                Some(PaneKind::Ssh) => kind_icon(Kind::Ssh),
                _ => first
                    .and_then(|p| p.session.as_deref())
                    .and_then(|id| self.entry_by_id(id))
                    .map_or("kind-other", |e| kind_icon(e.kind)),
            }
        };
        let local_only =
            !saved.panes.is_empty() && saved.panes.iter().all(|p| self.pane_is_local(p));
        let prod = saved.panes.iter().any(|p| self.pane_prod(p));
        ColdTab {
            uid: next_tab_uid(cx),
            errors: vec![None; saved.panes.len()],
            saved,
            icon,
            local_only,
            handed: false,
            prod,
            connect_focus: cx.focus_handle(),
            body_focus: cx.focus_handle(),
            ready_on_connect: false,
            ready_asked: false,
            ready_queued: false,
            logins_read: false,
            files_once: false,
            moves: std::collections::HashMap::new(),
            ask: Default::default(),
            ready_focus: cx.focus_handle(),
        }
    }

    /// Re-reads the PROD gate of cold tab `i` (a session edited to PROD after the restore).
    pub(super) fn refresh_cold_gate(&mut self, i: usize) {
        let prod = match self.tabs.get(i) {
            Some(Tab::Cold(t)) => t.saved.panes.iter().any(|p| self.pane_prod(p)),
            _ => return,
        };
        if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
            t.prod = prod;
        }
    }

    pub(super) fn cold_title(&self, t: &ColdTab, cx: &App) -> String {
        match t.saved.panes.first() {
            Some(p) => {
                // A split of several places: the first and how many others (MULTI_HOST_SPLIT.md §2.6).
                let mut places: Vec<String> = Vec::new();
                for q in &t.saved.panes {
                    let place = q
                        .session
                        .clone()
                        .unwrap_or_else(|| self.saved_pane_title(q));
                    if !places.contains(&place) {
                        places.push(place);
                    }
                }
                crate::open_split::title(&self.short_saved_title(p, cx), places.len())
            }
            None => tr!("Empty tab").to_owned(),
        }
    }

    /// As a live pane's: an unsaved host without its user, unless it is open as another user too.
    fn short_saved_title(&self, p: &SavedPane, cx: &App) -> String {
        match p.address.as_deref().filter(|_| p.kind == PaneKind::Ssh) {
            Some(a) => {
                let me = crate::tab_menu::Place::of_label(a);
                crate::tab_menu::unsaved_title(a, self.other_user_open(&me, cx))
            }
            None => self.saved_pane_title(p),
        }
    }

    fn saved_pane_title(&self, p: &SavedPane) -> String {
        match p.kind {
            PaneKind::Local => match p.cwd.as_deref() {
                Some(d) => {
                    let home =
                        crate::platform::home_dir().map(|h| h.to_string_lossy().into_owned());
                    dir_label(d, home.as_deref())
                }
                None => shell_name(),
            },
            PaneKind::Ssh => p
                .address
                .clone()
                .unwrap_or_else(|| tr!(ctx = "saved pane title", "Unsaved host").to_owned()),
            PaneKind::Session => p
                .session
                .as_deref()
                .and_then(|id| self.entry_by_id(id))
                .map(|e| e.name.clone())
                .or_else(|| p.name.clone().filter(|n| !n.is_empty()))
                .unwrap_or_else(|| tr!("Missing session").to_owned()),
        }
    }

    /// The environment drawn on a cold tab: the current entry's, else the snapshot's; the most severe pane wins.
    pub(super) fn cold_env(&self, t: &ColdTab) -> Option<String> {
        most_severe_env(t.saved.panes.iter().map(|p| {
            match p.session.as_deref().and_then(|id| self.entry_by_id(id)) {
                Some(e) => self.guarded(e).environment.clone(),
                None => p.environment.clone(),
            }
        }))
    }

    pub(super) fn cold_hosts(&self, t: &ColdTab) -> String {
        t.saved
            .panes
            .iter()
            .map(
                |p| match p.session.as_deref().and_then(|id| self.saved_entry(id)) {
                    Some(e) => e.label(),
                    None => self.saved_pane_title(p),
                },
            )
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub(super) fn cold_tooltip(&self, t: &ColdTab) -> String {
        let mut lines = vec![tr!("Not connected \u{b7} Connect in the tab").to_string()];
        for p in &t.saved.panes {
            let env = if self.pane_prod(p) {
                " \u{b7} PROD"
            } else {
                ""
            };
            lines.push(format!("{}{env}", self.saved_pane_title(p)));
        }
        lines.join("\n")
    }

    /// Adds `w`'s tabs after the open ones as cold tabs (custom titles kept). `activate`: show the saved active tab.
    /// Returns the new tabs' keys. With "Connect restored tabs automatically", the eligible ones are queued.
    pub(super) fn add_cold_tabs(
        &mut self,
        w: &SavedWorkspace,
        activate: bool,
        queue: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<u64> {
        let mut keys = Vec::new();
        // Every new tab's key, also of those that aren't cold, and the groups by their place in the file.
        let mut all = Vec::new();
        let mut groups = std::collections::HashMap::new();
        let mut made = window_restore::Windows::default();
        let mut by_place = vec![None; w.tabs.len()];
        let counts: Vec<usize> = w.tabs.iter().map(|t| t.panes.len()).collect();
        let (order, shown) = cold::restore_order(&counts, w.active);
        for (at, t) in order.iter().map(|&i| (i, &w.tabs[i])) {
            // A saved web session comes back as its own web tab, cold: it loads only on its Load page (W13).
            if let [p] = t.panes.as_slice()
                && p.kind == PaneKind::Session
                && let Some(e) = p
                    .session
                    .as_deref()
                    .and_then(|id| self.saved_entry(id))
                    .filter(|e| e.kind == Kind::Web)
                    .cloned()
            {
                let v = self.web_tab_at_end(&e, window, cx);
                all.push(v.entity_id().as_u64());
                self.mark_restored(v.entity_id().as_u64(), t, w, &mut groups);
                if let Some(title) = &t.title {
                    self.tab_names.insert(v.entity_id().as_u64(), title.clone());
                }
                continue;
            }
            // So does an FTP or S3 session: it connects only on its own Connect.
            if let [p] = t.panes.as_slice()
                && p.kind == PaneKind::Session
                && let Some(e) = p
                    .session
                    .as_deref()
                    .and_then(|id| self.saved_entry(id))
                    .filter(|e| e.kind.files_only())
                    .cloned()
                && let Ok(v) = self.files_tab_at_end(&e, cx)
            {
                all.push(v.entity_id().as_u64());
                self.mark_restored(v.entity_id().as_u64(), t, w, &mut groups);
                if let Some(title) = &t.title {
                    self.tab_names.insert(v.entity_id().as_u64(), title.clone());
                }
                continue;
            }
            let cold = self.new_cold(t.clone(), cx);
            if let Some(title) = &t.title {
                self.tab_names.insert(cold.uid, title.clone());
            }
            keys.push(cold.uid);
            all.push(cold.uid);
            self.mark_restored(cold.uid, t, w, &mut groups);
            by_place[at] = Some(cold.uid);
            let s = self.strip_back(t, w, &mut made);
            self.push_tab(s, Tab::Cold(cold));
        }
        // In order again: a tab may have got its pin or group only after it was opened.
        self.settle(MAIN_STRIP);
        self.open_windows_back(w, made, &by_place, window, cx);
        if all.is_empty() {
            return keys;
        }
        if !keys.is_empty() {
            self.wsp.bar = true;
        }
        if activate
            && let Some(i) = all.get(shown).and_then(|k| self.tab_index(*k))
            && self.strip_of(i) == MAIN_STRIP
        {
            self.activate(i, window, cx);
        }
        if queue {
            self.enqueue_eligible(&keys, false, window, cx);
        }
        cx.notify();
        keys
    }

    pub(super) fn cold_summary(&self, _cx: &App) -> ColdSummary {
        let mut s = ColdSummary::default();
        let mut counts: std::collections::BTreeMap<Exclusion, usize> = Default::default();
        for tab in &self.tabs {
            if let Tab::Cold(t) = tab {
                s.cold += 1;
                match self.cold_exclusion(t) {
                    None => s.eligible.push(t.uid),
                    Some(e) => *counts.entry(e).or_default() += 1,
                }
            }
        }
        s.excluded = counts.into_iter().collect();
        s
    }

    /// `pressed`: by a person's own press on these tabs or their sessions, not by a restore.
    fn enqueue_eligible(
        &mut self,
        keys: &[u64],
        pressed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let eligible: Vec<u64> = keys
            .iter()
            .copied()
            .filter(|k| {
                matches!(self.tab_index(*k).and_then(|i| self.tabs.get(i)),
                    Some(Tab::Cold(t)) if self.cold_exclusion(t).is_none())
            })
            .collect();
        if eligible.is_empty() {
            return;
        }
        self.wsp.queue.push(eligible.iter().copied());
        if pressed {
            self.note_pressed(&eligible);
        }
        self.queue_run(window, cx);
    }

    /// A person's own press put these tabs into the queue: a password manager may be asked for them without another one.
    fn note_pressed(&mut self, keys: &[u64]) {
        if !self.wsp.by_command {
            let now = std::time::Instant::now();
            self.wsp.pressed.note(keys.iter().copied(), now);
        }
    }

    /// Resume after a pause: a press, for the tabs that still wait.
    pub(super) fn queue_resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wsp.queue.resume();
        let waiting: Vec<u64> = self.wsp.queue.waiting_keys().collect();
        self.note_pressed(&waiting);
        self.queue_run(window, cx);
        cx.notify();
    }

    /// "Cancel the rest": the waiting tabs stay as they are.
    pub(super) fn queue_cancel(&mut self, cx: &mut Context<Self>) {
        self.wsp.queue.cancel();
        self.wsp.pressed.clear();
        cx.notify();
    }

    /// "Connect all eligible tabs" (restore bar, palette): the visible window's cold tabs that may connect in bulk.
    pub(super) fn connect_all_eligible(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.cold_summary(cx);
        if s.eligible.is_empty() {
            self.info = Some(tr!("No tab waiting to connect can connect in bulk.").to_owned());
            cx.notify();
            return;
        }
        self.wsp.queue.resume();
        self.wsp.queue.push(s.eligible.iter().copied());
        self.note_pressed(&s.eligible);
        self.queue_run(window, cx);
        cx.notify();
    }

    /// Something that can change the queue happened: a pane's sign-in moved or it ended, a tab closed. Nothing to
    /// do, and nothing looked at, unless the queue has work.
    pub(super) fn queue_event(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.wsp.queue.is_active() {
            self.queue_run(window, cx);
        }
    }

    /// The render-time safety net of [`Self::queue_run`]: a place is free, tabs wait, and nothing is armed (a place
    /// freed outside a pane event). Two comparisons per frame; the look itself runs after the frame.
    pub(super) fn queue_stalled(&self) -> bool {
        self.wsp.queue_task.is_none() && self.wsp.queue.has_room()
    }

    /// Looks at the queue once: frees finished places, starts the tabs whose turn it is, and arms at most one
    /// one-shot timer for the next moment that time alone changes something (`cold::ConnectQueue::wake`). The queue
    /// is driven by pane events ([`Self::queue_event`]); while sign-in cards wait for the user there is no timer at
    /// all, and nothing redraws (BUG-076: this was a 250 ms tick that notified the workspace for as long as any
    /// card waited).
    pub(super) fn queue_run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Issue #342 (Fable M-5): the queue starts the main window's cold tabs and arms its own wake; neither may
        // belong to a detached window that closes meanwhile. Asked from one (a pane event there, its palette), the
        // look runs in the main window.
        if window.window_handle() != self.main {
            self.in_main(cx, |ws, window, cx| ws.queue_run(window, cx));
            return;
        }
        self.wsp.queue_task = None;
        if !self.wsp.queue.is_active() {
            return;
        }
        let to_start = self.queue_step(cx);
        if !to_start.is_empty() {
            self.start_queued(to_start, window, cx);
            cx.notify();
        }
        let Some(wait) = self.queue_wake(cx) else {
            return;
        };
        let main = self.main;
        self.wsp.queue_task = Some(cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(wait).await;
            let _ = main.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.queue_run(window, cx);
                    // The restore bar counts the tabs still waiting.
                    cx.notify();
                })
            });
        }));
    }

    /// How each started tab holds its place, with its name for the pause message.
    fn queue_holds(
        &self,
        cx: &App,
    ) -> std::collections::HashMap<u64, ((Slot, Option<std::time::Duration>), String)> {
        let mut holds = std::collections::HashMap::new();
        for tab in &self.tabs {
            if let Tab::Terminal(t) = tab {
                // RC2 S12.07: a tab holds its slot until every pane is signed in (not just until its first card
                // is answered), and a pane that fails or ends before signing in pauses the queue.
                let mine = self.wsp.again.get(&t.uid);
                let hold = cold::tab_hold(
                    t.panes
                        .iter()
                        .filter(|p| mine.is_none_or(|m| m.contains(&p.view.entity_id())))
                        .map(|p| cold::pane_hold(&p.view.read(cx).queue_state(cx))),
                );
                holds.insert(t.uid, (hold, self.tab_label(tab, cx)));
            }
        }
        holds
    }

    fn queue_step(&mut self, cx: &mut Context<Self>) -> Vec<u64> {
        let now = std::time::Instant::now();
        let holds = self.queue_holds(cx);
        let start = self.wsp.queue.step(
            now,
            |k| holds.get(&k).map_or(Slot::Done, |h| h.0.0),
            |k| holds.get(&k).map(|h| h.1.clone()).unwrap_or_default(),
        );
        let queue = &self.wsp.queue;
        self.wsp.pressed.after(queue, &start);
        self.wsp.again.retain(|k, _| queue.holds(*k));
        // Not those that start now: `reconnect_queued` takes them.
        (self.wsp.ended).retain(|k, _| queue.position(*k).is_some() || queue.holds(*k));
        start
    }

    /// When the queue next needs a look by itself, if ever (read after the step, with the tabs it just started).
    fn queue_wake(&self, cx: &App) -> Option<std::time::Duration> {
        let holds = self.queue_holds(cx);
        self.wsp.queue.wake(std::time::Instant::now(), |k| {
            holds.get(&k).map_or((Slot::Done, None), |h| h.0)
        })
    }

    /// Starts queued tabs; eligibility is checked again now (R1 M3). A background conversion never moves the keyboard.
    fn start_queued(&mut self, keys: Vec<u64>, window: &mut Window, cx: &mut Context<Self>) {
        for k in keys {
            match self.tab_index(k) {
                // Issue #342: its panes start in the window that shows them.
                Some(i)
                    if matches!(self.tabs.get(i), Some(Tab::Cold(_)))
                        && self.strip_of(i) != MAIN_STRIP =>
                {
                    let win = self.strips[self.strip_of(i)].win;
                    self.in_strip(win, cx, move |ws, window, cx| {
                        let started = (ws.tab_index(k))
                            .is_some_and(|i| ws.connect_cold(i, Why::Queue, window, cx));
                        if !started {
                            ws.wsp.queue.release(k);
                            ws.queue_event(window, cx);
                        }
                    });
                }
                Some(i) if matches!(self.tabs.get(i), Some(Tab::Cold(_))) => {
                    if !self.connect_cold(i, Why::Queue, window, cx) {
                        self.wsp.queue.release(k);
                        // It asks something first: whoever answers presses for it.
                        self.wsp.pressed.take(k, std::time::Instant::now());
                    }
                }
                Some(i) if matches!(self.tabs.get(i), Some(Tab::Terminal(_))) => {
                    let panes = self.reconnect_queued(k, cx);
                    if panes.is_empty() {
                        self.wsp.queue.release(k);
                    } else {
                        self.wsp.again.insert(k, panes);
                    }
                }
                _ => self.wsp.queue.release(k),
            }
        }
    }

    /// The panes a saved session opens in (terminal kinds); `Err` with the reason shown on the card.
    pub(super) fn plan_pane(&self, p: &SavedPane) -> Result<Plan, String> {
        match p.kind {
            PaneKind::Local => Ok(Plan::Local(crate::tab_menu::local_dir(p.cwd.as_deref()))),
            PaneKind::Ssh => p
                .address
                .as_deref()
                .ok_or_else(|| tr!("The saved address isn't valid").to_owned())
                .and_then(adhoc_target)
                .map(|t| Plan::Ssh(Box::new(t))),
            PaneKind::Session => {
                let id = p.session.as_deref().unwrap_or_default();
                let Some(e) = self.saved_entry(id).cloned() else {
                    // R1 M10: "unavailable" is not "deleted".
                    return Err(cold::missing_session_text(
                        self.store.is_some(),
                        p.name.as_deref(),
                        id,
                    ));
                };
                // TEAM-001: a place that somebody else has changed waits for a person, for every way that leads here.
                if !self.teams_let_through(id) {
                    connect::team_settled(&e)?;
                }
                match e.kind {
                    Kind::Ssh => target_of(&e).map(|_| ())?,
                    Kind::Mosh => crate::mosh_tab::identity(&e).map(|_| ())?,
                    Kind::Serial if e.serial.port.trim().is_empty() => {
                        return Err(tr!("No serial port: edit the session and pick one").to_owned());
                    }
                    // Review M9: a web session is never opened by restore, a preset or the queue.
                    Kind::Web => return Err(web_no_tab().to_owned()),
                    Kind::Ftp | Kind::S3 => return Err(files_no_pane().to_owned()),
                    Kind::Rlogin => return Err(rlogin_no_pane().to_owned()),
                    Kind::Serial | Kind::Local | Kind::Telnet | Kind::Rdp | Kind::Vnc => {}
                }
                Ok(Plan::Entry(Box::new(e)))
            }
        }
    }

    /// A pane for saved session `e` (terminal kinds), wired like any other.
    pub(super) fn entry_pane(
        &mut self,
        e: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Pane, String> {
        if let Some(why) = crate::edition::refusal(crate::edition::STORE, e) {
            return Err(crate::edition::see_more(why));
        }
        if e.opens_files() {
            return Err(files_no_pane().to_owned());
        }
        let session = Some(e.id.clone());
        match e.kind {
            Kind::Local => {
                let (cmd, shell, notice) = crate::shells::session_command(e);
                if notice.is_some() {
                    self.banner = notice;
                }
                self.new_pane(cmd, Identity::Local { shell }, session, window, cx)
                    .map_err(|err| err.to_string())
            }
            Kind::Mosh => {
                let identity = crate::mosh_tab::identity(e)?;
                self.mosh_pane(identity, session, window, cx)
                    .map_err(|err| err.to_string())
            }
            Kind::Serial => {
                let identity = Identity::Serial {
                    port: myxterm_serial::preferred_path(e.serial.port.trim()),
                    settings: crate::backends::line_words(&e.serial),
                    break_len: crate::backends::break_duration(&e.serial),
                };
                let spec = crate::backends::serial_spec(&e.serial);
                TerminalView::open_stream(spec, identity, cx)
                    .map(|view| self.wire_pane(view, session, window, cx))
                    .map_err(|err| err.to_string())
            }
            Kind::Telnet => {
                let port = e.port.unwrap_or(myxterm_sessions::TELNET_PORT);
                let term = e
                    .term_type()
                    .unwrap_or(myxterm_sessions::DEFAULT_TERM)
                    .to_string();
                let via = self.telnet_via(e)?;
                let size = (100, 30);
                let spec = crate::backends::telnet_spec(&e.host, port, &term, size, via.clone());
                let identity = Identity::Telnet {
                    host: e.host.trim().to_string(),
                    port,
                    via,
                };
                TerminalView::open_stream(spec, identity, cx)
                    .map(|view| self.wire_pane(view, session, window, cx))
                    .map_err(|err| err.to_string())
            }
            // A click on its session opens it: rlogin and rsh aren't started again by themselves.
            Kind::Rlogin => Err(rlogin_no_pane().to_owned()),
            Kind::Ssh => {
                let target = target_of(e)?;
                self.ssh_pane(target, session, window, cx)
                    .map_err(|err| err.to_string())
            }
            Kind::Rdp | Kind::Vnc => Err(tr!("A remote desktop can't share a tab").to_owned()),
            // Review M9: never opened by restore, presets or a queue; it has no tab.
            Kind::Web => Err(web_no_tab().to_owned()),
            Kind::Ftp | Kind::S3 => Err(files_no_pane().to_owned()),
        }
    }

    /// The logins of cold tab `uid` were read (or can't be): it connects, unless it was closed, connected or left
    /// meanwhile.
    fn cold_logins_read(
        &mut self,
        uid: u64,
        why: Why,
        ready_asked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.tab_index(uid) else { return };
        let shown = self.is_shown(i);
        let Some(Tab::Cold(t)) = self.tabs.get_mut(i) else {
            return;
        };
        t.logins_read = true;
        if why == Why::Looked && !shown {
            return;
        }
        t.ready_asked = ready_asked;
        let started = self.connect_cold(i, why, window, cx);
        if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
            t.ready_asked = false;
        }
        if !started && why == Why::Queue {
            self.wsp.queue.release(uid);
            self.queue_event(window, cx);
        }
    }

    /// Connects cold tab `i` in place: same position, key, title and layout (R1 M7). Every pane is checked first;
    /// if one can't connect as saved, nothing starts and the card says why per pane. Returns whether it started.
    pub(super) fn connect_cold(
        &mut self,
        i: usize,
        why: Why,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Tab::Cold(t)) = self.tabs.get(i) else {
            return false;
        };
        let trigger = match why {
            Why::Looked => cold::Trigger::Looked,
            Why::Asked => cold::Trigger::Asked,
            Why::Queue => cold::Trigger::Queue,
        };
        // Eligibility now, not when queued: a session edited to PROD meanwhile doesn't connect (R1 M3).
        if !cold::may_start(trigger, t.starts_at_a_look(), self.cold_exclusion(t)) {
            return false;
        }
        let uid = t.uid;
        // Issue #342: the session became one that only the main window shows (a desktop, files). It goes there first.
        if self.strip_of(i) != MAIN_STRIP && !self.stays_beside(i) {
            let tab = self.take_tab(i);
            let at = self.push_tab(MAIN_STRIP, tab);
            if why == Why::Asked {
                self.set_active(MAIN_STRIP, at);
            }
            self.in_main(cx, move |ws, window, cx| {
                let started =
                    (ws.tab_index(uid)).is_some_and(|i| ws.connect_cold(i, why, window, cx));
                if !started && why == Why::Queue {
                    ws.wsp.queue.release(uid);
                    ws.queue_event(window, cx);
                }
                if why == Why::Asked {
                    window.activate_window();
                }
            });
            cx.notify();
            return true;
        }
        let Some(Tab::Cold(t)) = self.tabs.get(i) else {
            return false;
        };
        if why == Why::Asked {
            let ids: Vec<String> = (t.saved.panes.iter())
                .filter_map(|p| p.session.clone())
                .filter(|id| !t.moves.contains_key(id))
                .collect();
            for id in ids {
                let resume = teams_ask::Resume::Cold(uid);
                if self.team_question(&id, resume, window, cx) {
                    return false;
                }
            }
        }
        let Some(Tab::Cold(t)) = self.tabs.get(i) else {
            return false;
        };
        let had_focus = t.connect_focus.is_focused(window)
            || t.body_focus.is_focused(window)
            || t.ask.folder.as_ref().is_some_and(|q| q.has_focus(window))
            || t.ready_focus.is_focused(window)
            || t.ask
                .who
                .as_ref()
                .is_some_and(|q| q.focus.is_focused(window));
        // SESS-002: what a folder gives is used once the person has said so, on the card and before anything starts.
        if why == Why::Asked {
            let focus = cold::keyboard_follows(trigger, self.is_shown(i), had_focus);
            if self.ask_folder(i, focus, None, window, cx) {
                return false;
            }
        }
        let Some(Tab::Cold(t)) = self.tabs.get(i) else {
            return false;
        };
        // Opened with shared input: Ready only from that act, its queue run or the card's own button (§3a step 7).
        let (ready_flag, ready_asked) = (t.ready_on_connect, t.ready_asked);
        let own_run = match why {
            Why::Looked => true,
            Why::Queue => t.ready_queued,
            _ => false,
        };
        let saved = t.saved.clone();
        let moves = t.moves.clone();
        // It no longer waits; a slot the queue gave it stays until its sign-in ends or the tab closes (RC3 S12.07:
        // `remove` here freed the slot at once, so all of Open all reached the servers before one password was
        // answered, and a failed sign-in never paused the rest).
        self.wsp.queue.connecting(uid);
        // A remote desktop tab: it opens the way it always does (a tab or the system client), in this tab's place.
        if let [p] = saved.panes.as_slice()
            && let Some(e) = p
                .session
                .as_deref()
                .and_then(|id| self.entry_by_id(id))
                .cloned()
            && matches!(e.kind, Kind::Rdp | Kind::Vnc)
        {
            if why == Why::Queue {
                // In the background: the tab takes the cold tab's place without being shown or focused.
                return self.queue_desktop(uid, e, window, cx);
            }
            let before = self.tabs.len();
            let s = self.strip_of(i);
            let pos = self.active_pos(s);
            self.remove_tab(i);
            // Its pin or group goes on with the tab that takes its place.
            self.groups.rekey(uid, myxterm_tab_groups::IN_BETWEEN);
            self.forget_tab(uid);
            if pos > i - self.strip_start(s) || pos >= self.strip_range(s).len() {
                self.set_active_pos(s, pos.saturating_sub(1));
            }
            self.open_entry(&e, true, window, cx);
            if self.tabs.len() == before {
                // The new tab was pushed at the end of the strip (and activated): put it where the cold tab was.
                let last = self.strip_range(s).end - 1;
                let key = self.tabs[last].key();
                self.groups.rekey(myxterm_tab_groups::IN_BETWEEN, key);
                self.move_in_strip(last, i);
                self.settle(s);
            } else {
                self.groups.forget(myxterm_tab_groups::IN_BETWEEN);
                let a = self.active_of(s);
                self.activate(a, window, cx);
            }
            self.tabs_changed(cx);
            cx.notify();
            return true;
        }
        // "Move them here" (§3a step 8): the open panes that move into this tab, checked now, at execution time. A
        // refused one, or one that couldn't move from the start, connects anew like the others, and the result line
        // names it with the reason.
        let background = why == Why::Queue;
        let mut takes: Vec<Option<gpui::EntityId>> = Vec::with_capacity(saved.panes.len());
        let mut refused: Vec<String> = Vec::new();
        for p in &saved.panes {
            let take = match p.session.as_deref().and_then(|id| moves.get(id)) {
                None => None,
                Some(m) => {
                    match (*m).and_then(|v| self.move_check(v, background, cx).map(|()| v)) {
                        Ok(v) => Some(v),
                        // In the background a reason that may pass leaves the tab waiting for the user's Connect: the
                        // user chose to move this session, not to dial it again (Fable MTH S1). Nothing started yet;
                        // the queue lets the place go.
                        Err(r) if background && r.passes() => {
                            cx.notify();
                            return false;
                        }
                        Err(r) => {
                            refused.push(r.sentence(&self.saved_pane_title(p)));
                            None
                        }
                    }
                }
            };
            takes.push(take);
        }
        let plans: Vec<Option<Result<Plan, String>>> = saved
            .panes
            .iter()
            .zip(&takes)
            .map(|(p, take)| {
                take.is_none().then(|| {
                    let plan = self.plan_pane(p)?;
                    match &plan {
                        // It has no place in a split.
                        Plan::Entry(e) if saved.panes.len() > 1 && e.opens_files() => {
                            Err(files_no_pane().to_owned())
                        }
                        _ => Ok(plan),
                    }
                })
            })
            .collect();
        if plans.iter().flatten().any(Result::is_err) {
            if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
                t.errors = plans
                    .iter()
                    .map(|r| r.as_ref().and_then(|r| r.as_ref().err().cloned()))
                    .collect();
            }
            cx.notify();
            return false;
        }
        // A saved login may name the session's user: its record is read first, off the UI thread, as for every open
        // (BUG-019). The cold tab stays until that is done.
        let entries: Vec<Entry> = plans
            .iter()
            .flatten()
            .filter_map(|p| match p {
                Ok(Plan::Entry(e)) => Some((**e).clone()),
                _ => None,
            })
            .collect();
        if let Some(Tab::Cold(t)) = self.tabs.get(i)
            && !t.logins_read
        {
            // The built-in Unix shell is read off the UI thread, too (TOOL-105).
            let shell = entries.iter().any(crate::shells::unix_shell_unread);
            let mut unread: Vec<(Entry, Vec<String>)> = Vec::new();
            for e in entries {
                let ids = crate::vault_io::uncached_for(&e, &self.jump_sessions(e.jump.as_deref()));
                if !ids.is_empty() {
                    unread.push((e, ids));
                }
            }
            let first = unread.first().map(|(e, _)| e.clone());
            let mut ids: Vec<String> = unread.into_iter().flat_map(|(_, ids)| ids).collect();
            ids.sort();
            ids.dedup();
            let ids_empty = ids.is_empty();
            let read = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| match first
            {
                Some(first) => {
                    ws.read_credentials_then(first, ids, window, cx, move |ws, _, window, cx| {
                        ws.cold_logins_read(uid, why, ready_asked, window, cx);
                    });
                }
                None => ws.cold_logins_read(uid, why, ready_asked, window, cx),
            };
            if shell {
                self.read_unix_shell_then(window, cx, read);
                return true;
            }
            if !ids_empty {
                read(self, window, cx);
                return true;
            }
        }
        // Issue #465: a pane that needs a user name asks for it on the card, one pane after another, before anything of
        // this tab starts.
        let ask = match self.tabs.get(i) {
            Some(Tab::Cold(t)) => self.pane_to_ask(t, |j| takes[j].is_none()),
            _ => None,
        };
        if let Some(j) = ask {
            let focus = cold::keyboard_follows(trigger, self.is_shown(i), had_focus);
            self.ask_who(i, j, focus, window, cx);
            return false;
        }
        let plans: Vec<Option<Result<Plan, String>>> = match self.tabs.get(i) {
            Some(Tab::Cold(t)) => plans
                .into_iter()
                .enumerate()
                .map(|(j, plan)| match (plan, self.named_target(t, j)) {
                    (Some(Ok(Plan::Entry(e))), Some(target)) => {
                        Some(Ok(Plan::Named(Box::new(target), e.id.clone())))
                    }
                    (Some(Ok(Plan::Ssh(_))), Some(target)) => Some(Ok(Plan::Ssh(Box::new(target)))),
                    (plan, _) => plan,
                })
                .collect(),
            _ => plans,
        };
        if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
            t.ask.names.clear();
            t.ask.not_now.clear();
        }
        // What a password manager may be asked on without another press.
        let noted = self.wsp.pressed.take(uid, std::time::Instant::now());
        let pressed = noted || (why == Why::Asked && !self.wsp.by_command);
        // SFTP-110: its files, without a terminal.
        let files = matches!(self.tabs.get(i), Some(Tab::Cold(t)) if self.opens_files(t));
        if files && matches!(plans.as_slice(), [Some(Ok(_))]) {
            let focus = cold::keyboard_follows(trigger, self.is_shown(i), had_focus);
            for plan in plans.into_iter().flatten().flatten() {
                self.pressed = pressed;
                let opened = self.files_into_cold(i, plan, focus, window, cx);
                self.pressed = false;
                if let Err(why) = opened {
                    if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
                        t.errors = vec![Some(why)];
                    }
                    cx.notify();
                    return false;
                }
            }
            return true;
        }
        // In saved order: a pane made here, or the pane that moves here (taken once every new one exists).
        let mut slots: Vec<Result<Pane, gpui::EntityId>> = Vec::new();
        let mut failed = Vec::new();
        let mut opened = Vec::new();
        for ((plan, take), saved) in plans.into_iter().zip(takes).zip(&saved.panes) {
            let plan = match (plan, take) {
                (Some(Ok(plan)), _) => plan,
                (_, Some(v)) => {
                    slots.push(Err(v));
                    continue;
                }
                _ => continue,
            };
            #[cfg(test)]
            if PARKED_PANES.with(std::cell::Cell::get) {
                PRESSED_SEEN.with(|p| p.borrow_mut().push(pressed));
                let session = match &plan {
                    Plan::Entry(e) => Some(e.id.clone()),
                    Plan::Named(_, id) => Some(id.clone()),
                    _ => None,
                };
                let at = match plan {
                    Plan::Entry(e) if e.kind == Kind::Ssh => target_of(&e).ok(),
                    Plan::Named(t, _) | Plan::Ssh(t) => Some(*t),
                    Plan::Entry(_) | Plan::Local(_) => None,
                };
                slots.push(Ok(self.parked_pane_for_test(session, at, window, cx)));
                continue;
            }
            tab_history::next(saved.history.as_deref(), cx);
            self.pressed = pressed;
            let made = match plan {
                Plan::Entry(e) => {
                    opened.push(e.id.clone());
                    self.entry_pane(&e, window, cx)
                }
                Plan::Local(dir) => self
                    .new_pane(
                        local_command(dir),
                        Identity::Local {
                            shell: shell_name(),
                        },
                        None,
                        window,
                        cx,
                    )
                    .map_err(|e| e.to_string()),
                Plan::Ssh(target) => self
                    .ssh_pane(*target, None, window, cx)
                    .map_err(|e| e.to_string()),
                Plan::Named(target, id) => {
                    opened.push(id.clone());
                    self.ssh_pane(*target, Some(id), window, cx)
                        .map_err(|e| e.to_string())
                }
            };
            self.pressed = false;
            tab_history::next(None, cx);
            match made {
                Ok(p) => slots.push(Ok(p)),
                Err(e) => failed.push(e),
            }
        }
        if !opened.is_empty() {
            for id in &opened {
                crate::app_settings::push_recent(&mut self.recent, id);
            }
            self.save_settings();
        }
        if slots.is_empty() {
            if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
                t.errors = failed.into_iter().map(Some).collect();
            }
            cx.notify();
            return false;
        }
        // The moves themselves: the same panes (views, sessions, Files connections) change tab; nothing reconnects. A
        // source tab left empty is retired, never closed; `self.active` stays on the same tab.
        let mut panes = Vec::with_capacity(slots.len());
        let mut moved = 0;
        for slot in slots {
            match slot {
                Ok(p) => panes.push(p),
                Err(v) => match self.take_pane(v, cx) {
                    Some(p) => {
                        moved += 1;
                        panes.push(p);
                    }
                    // Not reachable: checked above in this same update (the session then stays where it is).
                    None => {
                        debug_assert!(false, "a checked move found no pane");
                        failed.push(tr!("A pane to move was closed meanwhile").to_owned());
                    }
                },
            }
        }
        // Moves may have retired tabs before this one; never this one (a cold tab holds no pane), so the panes taken
        // above always land.
        let Some(i) = self.tab_index(uid) else {
            debug_assert!(false, "the cold tab went away during its own connect");
            return false;
        };
        if panes.is_empty() {
            debug_assert!(false, "nothing made and nothing moved");
            return false;
        }
        if !failed.is_empty() {
            self.banner = Some(tr!(
                "{n} of the tab's panes couldn't start: {why}",
                n = failed.len(),
                why = failed.join("; ")
            ));
        }
        let focused = saved.focused.min(panes.len() - 1);
        let focus = panes[focused].view.focus_handle(cx);
        let mut term = TermTab::new(uid, panes, focused, layout_from_saved(saved.layout));
        // Opened with shared input: Ready (the strip and Start; nothing is mirrored, nothing focused) only from that
        // act, its queue run or the card's own button, and only when every pane started (§3a step 7).
        if crate::open_split::ready_after_connect(
            ready_flag,
            own_run,
            ready_asked,
            term.panes.len(),
            failed.len(),
        ) {
            term.broadcast = Broadcast::Ready;
        }
        self.tabs[i] = Tab::Terminal(term);
        if moved > 0 {
            // A moved pane hears from its new tab: not a member (its old tab's multi-input may have been on).
            self.sync_member_flags(i, cx);
        }
        // Added to what the info line already says: one queue step can connect several tabs (Fable MTH S3).
        if let Some(text) = crate::open_split::moved_text(moved, &refused) {
            self.info = Some(match self.info.take() {
                Some(before) => format!("{before} {text}"), // l10n: not-ui two sentences
                None => text,
            });
        }
        // The keyboard follows only if it was on this tab's card (or the user asked for this tab): a queued
        // conversion in the background never moves it (R1 Q9).
        if cold::keyboard_follows(trigger, self.is_shown(i), had_focus) {
            window.focus(&focus, cx);
            let strip = self.strip_of(i);
            if self.dock_visible(strip, cx) {
                self.ensure_files(strip, cx);
            }
        }
        if !self.tabs.iter().any(|t| matches!(t, Tab::Cold(_))) {
            self.wsp.bar = false;
        }
        self.tabs_changed(cx);
        cx.notify();
        true
    }

    /// The queue connects cold remote-desktop tab `uid` (session `e`): its RDP tab takes the cold tab's place, in the
    /// background. The credential's keychain record is read off the UI thread first, as for every open (BUG-019);
    /// the cold tab stays until that is done. Returns whether it started.
    fn queue_desktop(
        &mut self,
        uid: u64,
        e: Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let jumps = self.jump_sessions(e.jump.as_deref());
        let unread = crate::vault_io::uncached_for(&e, &jumps);
        if unread.is_empty() {
            return self.desktop_into_cold(uid, &e.id, window, cx);
        }
        self.read_credentials_then(e, unread, window, cx, move |ws, e, window, cx| {
            if !ws.desktop_into_cold(uid, &e.id, window, cx) {
                ws.wsp.queue.release(uid);
                // A place freed after the keychain read, outside any pane event: the next tab starts now.
                ws.queue_event(window, cx);
            }
        });
        true
    }

    /// Puts the built-in RDP tab of saved session `id` where cold tab `uid` is, for the queue: the active tab stays
    /// the active tab, and the keyboard moves only if it was on this cold tab's card (BUG-073). Everything is
    /// checked again now, with the session as it is now: the tab may have been closed, connected by hand, or its
    /// session edited (to PROD, to the system client) while the queue or the keychain took their time.
    fn desktop_into_cold(
        &mut self,
        uid: u64,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(i) = self.tab_index(uid) else {
            return false;
        };
        let Some(Tab::Cold(t)) = self.tabs.get(i) else {
            return false;
        };
        if !cold::may_start(
            cold::Trigger::Queue,
            t.starts_at_a_look(),
            self.cold_exclusion(t),
        ) {
            return false;
        }
        let had_focus = t.connect_focus.is_focused(window) || t.body_focus.is_focused(window);
        let Some(e) = self.entry_by_id(id).cloned() else {
            return false;
        };
        // Each in the view of its own protocol (BUG-301).
        let made = if e.kind == Kind::Vnc {
            self.new_vnc_view(&e, window, cx).map(Tab::Vnc)
        } else {
            self.new_rdp_view(&e, window, cx).map(Tab::Rdp)
        };
        let tab = match made {
            Ok(t) => t,
            Err(m) => {
                if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
                    t.errors = vec![Some(m)];
                }
                cx.notify();
                return false;
            }
        };
        crate::app_settings::push_recent(&mut self.recent, &e.id);
        self.save_settings();
        let active = self.is_shown(i);
        // Hidden desktop tabs draw nothing and ask their server to stop sending (RDP_EMBED_R1 Q4, P-10).
        let (focus, key) = match &tab {
            Tab::Vnc(v) => {
                // A VNC view starts hidden and dials when it is first shown, PROD aside.
                v.update(cx, |v, cx| v.set_visible(active, window, cx));
                (v.focus_handle(cx), v.entity_id().as_u64())
            }
            Tab::Rdp(v) => {
                if !active {
                    v.update(cx, |v, cx| v.set_visible(false, window, cx));
                }
                (v.focus_handle(cx), v.entity_id().as_u64())
            }
            _ => return false,
        };
        self.groups.rekey(uid, key);
        self.forget_tab(uid);
        self.tabs[i] = tab;
        // The tab keeps its place in the most-recently-used order under its new key.
        for k in self.tab_mru.iter_mut().filter(|k| **k == uid) {
            *k = key;
        }
        if cold::keyboard_follows(cold::Trigger::Queue, active, had_focus) {
            window.focus(&focus, cx);
        }
        if !self.tabs.iter().any(|t| matches!(t, Tab::Cold(_))) {
            self.wsp.bar = false;
        }
        self.tabs_changed(cx);
        cx.notify();
        true
    }

    /// "Remove from tab" on a missing session's pane: the open tab only; the saved workspace is unchanged (R1 Q5).
    fn remove_cold_pane(
        &mut self,
        key: u64,
        pane: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.tab_index(key) else { return };
        let empty = match self.tabs.get_mut(i) {
            Some(Tab::Cold(t)) if pane < t.saved.panes.len() => {
                let gone = t.saved.panes.remove(pane);
                // A removed session no longer moves here.
                if let Some(id) = gone.session {
                    t.moves.remove(&id);
                }
                t.errors = vec![None; t.saved.panes.len()];
                *t.ask = Default::default();
                t.saved.focused = t.saved.focused.min(t.saved.panes.len().saturating_sub(1));
                t.saved.panes.is_empty()
            }
            _ => return,
        };
        if empty {
            self.close_now(vec![i], window, cx);
            return;
        }
        let saved = match self.tabs.get(i) {
            Some(Tab::Cold(t)) => t.saved.clone(),
            _ => return,
        };
        let fresh = self.new_cold(saved, cx);
        if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
            t.icon = fresh.icon;
            t.local_only = fresh.local_only;
            t.prod = fresh.prod;
        }
        self.refocus_active(window, cx);
        self.tabs_changed(cx);
        cx.notify();
    }

    // ---------------------------------------------------------------- open many (SESS-102)

    /// Whether `id` is in a multi-selection of the tree, and how many rows that selection has.
    pub(super) fn selection_size_with(&self, id: &str) -> Option<usize> {
        let n = self.tree.sel.len();
        (n > 1 && self.sel_holds_session(id)).then_some(n)
    }

    /// Whether the tree's selection holds saved session `id` on any of its rows: its folder row, its Favorites copy
    /// or its Local copy (issue #361).
    pub(super) fn sel_holds_session(&self, id: &str) -> bool {
        use crate::session_tree::Key;
        let id = id.to_string();
        [
            Key::Session(id.clone()),
            Key::Favorite(id.clone()),
            Key::LocalSaved(id),
        ]
        .iter()
        .any(|k| self.tree.sel.contains(k))
    }

    /// The one bulk-open path: de-duplicated, capped at 50 (said when it cuts), asks above ten (R1 S4).
    pub(super) fn request_open_many(
        &mut self,
        ids: Vec<String>,
        from: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut seen = std::collections::HashSet::new();
        let ids: Vec<String> = ids
            .into_iter()
            .filter(|id| seen.insert(id.clone()))
            .collect();
        let total = ids.len();
        if total == 0 {
            return;
        }
        let (n, ask) = cold::open_many_plan(total, sidebar_tree::OPEN_ALL_MAX);
        let all = ids.clone();
        let ids: Vec<String> = ids.into_iter().take(n).collect();
        // One question for all of them, before anything connects (SESS-002).
        let offers = match self.open_many_cold {
            true => Vec::new(),
            false => self.offers_to_list(&ids),
        };
        if !ask && offers.is_empty() {
            self.open_many(&ids, window, cx);
            return;
        }
        // The logins' records say who signs in and which hosts they are for: the question is asked anew with them, unless it
        // was answered or another one took its place.
        let (again, place) = ((ids.clone(), offers.clone()), from.clone());
        self.read_offered(offers.iter(), window, cx, move |ws, window, cx| {
            let same = matches!(
                ws.tree.confirm.as_ref().map(|c| &c.action),
                Some(sidebar_tree::ConfirmAction::OpenWithLogin(ids, offers))
                    if (ids, offers) == (&again.0, &again.1)
            );
            // With nothing left to ask, asking anew would open them: the question stays, and the vault refuses.
            if same && !ws.offers_to_list(&again.0).is_empty() {
                ws.request_open_many(all, place, window, cx);
            }
        });
        let prod = ids
            .iter()
            .filter(|id| self.session_is_prod(Some(id)))
            .count();
        let desktops = ids
            .iter()
            .filter(|id| {
                self.entry_by_id(id)
                    .is_some_and(|e| matches!(e.kind, Kind::Rdp | Kind::Vnc))
            })
            .count();
        let webs = ids
            .iter()
            .filter(|id| self.entry_by_id(id).is_some_and(|e| e.kind == Kind::Web))
            .count();
        let files = ids
            .iter()
            .filter(|id| self.entry_by_id(id).is_some_and(|e| e.kind.files_only()))
            .count();
        let ssh_files = (ids.iter())
            .filter_map(|id| self.entry_by_id(id))
            .filter(|e| e.kind == Kind::Ssh && e.opens_files())
            .count();
        // Built inside the sheet's closure: the PROD line is safety text (a draft shows with its original).
        let cold_mode = self.open_many_cold;
        let logins = folder_login::Logins::default();
        let lines = || {
            let mut lines = cold::open_many_lines(n, prod, cold_mode, (total > n).then_some(total));
            if desktops > 0 {
                lines.push(trn!(
                    n = desktops,
                    one = "{n} is a remote desktop (a helper or the system client each).",
                    other = "{n} are a remote desktop (a helper or the system client each)."
                ));
            }
            if webs > 0 {
                lines.push(trn!(
                    n = webs,
                    one = "{n} is a web session: it gets a tab that waits for Load page (a PROD one is skipped).",
                    other =
                        "{n} are web sessions: each gets a tab that waits for Load page (PROD ones are skipped)."
                ));
            }
            if files > 0 {
                lines.push(trn!(
                    n = files,
                    one = "{n} is an FTP or S3 session: it gets a tab that waits for Connect.",
                    other = "{n} are FTP or S3 sessions: each gets a tab that waits for Connect."
                ));
            }
            if ssh_files > 0 {
                lines.push(files_only_line(ssh_files));
            }
            lines.push(from.clone());
            if !offers.is_empty() {
                lines.push(
                    tr!(safety, "These sessions can sign in with what their folder has. Allow it for the hosts in this list? Without it their tabs wait until you press Connect.").to_owned(),
                );
                lines.extend(
                    (self.store.iter()).flat_map(|s| folder_login::list_lines(s, &offers, &logins)),
                );
            }
            lines
        };
        let use_it = !offers.is_empty();
        // As `ask_modal`: the text needs the sessions, which are free again after it.
        let m = myxterm_l10n::modal(|| sidebar_tree::Confirm {
            title: trn!(
                safety,
                n = n,
                one = "Open {n} session?",
                other = "Open {n} sessions?"
            ),
            lines: lines(),
            prod,
            button: if use_it {
                tr!(button, "Use it and open {n}", n = n)
            } else {
                tr!(button, "Open {n}", n = n)
            },
            alt: use_it.then(|| tr!(button, "Open without it").to_owned()),
            action: if use_it {
                sidebar_tree::ConfirmAction::OpenWithLogin(ids.clone(), offers.clone())
            } else {
                sidebar_tree::ConfirmAction::OpenAll(ids.clone())
            },
            at: sidebar_tree::Stop::Cancel,
        });
        let original = m.original.map(|o| (Some(o.title), o.lines));
        self.ask_with_original(m.text, original, window, cx);
    }

    /// Opens sessions as tabs at once (layout first): one settings write, one activation. Already open ones are
    /// counted, not focused one by one. Then, unless "Open … without connecting" is on, the eligible tabs connect
    /// through the queue; PROD and the others wait for their own Connect (R1 S3/Q4).
    pub(super) fn open_many(
        &mut self,
        ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.web.disarm();
        // Web sessions get web tabs that wait for their own Load page (PROTO-008, tab review W13): they leave the
        // terminal path here.
        let (web, rest): (Vec<String>, Vec<String>) = ids
            .iter()
            .cloned()
            .partition(|id| self.entry_by_id(id).is_some_and(|e| e.kind == Kind::Web));
        if !web.is_empty() {
            let entries: Vec<Entry> = web
                .iter()
                .filter_map(|id| self.entry_by_id(id).cloned())
                .collect();
            for e in &entries {
                crate::app_settings::push_recent(&mut self.recent, &e.id);
            }
            self.save_settings();
            self.open_web_many(&entries, window, cx);
            if rest.is_empty() {
                cx.notify();
                return;
            }
        }
        // Files-only sessions get Commander tabs that wait for their own Connect (PROTO-006).
        let (files, rest): (Vec<String>, Vec<String>) = rest
            .into_iter()
            .partition(|id| self.entry_by_id(id).is_some_and(|e| e.kind.files_only()));
        if !files.is_empty() {
            let entries: Vec<Entry> = files
                .iter()
                .filter_map(|id| self.entry_by_id(id).cloned())
                .collect();
            for e in &entries {
                crate::app_settings::push_recent(&mut self.recent, &e.id);
            }
            self.save_settings();
            self.open_files_sessions(&entries, window, cx);
            if rest.is_empty() {
                cx.notify();
                return;
            }
        }
        let ids = &rest[..];
        // A tab of one of these sessions that is there but not connected is not "already open": it connects with the
        // others (BUG-079).
        let split = cold::open_many_split(ids.iter().map(String::as_str), |id| {
            self.already_open(id, cx)
        });
        let already = split.live;
        // A tab of one of these sessions that ended (refused, sign-in cancelled, disconnected) connects again in
        // place, like its own Reconnect (BUG-085); PROD stays as it is. Through the queue, like the others: a password
        // that expired isn't tried on each.
        let mut retried = cold::Retried::default();
        let mut startup = 0;
        if !self.open_many_cold {
            for (key, id) in &split.ended {
                let found = self.ended_panes(*key, id, cx);
                retried.started += found.views.len();
                retried.prod += found.prod;
                startup += found.startup;
                if !found.views.is_empty() {
                    self.wsp.ended.entry(*key).or_default().push(id.clone());
                    self.wsp.queue.push([*key]);
                }
            }
            self.queue_run(window, cx);
        }
        let mut tabs = Vec::new();
        for id in &split.new {
            let Some(e) = self.entry_by_id(id) else {
                continue;
            };
            tabs.push(SavedTab {
                panes: vec![SavedPane::session(&e.id, &e.name, e.environment.as_deref())],
                ..SavedTab::default()
            });
        }
        let connect = !self.open_many_cold;
        if tabs.is_empty() && connect && !split.cold.is_empty() {
            self.enqueue_eligible(&split.cold, true, window, cx);
        }
        if tabs.is_empty() {
            let notes = cold::with_startup(cold::open_many_notes(already, retried, 0), startup);
            if !notes.is_empty() {
                self.info = Some(notes);
                cx.notify();
            }
            return;
        }
        for t in &tabs {
            if let Some(id) = t.panes[0].session.as_deref() {
                crate::app_settings::push_recent(&mut self.recent, id);
            }
        }
        self.save_settings();
        let w = SavedWorkspace {
            tabs,
            ..SavedWorkspace::default()
        };
        // Here the bulk-open setting decides (local shells among them start when shown). The new tabs and the
        // waiting ones of the same sessions go through the queue together.
        let keys = self.add_cold_tabs(&w, true, false, window, cx);
        if connect {
            let all: Vec<u64> = keys.iter().chain(&split.cold).copied().collect();
            self.enqueue_eligible(&all, true, window, cx);
        }
        let prod = keys
            .iter()
            .filter(|k| {
                matches!(self.tab_index(**k).and_then(|i| self.tabs.get(i)),
                    Some(Tab::Cold(t)) if t.prod)
            })
            .count();
        let prod = if self.open_many_cold { 0 } else { prod };
        let notes = cold::with_startup(cold::open_many_notes(already, retried, prod), startup);
        if !notes.is_empty() {
            self.info = Some(notes);
        }
        cx.notify();
    }

    /// "Open {n} in split" / "Open {n} with shared input" (MULTI_HOST_SPLIT.md §3a): the selection `ids` (tree
    /// order) as one split tab; remote desktops in their own tabs. Fewer than two terminal sessions open as "Open
    /// selected"; more than a tab holds open nothing. "With shared input", or sessions already open elsewhere (each
    /// gets a second connection here), ask first.
    pub(super) fn request_open_split(
        &mut self,
        ids: Vec<String>,
        shared: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::open_split::{self as os, What};
        let plan = os::plan(&ids, |id| match self.entry_by_id(id) {
            None => What::Missing,
            Some(e) if matches!(e.kind, Kind::Rdp | Kind::Vnc) => What::Desktop,
            // SFTP-110: a tab of its own, like a remote desktop.
            Some(e) if e.kind == Kind::Ssh && e.opens_files() => What::Desktop,
            Some(_) => What::Terminal,
        });
        let (terminals, desktops, missing) = match plan {
            os::Plan::Separate(ids) => {
                self.request_open_many(ids, tr!("From the selection.").to_owned(), window, cx);
                return;
            }
            os::Plan::TooMany(k) => {
                self.banner = Some(os::too_many(k));
                cx.notify();
                return;
            }
            os::Plan::Split {
                terminals,
                desktops,
                missing,
            } => (terminals, desktops, missing),
        };
        // Open in other tabs (§3a step 8): a connected pane can move here; one only in a tab waiting for Connect, or
        // ended, gets a second connection either way.
        let mut already = os::Already::default();
        for id in &terminals {
            match self.movable_pane(id, cx) {
                Some(Ok(_)) => already.movable += 1,
                Some(Err(_)) => already.not_connected += 1,
                None => {}
            }
        }
        if !shared && already == os::Already::default() {
            self.open_split_now(&terminals, &desktops, false, false, window, cx);
            return;
        }
        let hosts: Vec<os::Host> = terminals
            .iter()
            .filter_map(|id| self.entry_by_id(id))
            .map(|e| self.guarded(e))
            .map(|e| os::Host {
                name: e.name.clone(),
                tag: e.environment.as_deref().map(crate::workspace::env_label),
                prod: e.is_prod(),
                // The login happens in the terminal: Telnet, serial, Mosh and system OpenSSH (Fable MI-B M1).
                typed_login: match e.kind {
                    Kind::Ssh => e.ssh.engine() == myxterm_sessions::Engine::System,
                    Kind::Local | Kind::Rdp | Kind::Vnc | Kind::Ftp | Kind::S3 => false,
                    Kind::Serial | Kind::Telnet | Kind::Rlogin | Kind::Mosh | Kind::Web => true,
                },
            })
            .collect();
        let files = (desktops.iter())
            .filter_map(|id| self.entry_by_id(id))
            .filter(|e| e.kind == Kind::Ssh)
            .count();
        self.ask_modal(
            || {
                let mut s = os::sheet(shared, &hosts, desktops.len() - files, missing, already);
                if files > 0 {
                    s.lines.push(files_only_line(files));
                }
                sidebar_tree::Confirm {
                    title: s.title,
                    lines: s.lines,
                    prod: s.prod,
                    button: s.button,
                    action: sidebar_tree::ConfirmAction::OpenSplit {
                        terminals: terminals.clone(),
                        desktops: desktops.clone(),
                        shared,
                        move_open: s.alt.is_some(),
                    },
                    alt: s.alt,
                    // "Move them here" is the default only without PROD in the set; otherwise Cancel (§3a step 8).
                    at: if s.move_default {
                        sidebar_tree::Stop::Confirm
                    } else {
                        sidebar_tree::Stop::Cancel
                    },
                }
            },
            window,
            cx,
        );
    }

    /// Opens `terminals` as one cold split tab (shown; it connects by the bulk-open rules: a tab with a PROD pane
    /// waits for its own Connect) and `desktops` in their own tabs first. `shared`: multi-input Ready on connect.
    /// `move_open` ("Move them here", §3a step 8): a session open in a connected pane elsewhere moves that pane into
    /// the tab when it connects (checked again then, [`Self::connect_cold`]); when every one of them can move now,
    /// nothing has to connect, so they move at once, as part of this act.
    pub(super) fn open_split_now(
        &mut self,
        terminals: &[String],
        desktops: &[String],
        shared: bool,
        move_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !desktops.is_empty() {
            self.open_many(desktops, window, cx);
        }
        let panes: Vec<SavedPane> = terminals
            .iter()
            .filter_map(|id| self.entry_by_id(id))
            .map(|e| SavedPane::session(&e.id, &e.name, e.environment.as_deref()))
            .collect();
        if panes.len() < 2 {
            return;
        }
        for p in &panes {
            if let Some(id) = p.session.as_deref() {
                crate::app_settings::push_recent(&mut self.recent, id);
            }
        }
        self.save_settings();
        let mut cold = self.new_cold(
            SavedTab {
                layout: crate::open_split::layout(panes.len()),
                panes,
                ..SavedTab::default()
            },
            cx,
        );
        // Marked before it is shown: a tab of local shells starts the moment it is looked at.
        cold.ready_on_connect = shared;
        if move_open {
            cold.moves = terminals
                .iter()
                .filter_map(|id| Some((id.clone(), self.movable_pane(id, cx)?)))
                .collect();
        }
        // Every pane can move now (nothing would connect): the sheet's own act moves them, now.
        let all_move = move_open
            && cold.saved.panes.iter().all(|p| {
                p.session
                    .as_deref()
                    .and_then(|id| cold.moves.get(id))
                    .is_some_and(|m| matches!(m, Ok(v) if self.move_check(*v, false, cx).is_ok()))
            });
        let key = cold.uid;
        // Cold tabs open in the main window (issue #342).
        let at = self.push_tab(MAIN_STRIP, Tab::Cold(cold));
        self.wsp.bar = true;
        self.activate(at, window, cx);
        if all_move {
            if let Some(i) = self.tab_index(key)
                && let Some(Tab::Cold(t)) = self.tabs.get_mut(i)
            {
                // The sheet's "with shared input" is this act: Ready as from the card's own button.
                t.ready_asked = shared;
                self.connect_cold(i, Why::Asked, window, cx);
            }
            if let Some(Tab::Cold(t)) = self.tab_index(key).and_then(|i| self.tabs.get_mut(i)) {
                t.ready_asked = false;
            }
        } else if !self.open_many_cold {
            if let Some(Tab::Cold(t)) = self.tab_index(key).and_then(|i| self.tabs.get_mut(i)) {
                t.ready_queued = shared;
            }
            self.enqueue_eligible(&[key], true, window, cx);
        }
        cx.notify();
    }

    /// Tests: a pane of saved session `session` on `at`, else a local shell's, whose stream never starts
    /// ([`PARKED_PANES`]).
    #[cfg(test)]
    fn parked_pane_for_test(
        &mut self,
        session: Option<String>,
        at: Option<SshTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Pane {
        let spec = myxterm_terminal::StreamSpec {
            connecting: None,
            connect: Box::new(|| {
                loop {
                    std::thread::park();
                }
            }),
        };
        let identity = at.map_or_else(|| Identity::Local { shell: "sh".into() }, Identity::Ssh);
        let view = TerminalView::open_stream(spec, identity, cx).expect("view");
        self.wire_pane(view, session, window, cx)
    }

    // ---------------------------------------------------------------- workspaces

    pub(super) fn palette_workspaces(&self) -> Vec<crate::palette::WorkspaceRow> {
        let Some(w) = self.wsp.saved.as_ref() else {
            // Not loaded yet: the palette doesn't read files while typing; the page or a save loads them.
            return Vec::new();
        };
        w.workspaces()
            .iter()
            .map(|x| crate::palette::WorkspaceRow {
                id: x.id.clone(),
                name: x.name.clone(),
                template: false,
            })
            .chain(w.templates().iter().map(|x| crate::palette::WorkspaceRow {
                id: x.id.clone(),
                name: x.name.clone(),
                template: true,
            }))
            .collect()
    }

    /// A palette row for a workspace / template: icon, label, detail, environment.
    pub(super) fn palette_workspace_row(
        &self,
        id: &str,
        template: bool,
    ) -> Option<(&'static str, String, String, Option<String>)> {
        let w = self.wsp.saved.as_ref()?;
        let x = if template { w.template(id) } else { w.get(id) }?;
        let prod = self.workspace_prod(x);
        let label = if template {
            tr!("New from template: {name}", name = x.name)
        } else {
            tr!("Open workspace: {name}", name = x.name)
        };
        let detail = tabs_n(x.tabs.len());
        Some((
            "grid",
            label,
            detail,
            (prod > 0).then(|| "prod".to_string()),
        ))
    }

    /// Tabs of `w` with a PROD pane.
    fn workspace_prod(&self, w: &SavedWorkspace) -> usize {
        w.tabs
            .iter()
            .filter(|t| t.panes.iter().any(|p| self.pane_prod(p)))
            .count()
    }

    /// Opens saved workspace `id`: its tabs come after the open ones, cold (R1 S1).
    pub(super) fn open_saved_workspace(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let w = match self.saved_workspaces() {
            Ok(ws) => ws.get(id).cloned(),
            Err(e) => {
                self.banner = Some(e);
                cx.notify();
                return;
            }
        };
        let Some(w) = w else { return };
        self.wsp.current = Some(w.id.clone());
        let n = self
            .add_cold_tabs(&w, true, self.connect_restored, window, cx)
            .len();
        self.info = Some(trn!(
            n = n,
            one = "Opened \u{201c}{name}\u{201d}: {n} tab added, not connected.",
            other = "Opened \u{201c}{name}\u{201d}: {n} tabs added, not connected.",
            name = w.name
        ));
        cx.notify();
    }

    pub(super) fn open_template(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let w = match self.saved_workspaces() {
            Ok(ws) => ws.template(id).cloned(),
            Err(e) => {
                self.banner = Some(e);
                cx.notify();
                return;
            }
        };
        let Some(w) = w else { return };
        // A new, unsaved workspace: Save asks for its name.
        self.wsp.current = None;
        let n = self
            .add_cold_tabs(&w, true, self.connect_restored, window, cx)
            .len();
        self.info = Some(trn!(
            n = n,
            one = "New workspace from \u{201c}{name}\u{201d}: {n} tab added, not connected. Save workspace to keep it.",
            other = "New workspace from \u{201c}{name}\u{201d}: {n} tabs added, not connected. Save workspace to keep it.",
            name = w.name
        ));
        cx.notify();
    }

    /// Opens what the command line named (discussion #464). What can't be told apart or found is said, not guessed.
    pub(super) fn open_asked(
        &mut self,
        r: &crate::cli::Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::cli::Open;
        let mut said: Vec<String> = r
            .incomplete
            .iter()
            .map(|o| tr!("{option} needs a name after it.", option = o))
            .collect();
        let mut ids: Vec<String> = Vec::new();
        for o in &r.open {
            match o {
                Open::Session(name) => match self.asked_session(name) {
                    Ok(e) => ids.push(e.id.clone()),
                    Err(e) => said.push(e),
                },
                Open::Workspace(name) => match self.asked_workspace(name).map(|w| w.id) {
                    Ok(id) => self.open_saved_workspace(&id, window, cx),
                    Err(e) => said.push(e),
                },
                Open::Folder(at) => {
                    said.extend(self.open_asked_folder(at, window, cx).err());
                }
            }
        }
        if !ids.is_empty() {
            self.wsp.by_command = true;
            self.open_many(&ids, window, cx);
            self.wsp.by_command = false;
        }
        if !said.is_empty() {
            self.banner = Some(said.join(" "));
        }
        cx.notify();
    }

    /// The one saved session the command line means by `name`, or what to say.
    fn asked_session(&self, name: &str) -> Result<&Entry, String> {
        match crate::cli::sessions(self.saved_entries(), name)[..] {
            [] if name.starts_with(crate::cli::BY_ID) => {
                Err(tr!("The saved session of this shortcut no longer exists.").into())
            }
            [] => Err(tr!(
                "No saved session is called \u{201c}{name}\u{201d}.",
                name = name
            )),
            [e] => Ok(e),
            [e, ..] => Err(tr!(
                "More than one saved session is called \u{201c}{name}\u{201d}: write its folder too, for example \u{201c}{example}\u{201d}.",
                name = name,
                example = crate::cli::path_of(e)
            )),
        }
    }

    /// The saved workspace called `name` (names are unique, whatever their letter case), or what to say.
    fn asked_workspace(&mut self, name: &str) -> Result<SavedWorkspace, String> {
        self.saved_workspaces()?
            .by_name(name)
            .cloned()
            .ok_or_else(|| {
                tr!(
                    "No saved workspace is called \u{201c}{name}\u{201d}.",
                    name = name
                )
            })
    }

    /// Whether everything in saved tab `t` is in a tab already, connected or not.
    fn tab_is_there(&self, t: &SavedTab, cx: &App) -> bool {
        self.tabs
            .iter()
            .any(|open| matches!(open, Tab::Cold(c) if same_tab(&c.saved, t)))
            || t.panes.iter().all(|p| {
                p.session
                    .as_deref()
                    .is_some_and(|id| self.already_open(id, cx) != cold::AlreadyOpen::No)
            })
    }

    /// What this start is for: the command line's sessions, or the workspace of the start, the last tabs or the pinned
    /// ones.
    pub(super) fn begin(
        &mut self,
        after_restart: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(r) = crate::cli::asked() {
            self.open_asked(r, window, cx);
        } else if !self.demo && !self.after_settings_restart(after_restart, window, cx) {
            if self.open_start_workspace(window, cx) || !self.restore_last {
                self.restore_pinned(window, cx);
            } else {
                self.restore_last_session(window, cx);
            }
        }
    }

    /// Takes what other starts of MyXterm hand over, if this one listens. Called once, when the window is ready.
    pub(super) fn take_handed(&mut self, cx: &mut Context<Self>) {
        use futures::StreamExt as _;
        let Some(inbox) = crate::handover::take() else {
            return;
        };
        let (gate, mut requests) = (inbox.gate, inbox.requests);
        let task = cx.spawn(async move |ws, cx| {
            while let Some(r) = requests.next().await {
                // Counted as done however this ends, also when the window is gone.
                let done = Done(gate.clone());
                let up = ws.update(cx, |ws, cx| {
                    ws.in_main(cx, move |ws, window, cx| {
                        let _done = done;
                        match ws.way_in(app_lock::WayIn::HandedOver, cx) {
                            app_lock::Pass::Go => ws.do_handed(&r, window, cx),
                            _ => ws.lock_later(move |ws, window, cx| ws.do_handed(&r, window, cx)),
                        }
                    });
                });
                if up.is_err() {
                    break;
                }
            }
        });
        self.wsp.handed = Some((inbox.listening, task));
    }

    fn do_handed(
        &mut self,
        r: &myxterm_open_running::Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One bad request costs itself, never the window and its sessions.
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if !r.open.is_empty() {
                self.open_handed(&r.open, window, cx)
            }
            if r.drop_terminal {
                self.drop_toggle(cx)
            }
            if !r.links.is_empty() {
                self.links_in(r.links.clone(), cx)
            }
        }));
        if ok.is_err() {
            eprintln!("myxterm: a request from the command line failed"); // l10n: not-ui stderr log
        }
    }

    /// Another start of MyXterm named these (discussion #464, `handover`). They become tabs that wait for Connect,
    /// after the others: whatever the settings say, nothing connects, no tab comes to the front and no focus moves.
    /// What is open already adds nothing, so a script that repeats itself doesn't fill the window.
    pub(super) fn open_handed(
        &mut self,
        items: &[myxterm_open_running::Item],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use myxterm_open_running::Item;
        const MAX: usize = sidebar_tree::OPEN_ALL_MAX;
        // What other starts may leave waiting in all, or a script that repeats itself could fill the window.
        let waiting = self
            .tabs
            .iter()
            .filter(|t| matches!(t, Tab::Cold(t) if t.handed))
            .count();
        let room = MAX.saturating_sub(waiting);
        let (mut said, mut names) = (Vec::new(), Vec::new());
        let mut tabs: Vec<SavedTab> = Vec::new();
        let mut groups = Vec::new();
        let (mut there, mut left_out) = (0, 0);
        for item in items {
            let asked = match item {
                Item::Session(name) => self.asked_session(name).map(|e| {
                    let pane = SavedPane::session(&e.id, &e.name, e.environment.as_deref());
                    let tab = SavedTab {
                        panes: vec![pane],
                        ..SavedTab::default()
                    };
                    (crate::cli::path_of(e), vec![tab])
                }),
                // Its groups keep their place behind those of the workspaces before it.
                Item::Workspace(name) => self.asked_workspace(name).map(|mut w| {
                    for g in w.tabs.iter_mut().filter_map(|t| t.group.as_mut()) {
                        *g += groups.len();
                    }
                    groups.append(&mut w.groups);
                    (w.name, w.tabs)
                }),
            };
            let (name, asked) = match asked {
                Ok(a) => a,
                Err(e) => {
                    said.push(e);
                    continue;
                }
            };
            let before = tabs.len();
            for t in asked {
                if tabs.iter().any(|o| same_tab(o, &t)) || self.tab_is_there(&t, cx) {
                    there += 1;
                } else if tabs.len() == room {
                    left_out += 1;
                } else {
                    tabs.push(t);
                }
            }
            if tabs.len() > before {
                names.push(name);
            }
        }
        if left_out > 0 {
            said.push(if waiting == 0 {
                trn!(
                    n = MAX,
                    one = "Only the first {n} of {total} open at once.",
                    other = "Only the first {n} of {total} open at once.",
                    total = MAX + left_out
                )
            } else {
                tr!(
                    "Not all tabs from the command line were added: no more than {n} wait at once. Connect or close some of them first.",
                    n = MAX
                )
            });
        }
        let added = tabs.len();
        if added > 0 {
            let at = self.strip_range(MAIN_STRIP).end;
            let w = SavedWorkspace {
                tabs,
                groups,
                ..SavedWorkspace::default()
            };
            // Nobody here asked for them: the bar about waiting tabs, which moves the terminal, stays as it is.
            let bar = self.wsp.bar;
            let keys = self.add_cold_tabs(&w, false, false, window, cx);
            self.wsp.bar = bar;
            for t in self.tabs.iter_mut() {
                if let Tab::Cold(t) = t
                    && keys.contains(&t.uid)
                {
                    t.handed = true;
                }
            }
            if let Some(first) = self.tabs.get(at).map(Tab::key) {
                self.tell_handed(names, added, first, cx);
            }
        } else if there > 0 && said.is_empty() {
            self.push_toast(cold::open_many_notes(there, Default::default(), 0), cx);
        }
        let news = self.say_handed(said, cx);
        if added == 0 && !news {
            return;
        }
        // The one sign outside the window. It is never brought to the front: whoever types somewhere else goes on
        // typing there, and whoever comes back finds the tab they left.
        window.request_attention();
        cx.notify();
    }

    /// One toast about handed tabs, however many requests came while it is shown.
    fn tell_handed(&mut self, names: Vec<String>, tabs: usize, first: u64, cx: &mut Context<Self>) {
        const NAMED: usize = 3;
        let mut told = std::mem::take(&mut self.wsp.told);
        if !self.toasts.iter().any(|t| t.id == told.toast) {
            told = crate::handover::Told {
                first,
                ..Default::default()
            };
        }
        self.toasts.retain(|t| t.id != told.toast);
        told.names.extend(names);
        told.tabs += tabs;
        let mut list = told
            .names
            .iter()
            .take(NAMED)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if told.names.len() > NAMED {
            list.push_str(", \u{2026}");
        }
        let text = trn!(
            n = told.tabs,
            one = "From the command line: {n} tab added, not connected ({names}).",
            other = "From the command line: {n} tabs added, not connected ({names}).",
            names = list
        );
        told.toast = self.push_toast_with(text, Some(toasts::ToastAction::ShowTab(told.first)), cx);
        self.wsp.told = told;
    }

    /// What was wrong with a handed request stays until dismissed, in one toast: a banner would move the terminal in
    /// front. The same text is said once, and it never grows without end. Whether there was anything new.
    fn say_handed(&mut self, said: Vec<String>, cx: &mut Context<Self>) -> bool {
        const LONGEST: usize = 400;
        let mut text = self.lasting_toast().unwrap_or_default().to_owned();
        let mut news = false;
        for s in said.into_iter().filter(|s| !s.is_empty()) {
            if text.contains(&s) {
                continue;
            }
            news = true;
            if text.is_empty() || text.len() + s.len() > LONGEST {
                text = s;
            } else {
                text.push(' ');
                text.push_str(&s);
            }
        }
        if news {
            self.push_lasting_toast(text, cx);
        }
        news
    }

    /// The Hosts page's row of saved workspaces (discussion #464): a click opens one, its tabs wait for Connect.
    /// `None` while there are none, or before they were read (after the first frame).
    pub(super) fn home_workspaces(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        const SHOWN: usize = 8;
        let all = self.wsp.saved.as_ref()?.workspaces();
        if all.is_empty() {
            return None;
        }
        let mut row = div().flex().flex_wrap().gap_2();
        for (i, w) in all.iter().take(SHOWN).enumerate() {
            let id = w.id.clone();
            let tabs = tabs_n(w.tabs.len());
            let prod = self.workspace_prod(w) > 0;
            row = row.child(
                focusable_flat(div().id(("home-ws", i)))
                    .debug_selector(move || format!("home-ws-{i}"))
                    .role(gpui::Role::Button)
                    .aria_label(tr!("Open workspace: {name}", name = w.name))
                    .h(px(32.0))
                    .max_w(px(320.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(size::R_MD))
                    .border_1()
                    .border_color(c(color::BORDER))
                    .bg(c(color::RAISED))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .tooltip(crate::files_panel::tip(w.name.clone(), &[]))
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.open_saved_workspace(&id, window, cx)
                    }))
                    .child(icon("grid", 14.0, color::TEXT_SECONDARY))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c(color::TEXT))
                            .child(w.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(tabs),
                    )
                    .when(prod, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(size::CAPTION))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::PROD_TEXT))
                                .child("PROD"), // l10n: not-ui the PROD plate's word
                        )
                    }),
            );
        }
        let all_label = if all.len() > SHOWN {
            tr!("All {n} workspaces\u{2026}", n = all.len())
        } else {
            tr!("Manage workspaces\u{2026}").to_owned()
        };
        row = row.child(
            Self::button_kind("home-ws-all", "", all_label, ButtonKind::Ghost)
                .on_click(cx.listener(|ws, _, window, cx| ws.open_workspaces_page(window, cx))),
        );
        Some(
            div()
                .px_6()
                .pt_2()
                .flex_none()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_size(px(size::UI_TEXT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(color::TEXT))
                        .child(tr!(ctx = "hosts page group", "Workspaces")),
                )
                .child(row),
        )
    }

    pub(super) fn open_workspaces_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        if let Err(e) = self.saved_workspaces() {
            self.banner = Some(e);
        }
        let i = match self.tabs.iter().position(|t| matches!(t, Tab::Workspaces)) {
            Some(i) => i,
            None => self.push_tab(MAIN_STRIP, Tab::Workspaces),
        };
        self.activate(i, window, cx);
    }

    // ---------------------------------------------------------------- last session

    /// Start: the last session's tabs, cold (only with "Restore last session on start").
    /// Opens the workspace chosen to open at start, if there is one. False: nothing opened.
    pub(super) fn open_start_workspace(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self.wsp.start.clone() else {
            return false;
        };
        // A file that can't be read is said by the workspaces themselves; the choice is kept.
        if !self.saved_workspaces().is_ok_and(|w| w.get(&id).is_some()) {
            return false;
        }
        self.open_saved_workspace(&id, window, cx);
        true
    }

    /// The Workspaces page's "Open at start": one workspace at most.
    pub(super) fn toggle_start_workspace(&mut self, id: &str, cx: &mut Context<Self>) {
        let on = self.wsp.start.as_deref() != Some(id);
        self.wsp.start = on.then(|| id.to_owned());
        self.save_settings();
        cx.notify();
    }

    pub(super) fn restore_last_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_last_with(self.connect_restored, window, cx);
    }

    /// After "Restart now" for a setting: the tabs come back whatever "Restore last session" says, and none of them
    /// connects whatever "connect restored tabs" says. Without that setting their file goes again (R1 S2).
    pub(super) fn restore_cold(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_last_with(false, window, cx);
        if !self.restore_last {
            self.set_restore_last(false);
            self.tabs_changed(cx); // the pinned tabs stay remembered
        }
    }

    fn restore_last_with(&mut self, connect: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.last_path() else { return };
        match wsf::load_last(&path) {
            Ok(Some(w)) => {
                self.wsp.last_written = Some(wsf::last_text(&w));
                self.add_cold_tabs(&w, true, connect, window, cx);
            }
            Ok(None) => {}
            Err(e) => {
                self.banner = Some(tr!(
                    "The last session couldn't be restored ({e}); the file was left untouched.",
                    e = e
                ));
            }
        }
    }

    /// The tabs changed: write the last session a few seconds later (coalesced; nothing while the setting is off).
    pub(super) fn tabs_changed(&mut self, cx: &mut Context<Self>) {
        let not_ours = self.demo || self.wsp.apart || self.lock.start_waits;
        if not_ours || self.wsp.last_task.is_some() {
            return;
        }
        self.wsp.last_task = Some(cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(LAST_WRITE_DELAY).await;
            let _ = ws.update(cx, |ws, cx| {
                ws.wsp.last_task = None;
                ws.write_last_session_now(cx);
            });
        }));
    }

    /// Writes the last session now (skipped when the text is unchanged; an empty window removes the file).
    pub(super) fn write_last_session_now(&mut self, cx: &mut Context<Self>) {
        // "Restart now" for a setting brings the tabs back also without the setting.
        if self.wsp.apart || self.lock.start_waits {
            return;
        }
        let Some(path) = self.last_path() else { return };
        let mut w = self.snapshot(true, cx);
        if !self.restore_last && self.after_restart.is_empty() {
            // Only what the user pinned is kept without the setting.
            keep_pinned(&mut w);
        }
        if w.tabs.is_empty() {
            if self.wsp.last_written.is_some() || path.exists() {
                let _ = wsf::delete_last(&path);
                self.wsp.last_written = None;
            }
            return;
        }
        let text = wsf::last_text(&w);
        if self.wsp.last_written.as_deref() == Some(text.as_str()) {
            return;
        }
        match wsf::save_last(&path, &w) {
            Ok(()) => self.wsp.last_written = Some(text),
            Err(e) => self.banner = Some(tr!("The open tabs couldn't be remembered: {e}", e = e)),
        }
    }

    /// The tabs pinned when MyXterm was last used open at every start (APP-126), also without "Restore last session" and
    /// beside a workspace of its own for the start; not twice when that one has the same tab pinned.
    pub(super) fn restore_pinned(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.last_path() else { return };
        // A file that can't be read is said by `restore_last_session`, where it is about all tabs.
        let Ok(Some(mut w)) = wsf::load_last(&path) else {
            return;
        };
        keep_pinned(&mut w);
        let here: Vec<Vec<SavedPane>> = (self.tabs.iter())
            .filter(|t| self.groups.is_pinned(t.key()))
            .filter_map(|t| Some(self.saved_tab_of(t, true, cx)?.panes))
            .collect();
        w.retain_tabs(|t| !here.contains(&t.panes));
        if !w.tabs.is_empty() {
            self.add_cold_tabs(&w, false, self.connect_restored, window, cx);
        }
    }

    /// Settings → Restore last session. Off deletes the file (the list of hosts goes with it, R1 S2); the pinned tabs
    /// are written into a new one.
    pub(super) fn set_restore_last(&mut self, on: bool) {
        self.restore_last = on;
        if !on {
            self.wsp.last_task = None;
            self.wsp.last_written = None;
            if let Some(p) = self.last_path()
                && let Err(e) = wsf::delete_last(&p)
            {
                self.banner = Some(tr!("The remembered tabs couldn't be deleted: {e}", e = e));
            }
        }
    }

    // ---------------------------------------------------------------- name sheet

    pub(super) fn open_name_sheet(
        &mut self,
        mode: NameMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Issue #342 (Fable R-1): only the main window draws this sheet.
        if self.asked_elsewhere(window) {
            self.in_main(cx, move |ws, window, cx| {
                ws.open_name_sheet(mode, window, cx)
            });
            return;
        }
        self.menu = None;
        self.palette = None;
        let current = self.wsp.current.clone();
        let empty = matches!(mode, NameMode::SaveWorkspace | NameMode::SaveTemplate)
            && self.snapshot(false, cx).tabs.is_empty();
        let ws = match self.saved_workspaces() {
            Ok(ws) => ws,
            Err(e) => {
                self.banner = Some(e);
                cx.notify();
                return;
            }
        };
        if let Some(why) = ws.read_only() {
            self.banner = Some(tr!("Can't save workspaces: {why}.", why = why));
            cx.notify();
            return;
        }
        let default = match &mode {
            NameMode::SaveWorkspace => current
                .as_deref()
                .and_then(|id| ws.get(id))
                .map(|w| w.name.clone())
                .unwrap_or_else(|| {
                    let mut n = ws.workspaces().len() + 1;
                    while ws.by_name(&format!("Workspace {n}")).is_some() {
                        n += 1;
                    }
                    format!("Workspace {n}")
                }),
            NameMode::SaveTemplate => {
                let mut n = ws.templates().len() + 1;
                while ws
                    .templates()
                    .iter()
                    .any(|t| t.name.eq_ignore_ascii_case(&format!("Template {n}")))
                {
                    n += 1;
                }
                format!("Template {n}")
            }
            NameMode::Rename { id, .. } => ws
                .get(id)
                .or_else(|| ws.template(id))
                .map(|w| w.name.clone())
                .unwrap_or_default(),
        };
        if empty {
            self.banner = Some(
                tr!("No session tabs to save: open a session or a local terminal first.")
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let input = cx.new(|cx| {
            TextInput::new(tr!(ctx = "workspace name field", "Name"), &default, cx)
                .bare()
                .first_line_paste()
                .max_len(wsf::MAX_NAME * 4)
        });
        input.update(cx, |i, cx| i.select_whole(cx));
        let sub = cx.subscribe(&input, |ws, _, _: &crate::text_input::InputEvent, cx| {
            if let Some(s) = ws.wsp.sheet.as_mut() {
                s.error = None;
                s.replace = None;
                s.on_replace = false;
            }
            cx.notify();
        });
        let ret = window.focused(cx);
        window.focus(&input.focus_handle(cx), cx);
        self.wsp.sheet = Some(NameSheet {
            mode,
            input,
            error: None,
            replace: None,
            on_replace: false,
            buttons: cx.focus_handle(),
            ret,
            _sub: sub,
        });
        cx.notify();
    }

    fn close_name_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.wsp.sheet.take() {
            match s.ret {
                Some(f) => window.focus(&f, cx),
                None => self.refocus_active(window, cx),
            }
        }
        cx.notify();
    }

    /// Enter in the field, or the primary button.
    fn commit_name_sheet(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.wsp.sheet.as_ref() else {
            return;
        };
        let name = sheet.input.read(cx).text();
        let mode = sheet.mode.clone();
        let pending_replace = sheet.replace.clone();
        let snapshot = self.snapshot(true, cx);
        let ws = match self.saved_workspaces() {
            Ok(ws) => ws,
            Err(e) => {
                self.banner = Some(e);
                return self.close_name_sheet(window, cx);
            }
        };
        let result: Result<String, String> = match &mode {
            NameMode::SaveWorkspace => {
                if let Some((id, _, _)) = pending_replace.filter(|_| replace) {
                    ws.replace(&id, snapshot.clone())
                        .map(|()| id)
                        .map_err(|e| e.to_string())
                } else if let Some(existing) = ws.by_name(name.trim()) {
                    // Second state of the same sheet: "Replace", Cancel first (R1 Q9).
                    let (id, n, tabs) = (
                        existing.id.clone(),
                        existing.name.clone(),
                        existing.tabs.len(),
                    );
                    if let Some(s) = self.wsp.sheet.as_mut() {
                        s.replace = Some((id, n, tabs));
                        s.on_replace = false;
                        let f = s.buttons.clone();
                        window.focus(&f, cx);
                    }
                    cx.notify();
                    return;
                } else {
                    ws.create_from(&name, snapshot.clone())
                        .map_err(|e| e.to_string())
                }
            }
            NameMode::SaveTemplate => ws
                .add_template(&snapshot, &name)
                .map(|(id, left)| {
                    if left > 0 {
                        format!("{id}\n{left}")
                    } else {
                        id
                    }
                })
                .map_err(|e| e.to_string()),
            NameMode::Rename { id, .. } => ws
                .rename(id, &name)
                .map(|()| id.clone())
                .map_err(|e| e.to_string()),
        };
        match result {
            Ok(id) => {
                let n = snapshot.tabs.len();
                self.info = Some(match &mode {
                    NameMode::SaveWorkspace => {
                        let id = id.clone();
                        self.wsp.current = Some(id);
                        let saved = trn!(
                            n = n,
                            one = "Saved workspace \u{201c}{name}\u{201d} ({n} tab).",
                            other = "Saved workspace \u{201c}{name}\u{201d} ({n} tabs).",
                            name = name.trim()
                        );
                        let saved = match self.containers_left_out(cx) {
                            0 => saved,
                            n => {
                                let left = trn!(
                                    n = n,
                                    one = "Not kept: {n} container tab. Open it again from the containers of its host.",
                                    other = "Not kept: {n} container tabs. Open them again from the containers of their host."
                                );
                                format!("{saved} {left}")
                            }
                        };
                        match self.left_out(cx) {
                            0 => saved,
                            n => {
                                let left = trn!(
                                    n = n,
                                    one = "Not kept: {n} unsaved connection with a jump host or key file. Save it as a session to keep it.",
                                    other = "Not kept: {n} unsaved connections with a jump host or key file. Save them as sessions to keep them."
                                );
                                format!("{saved} {left}")
                            }
                        }
                    }
                    NameMode::SaveTemplate => match id.split_once('\n') {
                        Some((_, left)) => trn!(
                            n = left.parse::<usize>().unwrap_or_default(),
                            one = "Saved template \u{201c}{name}\u{201d}. Left out: {n} unsaved host (save it as a session to keep it).",
                            other = "Saved template \u{201c}{name}\u{201d}. Left out: {n} unsaved hosts (save it as a session to keep it).",
                            name = name.trim()
                        ),
                        None => tr!("Saved template \u{201c}{name}\u{201d}.", name = name.trim()),
                    },
                    NameMode::Rename { .. } => {
                        tr!("Renamed to \u{201c}{name}\u{201d}.", name = name.trim())
                    }
                });
                self.close_name_sheet(window, cx);
            }
            Err(e) => {
                if let Some(s) = self.wsp.sheet.as_mut() {
                    s.error = Some(e);
                    s.replace = None;
                    let f = s.input.focus_handle(cx);
                    window.focus(&f, cx);
                }
                cx.notify();
            }
        }
    }

    pub(super) fn name_sheet_box(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let s = self.wsp.sheet.as_ref()?;
        let title = match &s.mode {
            NameMode::SaveWorkspace => tr!("Save workspace"),
            NameMode::SaveTemplate => tr!("Save tabs as template"),
            NameMode::Rename { template: true, .. } => tr!("Rename template"),
            NameMode::Rename { .. } => tr!("Rename workspace"),
        };
        let note = match &s.mode {
            NameMode::SaveWorkspace => {
                let w = self.snapshot(true, cx);
                trn!(
                    n = w.tabs.len(),
                    one = "{n} tab, with splits and tab names. Sessions are saved by reference; no passwords or terminal output.",
                    other = "{n} tabs, with splits and tab names. Sessions are saved by reference; no passwords or terminal output."
                )
            }
            NameMode::SaveTemplate => {
                tr!("Saved sessions and local shells only: no folders, no unsaved hosts. Tab names are kept.").to_owned()
            }
            NameMode::Rename { .. } => String::new(),
        };
        let replace = s.replace.clone();
        let on_replace = s.on_replace;
        let mut body = div().flex().flex_col().gap_2().child(
            div()
                .h(px(30.0))
                .px_2()
                .flex()
                .items_center()
                .rounded(px(size::R_MD))
                .border_1()
                .border_color(c(if s.error.is_some() {
                    color::ERROR
                } else {
                    color::ACCENT
                }))
                .bg(c(crate::text_input::field_fill(theme::theme())))
                .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                    match ev.keystroke.key.as_str() {
                        "enter" => ws.commit_name_sheet(false, window, cx),
                        "escape" => ws.close_name_sheet(window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .child(s.input.clone()),
        );
        if let Some(e) = &s.error {
            body = body.child(
                div()
                    .text_color(c(color::ERROR))
                    .child(page_text(NAME_SHEET, e.clone())),
            );
        }
        if !note.is_empty() {
            body = body.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(page_text(NAME_SHEET, note)),
            );
        }
        let buttons = match &replace {
            Some((_, name, tabs)) => {
                let now = self.snapshot(true, cx).tabs.len();
                body = body.child(div().text_color(c(color::TEXT)).child(page_text(
                    NAME_SHEET,
                    trn!(
                        n = *tabs,
                        one =
                            "\u{201c}{name}\u{201d} exists: replace its {n} tab with these {now}?",
                        other =
                            "\u{201c}{name}\u{201d} exists: replace its {n} tabs with these {now}?",
                        name = name,
                        now = now
                    ),
                )));
                div()
                    .track_focus(&s.buttons)
                    .key_context(crate::keybinds::CARD_KEYS)
                    .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                        match ev.keystroke.key.as_str() {
                            "tab" | "left" | "right" => {
                                if let Some(s) = ws.wsp.sheet.as_mut() {
                                    // Not on a button that was clicked.
                                    window.focus(&s.buttons, cx);
                                    s.on_replace = !s.on_replace;
                                }
                                cx.notify();
                            }
                            "enter" | "space" => {
                                let yes = ws.wsp.sheet.as_ref().is_some_and(|s| s.on_replace);
                                if yes {
                                    ws.commit_name_sheet(true, window, cx);
                                } else {
                                    ws.close_name_sheet(window, cx);
                                }
                            }
                            "escape" => ws.close_name_sheet(window, cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Self::button_kind(
                            "ws-cancel",
                            "",
                            tr!(button, ctx = "replace workspace", "Cancel"),
                            ButtonKind::Secondary,
                        )
                        .when(!on_replace, |d| d.shadow(theme::focus_ring()))
                        .on_click(cx.listener(|ws, _, window, cx| ws.close_name_sheet(window, cx))),
                    )
                    .child(
                        Self::button_kind(
                            "ws-replace",
                            "",
                            tr!(button, "Replace \u{201c}{name}\u{201d}", name = name),
                            ButtonKind::Danger,
                        )
                        .when(on_replace, |d| d.shadow(theme::focus_ring()))
                        .on_click(
                            cx.listener(|ws, _, window, cx| ws.commit_name_sheet(true, window, cx)),
                        ),
                    )
            }
            None => div()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    Self::button_kind("ws-cancel", "", cancel_label(), ButtonKind::Secondary)
                        .on_click(cx.listener(|ws, _, window, cx| ws.close_name_sheet(window, cx))),
                )
                .child(
                    Self::button_kind(
                        "ws-save",
                        "",
                        if matches!(s.mode, NameMode::Rename { .. }) {
                            rename_label()
                        } else {
                            tr!(ctx = "workspace sheet", "Save")
                        },
                        ButtonKind::Primary,
                    )
                    .on_click(
                        cx.listener(|ws, _, window, cx| ws.commit_name_sheet(false, window, cx)),
                    ),
                ),
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::scrim())
                .occlude()
                .child(
                    div()
                        .w(px(460.0))
                        .max_w(gpui::relative(0.92))
                        .p_4()
                        .bg(c(color::SURFACE))
                        .border_1()
                        .border_color(c(color::SEPARATOR_STRONG))
                        .rounded(px(size::R_XL))
                        .shadow(theme::elevation(3))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::TEXT))
                                .child(select_text(NAME_SHEET, 0, title)),
                        )
                        .child(body)
                        .child(buttons)
                        .child(
                            div()
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(if replace.is_some() {
                                    tr!("tab to Replace, then \u{21a9} \u{b7} esc cancels")
                                } else {
                                    tr!("\u{21a9} saves \u{b7} esc cancels")
                                }),
                        ),
                ),
        )
    }

    // ---------------------------------------------------------------- restore bar

    /// One bar per restore or bulk open (R1 Q3): what isn't connected, what can connect in bulk, what stays manual.
    pub(super) fn restore_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        // A paused queue always shows its Resume / Cancel the rest, even after the bar was closed (RC2 S12.07).
        if !self.wsp.bar && self.wsp.queue.paused().is_none() {
            return None;
        }
        let s = self.cold_summary(cx);
        let waiting = self.wsp.queue.waiting();
        // Dropped tabs wait in the queue too ("Reconnect all dropped tabs"), with no cold tab at all.
        let left = s.cold.max(waiting);
        if !cold::bar_shown(self.wsp.bar, self.wsp.queue.paused().is_some(), left) {
            return None;
        }
        let paused = self.wsp.queue.paused().map(str::to_string);
        let text = match &paused {
            Some(p) => p.clone(),
            None if waiting > 0 => tr!(
                "Connecting {max} at a time \u{b7} {waiting} waiting",
                max = cold::MAX_CONCURRENT,
                waiting = waiting
            ),
            None => cold::bar_text(s.cold, &s.excluded),
        };
        let eligible = s.eligible.len();
        let mut bar = div()
            .h(px(30.0))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(size::UI_SECONDARY))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .bg(c(color::SURFACE))
            .text_color(c(color::TEXT))
            .child(icon("plug", 14.0, color::TEXT_SECONDARY))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(page_text(RESTORE_BAR, text)),
            );
        if paused.is_some() {
            bar = bar
                .child(
                    Self::button_kind("cold-resume", "", tr!("Resume"), ButtonKind::Secondary)
                        .debug_selector(|| "cold-resume".into())
                        .h(px(22.0))
                        .on_click(cx.listener(|ws, _, window, cx| ws.queue_resume(window, cx))),
                )
                .child(
                    Self::button_kind("cold-cancel", "", cancel_the_rest(), ButtonKind::Ghost)
                        .h(px(22.0))
                        .on_click(cx.listener(|ws, _, _, cx| ws.queue_cancel(cx))),
                );
        } else if waiting > 0 {
            bar = bar.child(
                Self::button_kind("cold-cancel", "", cancel_the_rest(), ButtonKind::Ghost)
                    .h(px(22.0))
                    .on_click(cx.listener(|ws, _, _, cx| ws.queue_cancel(cx))),
            );
        } else if eligible > 0 {
            bar = bar.child(
                Self::button_kind(
                    "cold-connect-all",
                    "",
                    tr!("Connect {eligible} eligible", eligible = eligible),
                    ButtonKind::Secondary,
                )
                .h(px(22.0))
                .on_click(cx.listener(|ws, _, window, cx| ws.connect_all_eligible(window, cx))),
            );
        }
        Some(
            bar.child(
                focusable_flat(div().id("cold-bar-close"))
                    .size(px(22.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .tooltip(crate::files_panel::tip(tr!("Dismiss"), &[]))
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.wsp.bar = false;
                        ws.refocus_active(window, cx);
                        cx.notify();
                    }))
                    .child(icon("close", 12.0, color::TEXT_TERTIARY)),
            ),
        )
    }

    // ---------------------------------------------------------------- cold card

    /// Tab or Shift+Tab on cold tab `key`'s card: focus moves between the card and its Connect button and never
    /// leaves the card (RC2 S7.06). Enter then presses Connect only where Connect has the focus ring.
    fn cold_card_tab(&mut self, key: u64, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Tab::Cold(t)) = self.tab_index(key).and_then(|i| self.tabs.get(i)) {
            if let Some(q) = &t.ask.folder {
                let to = q.next(back, window).unwrap_or_else(|| t.body_focus.clone());
                window.focus(&to, cx);
                self.tab_nav = true;
                return cx.notify();
            }
            let name = t.ask.who.as_ref().map(|q| q.focus.clone());
            let at = if name.as_ref().is_some_and(|f| f.is_focused(window)) {
                cold::CardFocus::Name
            } else if t.connect_focus.is_focused(window) {
                cold::CardFocus::Connect
            } else if t.ready_on_connect && t.ready_focus.is_focused(window) {
                cold::CardFocus::Ready
            } else {
                cold::CardFocus::Body
            };
            // With "Connect, shared input ready" the ring goes card, Connect, that button, card (Shift+Tab back).
            let target = match cold::card_ring(at, name.is_some(), t.ready_on_connect, back) {
                cold::CardFocus::Connect => t.connect_focus.clone(),
                cold::CardFocus::Ready => t.ready_focus.clone(),
                cold::CardFocus::Name => name.unwrap_or_else(|| t.body_focus.clone()),
                cold::CardFocus::Body => t.body_focus.clone(),
            };
            window.focus(&target, cx);
            // Keyboard navigation: the focus ring shows (R3 C5).
            self.tab_nav = true;
            cx.notify();
        }
    }

    /// The content of a cold tab: what it will connect to, pane by pane, and its Connect button. Keys are dropped
    /// here, never kept for the session (R1 M8).
    pub(super) fn cold_card(
        &self,
        t: &ColdTab,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let key = t.uid;
        let prod = t.prod;
        let excl = self.cold_exclusion(t);
        let missing = excl == Some(Exclusion::Missing);
        let queued = self.wsp.queue.position(key);
        let connect_on = t.connect_focus.is_focused(window);
        // Two tabs that aren't connected can be on screen side by side: each has its own texts.
        let texts = gpui::SharedString::from(format!("cold-{key}"));
        let mut panes = div().flex().flex_col().gap_2();
        for (j, p) in t.saved.panes.iter().enumerate() {
            let entry = p.session.as_deref().and_then(|id| self.saved_entry(id));
            let (what, how) = match (p.kind, entry) {
                (PaneKind::Session, Some(e)) => (e.name.clone(), e.label()),
                (PaneKind::Session, None) => (
                    self.saved_pane_title(p),
                    tr!(ctx = "cold tab pane", "missing").to_string(),
                ),
                (PaneKind::Local, _) => (
                    tr!(ctx = "cold tab pane", "Local terminal").to_string(),
                    p.cwd.clone().unwrap_or_else(shell_name),
                ),
                (PaneKind::Ssh, _) => (
                    p.address.clone().unwrap_or_else(|| {
                        tr!(ctx = "saved pane title", "Unsaved host").to_owned()
                    }),
                    tr!("unsaved host: never connects in bulk").to_owned(),
                ),
            };
            let cmd = entry
                .and_then(|e| self.signs_shown(e).remote_command)
                .filter(|c| !c.trim().is_empty());
            let env = match entry {
                Some(e) => e.environment.clone(),
                None => p.environment.clone(),
            };
            let was_prod = entry.is_some_and(|e| !e.is_prod())
                && myxterm_sessions::is_prod_tag(p.environment.as_deref());
            let error = t.errors.get(j).cloned().flatten();
            let removable = p.kind == PaneKind::Session && entry.is_none() && self.store.is_some();
            let mut row = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .p_2()
                .rounded(px(size::R_MD))
                .bg(c(color::RAISED))
                .border_1()
                .border_color(c(if self.pane_prod(p) {
                    color::PROD
                } else {
                    color::BORDER
                }))
                // B45: at 150 % and more a long target wraps under the name and is cut with an ellipsis inside the
                // card, never past its border.
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x_2()
                        .when_some(env.clone(), |d, e| d.child(env_plate(&e, true)))
                        .child(
                            div()
                                .debug_selector(move || format!("cold-pane-name-{j}"))
                                .max_w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(color::TEXT))
                                .child(list_text(texts.clone(), j, what)),
                        )
                        .child(
                            mono_fact(list_text(texts.clone(), j, how))
                                .debug_selector(move || format!("cold-pane-target-{j}"))
                                .max_w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis(),
                        ),
                );
            if let Some(cmd) = cmd {
                row = row.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(list_text(
                            texts.clone(),
                            j,
                            tr!("Runs on connect: {cmd}", cmd = cmd),
                        )),
                );
            }
            if was_prod {
                row = row.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(list_text(
                            texts.clone(),
                            j,
                            tr!("Was PROD when saved: treated as PROD here."),
                        )),
                );
            }
            if let Some(e) = error {
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT))
                        .child(icon("warning", 14.0, color::WARN))
                        .child(div().flex_1().child(list_text(texts.clone(), j, e)))
                        .when(removable, |d| {
                            d.child(
                                Self::button_kind(
                                    ("cold-remove", j),
                                    "",
                                    remove_from_tab(),
                                    ButtonKind::Ghost,
                                )
                                .h(px(22.0))
                                .on_click(cx.listener(
                                    move |ws, _, window, cx| {
                                        ws.remove_cold_pane(key, j, window, cx)
                                    },
                                )),
                            )
                        }),
                );
            } else if missing && p.kind == PaneKind::Session && entry.is_none() {
                row = row.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(list_text(
                            texts.clone(),
                            j,
                            if self.store.is_none() {
                                tr!("Saved sessions are unavailable right now.")
                            } else {
                                tr!("This session no longer exists in your saved sessions.")
                            },
                        ))
                        .when(removable, |d| {
                            d.child(
                                Self::button_kind(
                                    ("cold-remove", j),
                                    "",
                                    remove_from_tab(),
                                    ButtonKind::Ghost,
                                )
                                .h(px(22.0))
                                .on_click(cx.listener(
                                    move |ws, _, window, cx| {
                                        ws.remove_cold_pane(key, j, window, cx)
                                    },
                                )),
                            )
                        }),
                );
            }
            let row = row.children(self.folder_question_row(t, j, window, cx));
            panes = panes.child(row.children(self.who_row(t, j, cx)));
        }
        let status = match queued {
            _ if t.ask.folder.is_some() => {
                tr!("Nothing has connected yet. Tab goes through the answers, esc goes back.")
                    .to_owned()
            }
            _ if t.ask.who.is_some() => {
                if t.ask.who.as_ref().is_some_and(who_view::Question::must) {
                    tr!("Nothing has connected yet. Type the user name, then \u{21a9}.").to_owned()
                } else {
                    tr!("Nothing has connected yet. \u{21a9} signs in.").to_owned()
                }
            }
            Some((n, of)) => cold::queued_text(n, of),
            None if missing => tr!("Can't connect as saved: see below.").to_owned(),
            // Opened with shared input: Enter on Connect drops it, so the line says so (Fable MI-B S5).
            None if t.ready_on_connect => cold::ready_card_status(prod).to_owned(),
            None if excl == Some(Exclusion::FolderLogin) && !prod => {
                tr!("Not connected. \u{21a9} connects; its folder's login is asked about first.")
                    .to_owned()
            }
            None if prod => {
                tr!("PROD: Tab to Connect, then \u{21a9}. Nothing connects by itself.").to_owned()
            }
            None if excl == Some(Exclusion::SystemClient) => {
                tr!("Opens in another app, so it never opens by itself. \u{21a9} opens it.")
                    .to_owned()
            }
            None => tr!("Not connected. \u{21a9} connects.").to_owned(),
        };
        // Connect takes open panes out of other tabs: the card says so before the press (Fable MTH S2).
        let pending_moves = t.moves.values().filter(|m| m.is_ok()).count();
        let status = if pending_moves > 0 && queued.is_none() && !missing {
            format!(
                "{status} {}", // l10n: not-ui two sentences
                crate::open_split::pending_moves_text(pending_moves)
            )
        } else {
            status
        };
        let connect = Self::button_kind(
            "cold-connect",
            "plug",
            // A PROD tab's card, and one that also offers shared input, is a question about safety.
            if prod || t.ready_on_connect {
                tr!(button, ctx = "cold tab question", "Connect")
            } else {
                tr!(ctx = "cold tab", "Connect")
            },
            ButtonKind::Primary,
        )
        .debug_selector(|| "cold-connect".into())
        .track_focus(&t.connect_focus)
        .when(connect_on, |d| d.shadow(theme::focus_ring()))
        .when(missing, |d| d.opacity(0.5))
        .on_click(cx.listener(move |ws, ev, window, cx| {
            ws.cold_connect_clicked(key, ev, window, cx);
        }))
        .on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
            if matches!(ev.keystroke.key.as_str(), "enter" | "space")
                && !ev.keystroke.modifiers.modified()
            {
                ws.press_cold_connect(key, window, cx);
                cx.stop_propagation();
            }
        }));
        // Opened with shared input (§3a, S8): Connect alone drops it; this connects with multi-input Ready.
        let ready_on = t.ready_focus.is_focused(window);
        let connect_ready = t.ready_on_connect.then(|| {
            let press = move |ws: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                if let Some(i) = ws.tab_index(key) {
                    if let Some(Tab::Cold(t)) = ws.tabs.get_mut(i) {
                        t.ready_asked = true;
                    }
                    if matches!(ws.tabs.get(i), Some(Tab::Cold(t)) if t.ask.who.is_some()) {
                        ws.answer_who(key, window, cx);
                    } else {
                        ws.connect_cold(i, Why::Asked, window, cx);
                    }
                    // Still cold (it couldn't start): the next plain Connect must not inherit it (S1). A question it
                    // put on the card does, until it is answered.
                    if let Some(Tab::Cold(t)) = ws.tab_index(key).and_then(|i| ws.tabs.get_mut(i))
                        && t.ask.who.is_none()
                        && t.ask.folder.is_none()
                    {
                        t.ready_asked = false;
                    }
                }
            };
            Self::button_kind(
                "cold-connect-ready",
                "multi-input",
                tr!(button, ctx = "cold tab", "Connect, shared input ready"),
                ButtonKind::Secondary,
            )
            .debug_selector(|| "cold-connect-ready".into())
            .track_focus(&t.ready_focus)
            .when(ready_on, |d| d.shadow(theme::focus_ring()))
            .when(missing, |d| d.opacity(0.5))
            .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                if ws.who_takes_click(key, ev, cx) {
                    press(ws, window, cx)
                }
            }))
            .on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                if matches!(ev.keystroke.key.as_str(), "enter" | "space")
                    && !ev.keystroke.modifiers.modified()
                {
                    press(ws, window, cx);
                    cx.stop_propagation();
                }
            }))
        });
        let body_focus = t.body_focus.clone();
        div()
            .size_full()
            .flex()
            .justify_center()
            .items_start()
            .bg(c(color::APP))
            .pt(px(48.0))
            .child(
                div()
                    .id(("cold-card", key as usize))
                    .track_focus(&body_focus)
                    // The Enter after a right press is meant for another pane: it must not connect, or answer a question.
                    .capture_any_mouse_down(|ev, window, _| {
                        crate::remote_view::chrome::left_only(ev, window)
                    })
                    .key_context("ColdTab")
                    .capture_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                        ws.who_key(key, ev, window, cx)
                    }))
                    // R1 M8: there is no terminal behind a cold tab, so typed keys reach nothing and nothing is kept
                    // for later. Tab / Shift+Tab move between the card and Connect; every other key goes on to app
                    // shortcuts. Tab is the workspace's FocusNextControl binding, which runs before key handlers and
                    // used to move focus out of the card to "New session" (RC2 S7.06: "Tab to Connect", then Enter
                    // opened the session editor), so the card takes those actions itself.
                    .on_action(cx.listener(move |ws, _: &FocusNextControl, window, cx| {
                        ws.cold_card_tab(key, false, window, cx)
                    }))
                    .on_action(cx.listener(move |ws, _: &FocusPrevControl, window, cx| {
                        ws.cold_card_tab(key, true, window, cx)
                    }))
                    .debug_selector(|| "cold-card".into())
                    .w(px(560.0))
                    .max_w(gpui::relative(0.92))
                    .p_4()
                    .rounded(px(size::R_XL))
                    .bg(c(color::SURFACE))
                    .border_1()
                    .border_color(c(if prod { color::PROD } else { color::BORDER }))
                    .focus_visible(|s| s.shadow(theme::focus_ring()))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(prod, |d| d.child(env_plate("prod", true)))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(color::TEXT))
                                    .child(select_text(
                                        texts.clone(),
                                        0,
                                        self.tab_names
                                            .get(&key)
                                            .cloned()
                                            .unwrap_or_else(|| self.cold_title(t, cx)),
                                    )),
                            )
                            .when(t.saved.panes.len() > 1, |d| {
                                d.child(count_chip(t.saved.panes.len()))
                            }),
                    )
                    .child(panes)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            // With a question about its folder's login up, one of the answers connects.
                            .when(t.ask.folder.is_none(), |d| {
                                d.child(connect.flex_none())
                                    .when_some(connect_ready, |d, b| d.child(b.flex_none()))
                            })
                            .child(
                                div()
                                    .debug_selector(|| "cold-status".into())
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(list_text(texts, t.saved.panes.len(), status)),
                            ),
                    ),
            )
            .into_any_element()
    }

    // ---------------------------------------------------------------- the Workspaces page

    /// Rows of the page: (template, id).
    fn ws_page_rows(&self) -> Vec<(bool, String)> {
        let Some(w) = self.wsp.saved.as_ref() else {
            return Vec::new();
        };
        w.workspaces()
            .iter()
            .map(|x| (false, x.id.clone()))
            .chain(w.templates().iter().map(|x| (true, x.id.clone())))
            .collect()
    }

    /// A name sheet or a confirmation is up: the page's keys and clicks leave the keyboard alone (RC1 S12.06).
    fn page_blocked(&self) -> bool {
        self.wsp.sheet.is_some() || self.tree.confirm.is_some()
    }

    fn page_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.ws_page_rows();
        if rows.is_empty() || self.page_blocked() {
            return;
        }
        let k = &ev.keystroke;
        if k.modifiers.modified() {
            return;
        }
        let cur = self.wsp.page_cursor.min(rows.len() - 1);
        match k.key.as_str() {
            "down" => self.wsp.page_cursor = (cur + 1).min(rows.len() - 1),
            "up" => self.wsp.page_cursor = cur.saturating_sub(1),
            "home" => self.wsp.page_cursor = 0,
            "end" => self.wsp.page_cursor = rows.len() - 1,
            "enter" => {
                let (template, id) = rows[cur].clone();
                if template {
                    self.open_template(&id, window, cx);
                } else {
                    self.open_saved_workspace(&id, window, cx);
                }
            }
            "f2" => {
                let (template, id) = rows[cur].clone();
                self.open_name_sheet(NameMode::Rename { id, template }, window, cx);
            }
            "delete" | "backspace" => {
                let (_, id) = rows[cur].clone();
                self.ask_delete_workspace(&id, window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn ask_delete_workspace(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = self.wsp.saved.as_ref() else {
            return;
        };
        let (x, template) = match (w.get(id), w.template(id)) {
            (Some(x), _) => (x.clone(), false),
            (None, Some(x)) => (x.clone(), true),
            _ => return,
        };
        self.ask_modal(
            || sidebar_tree::Confirm {
                title: if template {
                    tr!(
                        safety,
                        "Delete template \u{201c}{name}\u{201d}?",
                        name = x.name
                    )
                } else {
                    tr!(
                        safety,
                        "Delete workspace \u{201c}{name}\u{201d}?",
                        name = x.name
                    )
                },
                lines: vec![
                    trn!(
                        safety,
                        n = x.tabs.len(),
                        one = "It lists {n} tab. Open tabs stay open; no session is deleted.",
                        other = "It lists {n} tabs. Open tabs stay open; no session is deleted."
                    ),
                    tr!(safety, "This can't be undone.").to_owned(),
                ],
                prod: 0,
                button: tr!(button, ctx = "delete sheet", "Delete").to_owned(),
                alt: None,
                action: sidebar_tree::ConfirmAction::DeleteWorkspace(x.id.clone()),
                at: sidebar_tree::Stop::Cancel,
            },
            window,
            cx,
        );
    }

    pub(super) fn delete_workspace(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self
            .saved_workspaces()
            .and_then(|w| w.delete(id).map_err(|e| e.to_string()))
        {
            Ok(true) => {
                if self.wsp.current.as_deref() == Some(id) {
                    self.wsp.current = None;
                }
                if self.wsp.start.as_deref() == Some(id) {
                    self.wsp.start = None;
                    self.save_settings();
                }
                self.info = Some(tr!("Deleted.").to_owned());
            }
            Ok(false) => {}
            Err(e) => self.banner = Some(tr!("Couldn't delete: {e}", e = e)),
        }
        if matches!(
            self.tabs.get(self.active_of(MAIN_STRIP)),
            Some(Tab::Workspaces)
        ) {
            window.focus(&self.wsp.page_focus, cx);
        }
        cx.notify();
    }

    fn duplicate_workspace(&mut self, id: &str, cx: &mut Context<Self>) {
        match self
            .saved_workspaces()
            .and_then(|w| w.duplicate(id).map_err(|e| e.to_string()))
        {
            Ok(_) => self.info = Some(tr!("Duplicated.").to_owned()),
            Err(e) => self.banner = Some(tr!("Couldn't duplicate: {e}", e = e)),
        }
        cx.notify();
    }

    fn template_from_workspace(&mut self, id: &str, cx: &mut Context<Self>) {
        let res = self.saved_workspaces().and_then(|w| {
            let name = w.get(id).map(|x| x.name.clone()).unwrap_or_default();
            let mut n = name.clone();
            let mut k = 2;
            while w
                .templates()
                .iter()
                .any(|t| t.name.eq_ignore_ascii_case(&n))
            {
                n = format!("{name} {k}");
                k += 1;
            }
            w.save_template(id, &n)
                .map(|(_, left)| (n, left))
                .map_err(|e| e.to_string())
        });
        match res {
            Ok((name, 0)) => {
                self.info = Some(tr!("Saved template \u{201c}{name}\u{201d}.", name = name))
            }
            Ok((name, left)) => {
                self.info = Some(trn!(
                    n = left,
                    one = "Saved template \u{201c}{name}\u{201d}. Left out: {n} unsaved host.",
                    other = "Saved template \u{201c}{name}\u{201d}. Left out: {n} unsaved hosts.",
                    name = name
                ))
            }
            Err(e) => self.banner = Some(tr!("Couldn't save the template: {e}", e = e)),
        }
        cx.notify();
    }

    pub(super) fn workspaces_page(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let page_focused = self.wsp.page_focus.is_focused(window);
        let rows = self.ws_page_rows();
        let cursor = self.wsp.page_cursor.min(rows.len().saturating_sub(1));
        let mut list = div().flex().flex_col().gap_1();
        let read_only = self
            .wsp
            .saved
            .as_ref()
            .and_then(|w| w.read_only().map(str::to_string));
        let saved = self.wsp.saved.as_ref();
        let mut last_template = None;
        for (n, (template, id)) in rows.iter().enumerate() {
            let Some(x) = saved.and_then(|w| if *template { w.template(id) } else { w.get(id) })
            else {
                continue;
            };
            if last_template != Some(*template) {
                last_template = Some(*template);
                list = list.child(
                    div()
                        .pt_3()
                        .pb_1()
                        .text_size(px(size::UI_SECONDARY))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(list_text(
                            PAGE,
                            n,
                            if *template {
                                tr!("Templates")
                            } else {
                                tr!(ctx = "workspaces list section", "Workspaces")
                            },
                        )),
                );
            }
            let prod = self.workspace_prod(x);
            let missing = x
                .session_ids()
                .iter()
                .filter(|id| self.saved_entry(id).is_none())
                .count();
            let mut facts = vec![tabs_n(x.tabs.len())];
            if missing > 0 {
                facts.push(tr!(ctx = "workspace row fact", "{n} missing", n = missing));
            }
            if self.wsp.current.as_deref() == Some(id.as_str()) {
                facts.push(tr!("opened last").to_owned());
            }
            let starts = !*template && self.wsp.start.as_deref() == Some(id.as_str());
            if starts {
                facts.push(tr!("opens at start").to_owned());
            }
            let on = page_focused && n == cursor;
            let (id1, id2, id3, id4, id5) =
                (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
            let t = *template;
            let mut actions = div().flex().flex_wrap().items_center().gap_1().child(
                Self::button_kind(
                    ("wsp-open", n),
                    "",
                    if t {
                        tr!(ctx = "workspace row", "New workspace")
                    } else {
                        tr!(ctx = "workspace row", "Open")
                    },
                    ButtonKind::Secondary,
                )
                .h(px(24.0))
                .on_click(cx.listener(move |ws, _, window, cx| {
                    if t {
                        ws.open_template(&id1, window, cx)
                    } else {
                        ws.open_saved_workspace(&id1, window, cx)
                    }
                })),
            );
            if !t {
                let id6 = id.clone();
                actions = actions.child(
                    focusable_flat(div().id(("wsp-start", n)))
                        .role(gpui::Role::CheckBox)
                        .aria_label(tr!("Open at start"))
                        .aria_toggled(starts.into())
                        .size(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(size::R_MD))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .tooltip(crate::files_panel::tip(
                            if starts {
                                tr!("Opens when MyXterm starts. Click to stop that.")
                            } else {
                                tr!("Open this workspace when MyXterm starts, instead of the last session")
                            },
                            &[],
                        ))
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.toggle_start_workspace(&id6, cx);
                            cx.stop_propagation();
                        }))
                        .child(icon(
                            "pin",
                            14.0,
                            if starts {
                                color::ACCENT
                            } else {
                                color::TEXT_SECONDARY
                            },
                        )),
                );
            }
            if read_only.is_none() {
                if !t {
                    actions = actions
                        .child(
                            Self::button_kind(
                                ("wsp-dup", n),
                                "",
                                tr!("Duplicate"),
                                ButtonKind::Ghost,
                            )
                            .h(px(24.0))
                            .on_click(
                                cx.listener(move |ws, _, _, cx| ws.duplicate_workspace(&id2, cx)),
                            ),
                        )
                        .child(
                            Self::button_kind(
                                ("wsp-tpl", n),
                                "",
                                tr!("Save as template"),
                                ButtonKind::Ghost,
                            )
                            .h(px(24.0))
                            .on_click(
                                cx.listener(move |ws, _, _, cx| {
                                    ws.template_from_workspace(&id3, cx)
                                }),
                            ),
                        );
                }
                actions = actions
                    .child(
                        Self::button_kind(("wsp-rename", n), "", rename_label(), ButtonKind::Ghost)
                            .h(px(24.0))
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.open_name_sheet(
                                    NameMode::Rename {
                                        id: id4.clone(),
                                        template: t,
                                    },
                                    window,
                                    cx,
                                )
                            })),
                    )
                    .child(
                        Self::button_kind(
                            ("wsp-delete", n),
                            "",
                            tr!(button, ctx = "workspace row", "Delete…"),
                            ButtonKind::Ghost,
                        )
                        .h(px(24.0))
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.ask_delete_workspace(&id5, window, cx)
                        })),
                    );
            }
            list = list.child(
                crate::reveal::row(div().id(("wsp-row", n)))
                    .px_3()
                    .py_2()
                    .flex()
                    // Too narrow for both: the buttons go under the name, which keeps a readable width.
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .rounded(px(size::R_MD))
                    .bg(c(if on { color::SELECTED } else { color::RAISED }))
                    .border_1()
                    .border_color(c(if on { color::ACCENT } else { color::BORDER }))
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.wsp.page_cursor = n;
                        // RC1 S12.06: a click on the row's Rename or Delete… also lands here, after that button opened
                        // its sheet. Taking the keyboard back to the page then sent Backspace in the name field to
                        // the page, which opened Delete. The sheet keeps the keyboard.
                        if !ws.page_blocked() {
                            window.focus(&ws.wsp.page_focus, cx);
                        }
                        cx.notify();
                    }))
                    .child(icon("grid", 16.0, color::TEXT_SECONDARY))
                    .child(
                        div()
                            .debug_selector(move || format!("wsp-row-text-{n}"))
                            .flex_1()
                            .min_w(px(180.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c(color::TEXT))
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(x.name.clone()),
                                    )
                                    .when(prod > 0, |d| {
                                        d.child(plate(format!("PROD {prod}"), color::PROD, false))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(facts.join(" \u{b7} ")),
                            ),
                    )
                    .child(actions),
            );
        }
        let empty = rows.is_empty();
        let page = div()
            .id("workspaces-page")
            .size_full()
            .overflow_y_scroll()
            .track_focus(&self.wsp.page_focus)
            .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| ws.page_key(ev, window, cx)))
            .child(
                div()
                    .max_w(px(size::TOOL_PAGE))
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(18.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(color::TEXT))
                                    .child(page_text(PAGE, tr!(ctx = "workspaces page title", "Workspaces"))),
                            )
                            .when(read_only.is_none(), |d| {
                                d.child(
                                    Self::button_kind(
                                        "wsp-save-current",
                                        "download",
                                        tr!("Save open tabs…"),
                                        ButtonKind::Primary,
                                    )
                                    .on_click(cx.listener(|ws, _, window, cx| {
                                        ws.open_name_sheet(NameMode::SaveWorkspace, window, cx)
                                    })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(page_text(PAGE, crate::lang::sentences(
                                tr!("Open adds a workspace's tabs after yours, not connected: each waits for Connect."),
                                tr!("\u{2191}\u{2193} choose \u{b7} \u{21a9} open \u{b7} F2 rename \u{b7} Delete deletes."),
                            ))),
                    )
                    .when_some(read_only, |d, why| {
                        d.child(div().text_color(c(color::TEXT)).child(page_text(PAGE, tr!(ctx = "refusal sentence", "{why}.", why = why))))
                    })
                    .when_some(self.wsp.load_error.clone(), |d, e| {
                        d.child(div().text_color(c(color::TEXT)).child(page_text(PAGE, e)))
                    })
                    .when(empty, |d| {
                        d.child(
                            div()
                                .pt_4()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(page_text(PAGE, tr!("No saved workspaces yet. Open the tabs you work with, then Save open tabs."))),
                        )
                    })
                    .child(list),
            );
        // BUG-110: the scroll position and the scrollbar.
        self.workspaces_scroll.wrap(page)
    }
}

#[cfg(test)]
mod tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;

    #[test]
    fn texts_of_the_page_can_be_selected_and_copied() {
        in_profile("workspace::workspaces_view::tests::selected_child");
    }

    /// The page's explanation, a tab that isn't connected and what the status bar says about it.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by texts_of_the_page_can_be_selected_and_copied"]
    fn selected_child(cx: &mut gpui::TestAppContext) {
        use crate::select_text::testing::mark_and_copy;
        let (ws, cx) = open(cx, 0);
        ws.update_in(cx, |ws, window, cx| ws.open_workspaces_page(window, cx));
        let empty = "No saved workspaces yet. Open the tabs you work with, then Save open tabs.";
        assert_eq!(mark_and_copy(empty, cx), empty);
        let saved = SavedWorkspace {
            tabs: vec![SavedTab {
                panes: vec![SavedPane::ssh("ops@db-1.example:2222")],
                ..Default::default()
            }],
            ..Default::default()
        };
        ws.update_in(cx, |ws, window, cx| {
            ws.add_cold_tabs(&saved, true, false, window, cx);
        });
        for text in [
            "ops@db-1.example:2222",
            "unsaved host: never connects in bulk",
            "Not connected",
        ] {
            assert_eq!(mark_and_copy(text, cx), text);
        }
    }

    /// The body of `fn <name>` in this file (to its first closing brace at method indentation).
    fn body(name: &str) -> &'static str {
        let src = include_str!("workspaces_view.rs");
        let start = src.find(&format!("fn {name}(")).expect(name);
        &src[start..start + src[start..].find("\n    }\n").unwrap()]
    }

    /// RC1 S12.06: whether a cold tab's saved session still exists is asked of the saved sessions only, never of the
    /// identities kept for open tabs of deleted sessions; else a deleted session's tab showed its endpoint and a
    /// working Connect instead of "This session no longer exists…" and Remove from tab.
    #[test]
    fn a_deleted_session_is_missing_on_cold_tabs() {
        let lookup = body("saved_entry");
        assert!(lookup.contains("s.get(id)") && !lookup.contains("detached"));
        for f in ["pane_facts", "plan_pane", "cold_card", "cold_hosts"] {
            let b = body(f);
            assert!(b.contains("self.saved_entry(id)"), "{f}");
        }
        assert!(!body("pane_facts").contains("entry_by_id"));
        assert!(!body("plan_pane").contains("entry_by_id"));
    }

    /// RC1 S5.04: both ways a tab closes (the close guard's `close_now` and a last pane ending in `close`) remember it
    /// for Reopen closed tab before it is removed, and the strip menu gets the count.
    #[test]
    fn closing_a_tab_remembers_it_for_reopen() {
        let ws = include_str!("workspace.rs");
        for f in ["fn close_now(", "fn close("] {
            let at = ws.find(f).expect(f);
            let b = &ws[at..at + ws[at..].find("\n    }\n").unwrap()];
            let remember = b.find("self.remember_closed_tab(i, cx);").expect(f);
            assert!(remember < b.find("self.remove_tab(i)").expect(f), "{f}");
        }
        let view = include_str!("tab_menu_view.rs");
        assert!(view.contains("tab_menu::strip_rows(self.closed_tabs(), admin_row())"));
        assert!(view.contains("self.reopen_closed_tab(window, cx);"));
    }

    /// RC1 S12.06: Rename / Delete… on a workspace row open a sheet; the row's own click handler (which runs for the
    /// same click) must not take the keyboard back to the page, and the page's keys do nothing while a sheet is up.
    /// Fails while Backspace in the Rename field opened Delete workspace.
    #[test]
    fn a_workspace_sheet_keeps_the_keyboard() {
        assert!(
            body("page_blocked")
                .contains("self.wsp.sheet.is_some() || self.tree.confirm.is_some()")
        );
        assert!(body("page_key").contains("|| self.page_blocked()"));
        let page = body("workspaces_page");
        let row = &page[page.find(".id((\"wsp-row\", n))").expect("row")..];
        let click = &row[row.find(".on_click(").expect("row click")..];
        let click = &click[..click.find("cx.notify();").expect("end of the click")];
        assert!(click.contains("if !ws.page_blocked() {\n"), "{click}");
    }
}

/// Open all with the real workspace, in a throw-away profile (the child process pattern of `hosts_ui_tests`): saved
/// sessions to 127.0.0.1 port 1, so every connection is refused at once and no password is involved.
#[cfg(test)]
mod open_all_ui_tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::time::{Duration, Instant};

    const PROFILE: &str = "MYXTERM_TEST_PROFILE";

    /// Runs test `name` of this binary in a child process whose home and config folders are a fresh temporary
    /// directory, so the workspace reads nothing of the user's own profile and writes nothing into it.
    fn in_profile(name: &str) {
        let leaf = name.rsplit("::").next().unwrap_or(name);
        let dir =
            std::env::temp_dir().join(format!("myxterm-open-all-{}-{leaf}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp profile");
        let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                name,
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PROFILE, &dir)
            .env("HOME", &dir)
            .env("USERPROFILE", &dir)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .env("APPDATA", dir.join("appdata"))
            .env("LOCALAPPDATA", dir.join("localappdata"))
            .output()
            .expect("run the test in a child process");
        let _ = std::fs::remove_dir_all(&dir);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.status.success() && text.contains("1 passed"),
            "{name}:\n{text}"
        );
    }

    /// Four lab sessions and one PROD session in folder "Lab", all to 127.0.0.1 port 1 (refused), built-in engine.
    fn profile() {
        let dir = std::path::PathBuf::from(
            std::env::var_os(PROFILE).expect("run by in_profile, never on its own"),
        );
        let data = myxterm_sessions::data_dir().expect("data dir");
        assert!(
            data.starts_with(&dir),
            "not the throw-away profile: {data:?}"
        );
        std::fs::create_dir_all(&data).expect("data dir");
        let mut store = Store::load(data.join("sessions.toml")).expect("store");
        for name in ["lab-1", "lab-2", "lab-3", "lab-4", "lab-prod"] {
            let mut e = Entry {
                name: name.into(),
                host: "127.0.0.1".into(),
                port: Some(1),
                user: Some("qa".into()),
                folder: vec!["Lab".into()],
                kind: Kind::Ssh,
                environment: (name == "lab-prod").then(|| "PROD".into()),
                ..Entry::default()
            };
            e.ssh.engine = Some(myxterm_sessions::Engine::Builtin);
            store.add(e).expect("add");
        }
    }

    fn id_of(ws: &Workspace, name: &str) -> String {
        ws.store
            .as_ref()
            .and_then(|s| s.entries().iter().find(|e| e.name == name))
            .map(|e| e.id.clone())
            .expect("saved session")
    }

    /// Each tab's state: (session name, Some(attempts, ended) for a terminal tab, None while it waits for Connect).
    fn tabs(
        ws: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Vec<(String, Option<(u32, bool)>)> {
        ws.read_with(cx, |ws, cx| {
            let name = |id: Option<&str>| {
                id.and_then(|id| ws.entry_by_id(id))
                    .map(|e| e.name.clone())
                    .unwrap_or_default()
            };
            ws.tabs
                .iter()
                .filter_map(|t| match t {
                    Tab::Terminal(tt) => {
                        let p = &tt.panes[0];
                        let v = p.view.read(cx);
                        Some((
                            name(p.session.as_deref()),
                            Some((v.link().attempts(), v.link().is_down())),
                        ))
                    }
                    Tab::Cold(c) => Some((name(c.saved.panes[0].session.as_deref()), None)),
                    _ => None,
                })
                .collect()
        })
    }

    /// Real connections on real threads: wait for `done`, at most 20 s (a refused connect takes about 2 s on Windows).
    fn wait(
        ws: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        what: &str,
        done: impl Fn(&[(String, Option<(u32, bool)>)]) -> bool,
    ) {
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            let t = tabs(ws, cx);
            if done(&t) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{what}: {t:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn all_ended(t: &[(String, Option<(u32, bool)>)]) -> bool {
        t.iter().all(|(_, s)| matches!(s, Some((_, true))))
    }

    #[test]
    fn tab_reaches_replace_in_the_save_sheet() {
        in_profile("workspace::workspaces_view::open_all_ui_tests::save_sheet_child");
    }

    /// BUG-241 and BUG-234: a name that exists asks with Cancel first; Tab goes to Replace and back, and the Enter
    /// that typed the name, still held, answers nothing.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by tab_reaches_replace_in_the_save_sheet"]
    fn save_sheet_child(cx: &mut TestAppContext) {
        profile();
        let (ws, cx) = cx.add_window_view(Workspace::new);
        cx.update(|_, cx| crate::bindings(cx));
        cx.run_until_parked();
        ws.update_in(cx, |ws, window, cx| {
            let id = id_of(ws, "lab-1");
            ws.open_many(&[id], window, cx);
        });
        cx.run_until_parked();
        let open = |cx: &mut VisualTestContext| {
            ws.update_in(cx, |ws, window, cx| {
                ws.open_name_sheet(NameMode::SaveWorkspace, window, cx)
            });
            cx.run_until_parked();
        };
        open(cx);
        cx.simulate_keystrokes("enter");
        open(cx);
        let asked = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                (ws.wsp.sheet.as_ref())
                    .filter(|s| s.replace.is_some())
                    .map(|s| s.on_replace)
            })
        };
        assert_eq!(asked(cx), None);
        crate::held_key::hold("enter", true, cx);
        assert_eq!(asked(cx), Some(false), "asked, and not answered");
        cx.simulate_keystrokes("tab");
        assert_eq!(asked(cx), Some(true));
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(asked(cx), Some(false));
    }

    #[test]
    fn only_the_left_button_gives_connect_the_keyboard() {
        in_profile("workspace::workspaces_view::open_all_ui_tests::left_only_child");
    }

    /// The right or middle button on "Connect" of a PROD tab, and the Enter after it for another pane: it stays there.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by only_the_left_button_gives_connect_the_keyboard"]
    fn left_only_child(cx: &mut TestAppContext) {
        profile();
        let (ws, cx) = cx.add_window_view(Workspace::new);
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        ws.update_in(cx, |ws, window, cx| {
            let id = id_of(ws, "lab-prod");
            let saved = SavedTab {
                panes: vec![SavedPane::session(&id, "lab-prod", Some("PROD"))],
                ..SavedTab::default()
            };
            ws.wsp.closed.push(saved.into());
            ws.reopen_closed_tab(window, cx);
        });
        cx.run_until_parked();
        let connect = (cx.debug_bounds("cold-connect").expect("Connect")).center();
        let other = cx.update(|_, cx| cx.focus_handle());
        for button in [gpui::MouseButton::Right, gpui::MouseButton::Middle] {
            cx.update(|window, cx| window.focus(&other, cx));
            cx.simulate_mouse_down(connect, button, gpui::Modifiers::none());
            cx.simulate_mouse_up(connect, button, gpui::Modifiers::none());
            cx.run_until_parked();
            assert!(
                cx.update(|window, _| other.is_focused(window)),
                "{button:?}"
            );
        }
        assert_eq!(tabs(&ws, cx), [("lab-prod".to_owned(), None)]);
        // The left one does give it.
        cx.simulate_mouse_down(connect, gpui::MouseButton::Left, gpui::Modifiers::none());
        assert!(!cx.update(|window, _| other.is_focused(window)));
    }

    /// REG-140 (BUG-085), B15 as QA ran it: lab-1 is open and failed (connection refused), lab-prod too; Open all on
    /// the folder. Before: "1 was already open", lab-1's tab kept its failed state. Now lab-1 connects again in its
    /// own tab (no second tab), the three new tabs start in the same moment (none waits as "Not connected"), and the
    /// PROD tab is left as it was and said so. A second Open all connects every ended tab again, still in place.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by open_all_reconnects_ended_tabs_in_place"]
    fn open_all_ended(cx: &mut TestAppContext) {
        // Real sockets: the sessions' I/O threads wake the views' tasks from their own threads.
        cx.executor().allow_parking();
        profile();
        let (ws, cx) = cx.add_window_view(Workspace::new);
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        cx.run_until_parked();
        let names = ["lab-1", "lab-2", "lab-3", "lab-4", "lab-prod"];
        let ids: Vec<String> =
            ws.read_with(cx, |ws, _| names.iter().map(|n| id_of(ws, n)).collect());
        for id in [&ids[0], &ids[4]] {
            ws.update_in(cx, |ws, window, cx| {
                let e = ws.entry_by_id(id).cloned().expect("entry");
                ws.open_entry(&e, false, window, cx);
            });
        }
        wait(&ws, cx, "lab-1 and lab-prod fail", |t| {
            t.len() == 2 && all_ended(t)
        });

        // The line Open all leaves (a toast once drawn).
        let info = ws.update_in(cx, |ws, window, cx| {
            ws.open_many(&ids, window, cx);
            ws.info.clone().unwrap_or_default()
        });
        cx.run_until_parked();
        let t = tabs(&ws, cx);
        assert_eq!(t.len(), 5, "one tab per session, none twice: {t:?}");
        assert!(
            t.iter().all(|(_, s)| s.is_some()),
            "every tab started at once, none waits: {t:?}"
        );
        let lab1 = t.iter().find(|(n, _)| n == "lab-1").expect("lab-1");
        assert_eq!(lab1.1.map(|s| s.0), Some(1), "lab-1 reconnected in place");
        let prod = t.iter().find(|(n, _)| n == "lab-prod").expect("lab-prod");
        assert_eq!(prod.1, Some((0, true)), "PROD is never connected in bulk");
        assert!(
            info.contains("1 ended tab connects again")
                && info.contains("1 ended PROD tab was not reconnected"),
            "{info}"
        );
        wait(&ws, cx, "all refused", all_ended);

        // Again: every ended tab connects in place; still five tabs.
        ws.update_in(cx, |ws, window, cx| ws.open_many(&ids, window, cx));
        cx.run_until_parked();
        let t = tabs(&ws, cx);
        assert_eq!(t.len(), 5, "{t:?}");
        for (n, s) in &t {
            let attempts = s.map(|s| s.0).expect("a terminal tab");
            match n.as_str() {
                "lab-prod" => assert_eq!(attempts, 0),
                "lab-1" => assert_eq!(attempts, 2),
                _ => assert_eq!(attempts, 1, "{n}"),
            }
        }
        wait(&ws, cx, "all refused again", all_ended);
    }

    #[test]
    fn open_all_reconnects_ended_tabs_in_place() {
        in_profile("workspace::workspaces_view::open_all_ui_tests::open_all_ended");
    }
}
