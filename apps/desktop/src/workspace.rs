//! The window: Sessions sidebar, tab bar, the active pane (terminal or tool tab), status bar, and the quick-connect box.

use crate::about::{self, AboutView};
use crate::assets::icon;
use crate::commander::CommanderView;
use crate::connect::{self, SshTarget};
use crate::credentials_view::CredentialsView;
use crate::file_conn::FileConn;
use crate::files_panel::{FilesEvent, FilesPanel};
use crate::keys_view::KeysView;
use crate::multi_input::{self, Broadcast, Guard, Member, Why};
use crate::nettools_view::{NettoolsEvent, NettoolsView};
use crate::run_on_view::RunOnView;
use crate::session_editor::{EditorEvent, SessionEditor};
use crate::splits::Splits;
use crate::terminal_view::{Identity, Launch, PaneAction, TerminalEvent, TerminalView};
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::tunnels_view::TunnelsView;
use crate::*;
use gpui::{
    AnyView, App, Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, Subscription, Window, div, prelude::*, px,
};
use myxterm_l10n::{tr, trn};
use myxterm_sessions::{Entry, Kind, Store, ssh_config};
use myxterm_terminal::{Command, StreamSpec};
use smallvec::SmallVec;

/// How long quitting waits for session logs to reach the disk (F-SEC-3).
const LOG_FLUSH_AT_QUIT: std::time::Duration = std::time::Duration::from_secs(2);
/// How long quitting waits for S3 servers that don't answer. One that does needs a request or two.
const S3_CLOSE_AT_QUIT: std::time::Duration = std::time::Duration::from_secs(5);
const ROW_H: f32 = 28.0;
/// APP_REVIEW_R1 #9: room under the Hosts page's last card row or list row, so the fixed 24 px status bar never
/// cuts it (16-24 px asked; one spacer element, so it counts in the scroll extent whatever the padding rules).
const HOME_SCROLL_END: f32 = 24.0;
/// Room for the macOS traffic lights in the transparent title bar.
pub(crate) const TRAFFIC_LIGHTS_W: f32 = 78.0;

#[cfg(feature = "agents")]
#[path = "agents_grant.rs"]
mod agents_grant;
#[cfg(feature = "agents")]
#[path = "agents_page.rs"]
mod agents_page;
#[cfg(feature = "agents")]
#[path = "agents_ws.rs"]
pub(crate) mod agents_ws;
#[path = "backup_page.rs"]
mod backup_page;
#[path = "command_bar.rs"]
mod command_bar;
#[path = "drop_terminal.rs"]
mod drop_terminal;
#[path = "edit_guard.rs"]
mod edit_guard;
#[path = "env_labels_page.rs"]
mod env_labels_page;
#[path = "hub_route.rs"]
mod hub_route;
#[path = "import_view.rs"]
mod import_view;
#[path = "keys_page.rs"]
mod keys_page;
#[path = "last_view.rs"]
pub(crate) mod last_view;
#[path = "pane_alerts.rs"]
pub(crate) mod pane_alerts;
#[path = "pane_move.rs"]
mod pane_move;
#[path = "pane_split.rs"]
mod pane_split;
#[cfg(all(test, target_os = "macos"))]
#[path = "picture_tests.rs"]
mod picture_tests;
#[path = "reach_view.rs"]
mod reach_view;
#[path = "removed_page.rs"]
mod removed_page;
#[cfg(test)]
#[path = "serving_ui_tests.rs"]
mod serving_ui_tests;
#[path = "settings_nav.rs"]
mod settings_nav;
#[path = "settings_page.rs"]
pub(crate) mod settings_page;
#[path = "settings_restart.rs"]
mod settings_restart;
#[path = "sidebar_history.rs"]
mod sidebar_history;
#[path = "sidebar_monitor.rs"]
mod sidebar_monitor;
#[path = "sidebar_size.rs"]
mod sidebar_size;
#[path = "sidebar_snippets.rs"]
mod sidebar_snippets;
#[path = "sidebar_tree.rs"]
mod sidebar_tree;
use crate::help_view::HelpAt;
pub(crate) use sidebar_tree::folders_n;
#[path = "status_monitor.rs"]
mod status_monitor;
pub(crate) use drop_terminal::{SETTING as DROP_SETTING, SWITCH as DROP_SWITCH};
pub(crate) use tab_history::SETTING as HISTORY_SETTING;
#[path = "strips.rs"]
pub(crate) mod strips;
#[path = "sync_page.rs"]
mod sync_page;
#[path = "sync_run.rs"]
mod sync_run;
#[path = "tab_history.rs"]
mod tab_history;
#[path = "tab_menu_view.rs"]
mod tab_menu_view;
pub(crate) use tab_history::give as give_history;
#[path = "tab_drag_out.rs"]
mod tab_drag_out;
#[path = "tab_split_drag.rs"]
mod tab_split_drag;
#[path = "tab_window.rs"]
pub(crate) mod tab_window;
#[path = "term_settings.rs"]
mod term_settings;
pub(crate) use term_settings::colour_sample;
pub(crate) use term_settings::{picture_fit_labels, picture_strength_labels};
#[path = "add_many.rs"]
mod add_many;
#[path = "conn_details_view.rs"]
mod conn_details_view;
#[path = "containers_view.rs"]
mod containers_view;
#[path = "desktop_shortcut.rs"]
mod desktop_shortcut;
#[path = "edition_sheet.rs"]
mod edition_sheet;
#[path = "external_tools.rs"]
mod external_tools;
#[path = "folder_menu.rs"]
mod folder_menu;
#[path = "ftp_open.rs"]
mod ftp_open;
#[path = "kube_view.rs"]
mod kube_view;
// Each of the lists on it can be left out of a build.
#[allow(dead_code)]
#[path = "list_sheet.rs"]
mod list_sheet;
#[path = "notices.rs"]
pub(crate) mod notices;
#[path = "own_rules.rs"]
mod own_rules;
#[path = "paste_history.rs"]
mod paste_history;
#[path = "port_lines.rs"]
mod port_lines;
#[path = "saved_search.rs"]
mod saved_search;
#[path = "tailnet_view.rs"]
mod tailnet_view;
#[path = "teams_ask.rs"]
mod teams_ask;
#[path = "teams_page.rs"]
mod teams_page;
#[path = "teams_run.rs"]
mod teams_run;
#[path = "teams_words.rs"]
mod teams_words;
#[path = "tmux_tabs.rs"]
mod tmux_tabs;
#[path = "tmux_view.rs"]
mod tmux_view;
#[path = "toasts.rs"]
pub(crate) mod toasts;
#[path = "tree_shift.rs"]
mod tree_shift;
#[path = "type_text.rs"]
mod type_text;
#[path = "update_view.rs"]
mod update_view;
#[path = "virt_view.rs"]
pub(crate) mod virt_view;
#[path = "web_open.rs"]
mod web_open;
#[path = "who_view.rs"]
mod who_view;
#[path = "workspace_auto.rs"]
mod workspace_auto;
#[path = "workspaces_view.rs"]
mod workspaces_view;

/// The restart sheet's Cancel kind (for the contrast / opacity test in `updates.rs`).
#[cfg(test)]
pub(crate) fn update_view_sheet_cancel() -> ButtonKind {
    update_view::SHEET_CANCEL
}
use command_bar::MENU_IDS;
use strips::MAIN_STRIP;

struct PaletteState {
    input: Entity<TextInput>,
    /// The row Enter acts on. A tab, a command or a typed `user@host` first is preselected; a saved host only when the
    /// filter left just that one and it isn't PROD (S5.07); otherwise not
    /// (it can be PROD, and Enter right after opening must never connect anywhere: UI_SPEC §5, design review R3 P3).
    selected: Option<usize>,
    /// The open-tab list (the tab bar's "N open" button, APP_REVIEW_R1 #6): only tabs, all of them, in bar order.
    tabs_only: bool,
    /// Help > Keyboard shortcuts: only the commands that have keys, all of them, in menu order.
    keys_only: bool,
    /// Where the list is scrolled to. The wheel and the bar move only this, never the selected row: Enter must not
    /// get another target from a turn of the wheel.
    scroll: gpui::ScrollHandle,
    /// The query and the selected row last drawn: a change of either brings that row into view.
    seen: std::cell::RefCell<Option<(String, Option<usize>)>>,
    /// The session selected when the palette opened: "Edit selected session…" acts on it, the same selection the
    /// menu bar item uses (owner review 2026-11-30: the palette entry did nothing after a sidebar selection).
    session: Option<String>,
    /// The window it opened in: it is drawn there and its "Open tabs" are the other tabs of that window's strip.
    win: strips::WinId,
}

// One palette row (shared with the pure ranking in `palette.rs`, where it is tested).
use crate::palette::Item as PaletteItem;

/// The palette's placeholder when it opens as "the box" (⌘K) and when the bar's Connect button opens it (R3 P4).
fn palette_placeholder() -> &'static str {
    tr!("Search tabs, hosts and commands, or type user@host")
}
fn connect_placeholder() -> &'static str {
    tr!("user@host, ssh command, or a saved name")
}

/// The entity a terminal or saved (cold) tab takes its key from. It holds nothing.
struct TabMark;

/// Ids for terminal and cold tabs that stay put while panes come and go: the key (`Tab::key`) that the close sheet,
/// the tab menu, rename, drag, the palette's "most recent first" and the bulk-connect queue find the tab by.
///
/// BUG-091: every other tab's key is its view's `EntityId`, and these ids used to come from a counter that started
/// at 2^32, which is where GPUI's entity ids are (slot index | slot version << 32, version 1 the first time a slot is
/// used). The n-th terminal tab could get the key of the entity in slot n, such as the About tab, and a close of the
/// live PROD tab then showed and acted on "Close “About MyXterm”?". The id is now an `EntityId` too, taken from
/// GPUI's one allocator: two tabs never share a key, and the id of an entity, once handed out, is never handed out
/// again (its slot's version changes when it is freed; GPUI's weak handles rely on that). The fixed keys of the
/// singleton tabs (0 to 3) are below every `EntityId`, whose version is never 0.
fn next_tab_uid(cx: &mut App) -> u64 {
    cx.new(|_| TabMark).entity_id().as_u64()
}

/// One terminal in a tab. A tab holds one or more panes (split view).
struct Pane {
    view: Entity<TerminalView>,
    session: Option<String>,
    /// Files panel bound to this pane's host for its lifetime (created on first use, or by itself: files_auto).
    files: Option<Entity<FilesPanel>>,
    /// The pane's SFTP connection (engine, queue, conflicts), shared by its Files dock and any Commander tab opened
    /// from it (FTP_COMMANDER_R1 M2).
    conn: Option<Entity<FileConn>>,
    /// Built-in-engine panes: the seat of the pane's connection, for Files over the same connection.
    link: Option<myxterm_sshterm::EngineLink>,
    /// The user toggled the Files dock on this pane ("Open Files automatically" mode only).
    dock: Option<bool>,
    /// What the automatic Files rule said when this pane opened or the user last acted on it (files_auto::decide).
    /// Written nowhere else: an SFTP answer never moves the dock under a running program (BUG-075).
    auto_dock: bool,
    /// Whether this pane receives its tab's multi-input (MULTI_HOST_SPLIT.md §2.1). Never saved.
    member: Member,
    /// The pane's PROD / ADMIN class when the workspace last looked: a class that rises takes a member out.
    guard: Guard,
    /// It is in a pod of a cluster that counts as production: PROD, whatever its session says (CONT-001).
    prod_cluster: bool,
}

impl Pane {
    /// Whether this is an open terminal of saved session `id`; one in a container of its host isn't (PROTO-104).
    /// Nor is a window of its tmux (TERM-113).
    fn is_session(&self, id: &str, cx: &App) -> bool {
        let v = self.view.read(cx);
        self.session.as_deref() == Some(id)
            && v.identity().container().is_none()
            && v.tmux().is_none()
    }
}

/// How a tab's panes are arranged (MobaXterm-style split layouts).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    /// Side by side.
    Columns,
    /// Stacked.
    Rows,
    /// Near-square grid (2×2, 3×2 …).
    Grid,
}

/// What the multi-input strip says: where typing in the focused pane goes. When that pane is not a receiving member
/// (a pane just split off, one the user excluded, PROD not included) its typing stays in it, and the strip says so
/// rather than counting a group the keyboard doesn't reach (Fable A1 review M3).
fn multi_input_sentence(focused_sends: bool, receiving: usize, n: usize) -> String {
    if focused_sends {
        trn!(
            safety,
            n = n,
            one = "MULTI-INPUT: typing goes to {receiving} of {n} pane",
            other = "MULTI-INPUT: typing goes to {receiving} of {n} panes",
            receiving = receiving
        )
    } else {
        trn!(
            safety,
            n = n,
            one = "MULTI-INPUT: typing in this pane stays here · {receiving} of {n} pane in the group",
            other = "MULTI-INPUT: typing in this pane stays here · {receiving} of {n} panes in the group",
            receiving = receiving
        )
    }
}

/// The Ready strip's sentence: "Multi-input ready · 1 of 4 signed in · 2 sign in in the terminal: check each before
/// Start · 1 waiting to sign in · 1 PROD/ADMIN (not included)". Signed in is said only on a positive fact (Fable MI-B
/// M1): a login inside the terminal (system OpenSSH, Telnet, serial) is the user's to check. Each count picks its
/// own plural form, and every part is a safety string (S7).
fn ready_strip_text(signs: &[crate::open_split::SignIn], guarded: usize) -> String {
    let (done, waiting, in_term) = crate::open_split::sign_in_counts(signs);
    let mut parts = vec![
        tr!(safety, "Multi-input ready").to_string(),
        trn!(
            safety,
            n = done,
            one = "{n} of {total} signed in",
            other = "{n} of {total} signed in",
            total = signs.len()
        ),
    ];
    if in_term > 0 {
        parts.push(trn!(
            safety,
            n = in_term,
            one = "{n} signs in in the terminal: check it before Start",
            other = "{n} sign in in the terminal: check each before Start"
        ));
    }
    if waiting > 0 {
        parts.push(trn!(
            safety,
            n = waiting,
            one = "{n} waiting to sign in",
            other = "{n} waiting to sign in"
        ));
    }
    if guarded > 0 {
        parts.push(trn!(
            safety,
            n = guarded,
            one = "{n} PROD/ADMIN (not included)",
            other = "{n} PROD/ADMIN (not included)"
        ));
    }
    parts.join(" \u{b7} ")
}

/// The passive plate on a pane that receives multi-input (translated, short: the identity strip says the rest).
fn receiving_plate() -> &'static str {
    tr!(
        safety,
        ctx = "plate over a pane that gets multi-input",
        "\u{25cf} MULTI-INPUT"
    )
}

/// The passive plate on a pane that doesn't, with its class (PROD, ADMIN) when that is why.
fn not_receiving_plate(tag: Option<&str>) -> String {
    match tag {
        Some(tag) => tr!(
            safety,
            ctx = "plate over a pane that does not get multi-input",
            "\u{25cb} NOT RECEIVING \u{b7} {tag}",
            tag = tag
        )
        .to_string(),
        None => tr!(
            safety,
            ctx = "plate over a pane that does not get multi-input",
            "\u{25cb} NOT RECEIVING"
        )
        .to_string(),
    }
}

/// The multi-input strip's text (MULTI_HOST_SPLIT.md §3b): where typing goes, then what is missing, then the PROD /
/// ADMIN hosts that are in (two named, the rest counted; the whole text is the strip's tooltip).
fn multi_input_strip_text(
    head: String,
    signing: usize,
    (out_prod, out_admin): (usize, usize),
    (in_prod, in_admin): (usize, usize),
    guarded_in: &[String],
) -> String {
    let mut parts = vec![head];
    if signing > 0 {
        parts.push(trn!(
            safety,
            n = signing,
            one = "{n} signing in",
            other = "{n} signing in"
        ));
    }
    if out_prod > 0 {
        parts.push(trn!(
            safety,
            n = out_prod,
            one = "{n} PROD not included",
            other = "{n} PROD not included"
        ));
    }
    if out_admin > 0 {
        parts.push(trn!(
            safety,
            n = out_admin,
            one = "{n} {tag} not included",
            other = "{n} {tag} not included",
            tag = crate::admin::TAG
        ));
    }
    if !guarded_in.is_empty() {
        let tag = match (in_prod > 0, in_admin > 0) {
            (true, true) => format!("PROD/{}", crate::admin::TAG), // l10n: not-ui plate words
            (false, true) => crate::admin::TAG.to_string(),
            _ => "PROD".to_string(), // l10n: not-ui the PROD plate's word
        };
        let shown = guarded_in
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let rest = guarded_in.len().saturating_sub(2);
        let hosts = if rest > 0 {
            format!("{shown} +{rest}")
        } else {
            shown
        };
        parts.push(tr!(
            safety,
            ctx = "multi-input strip: PROD hosts that receive typing",
            "incl. {tag}: {hosts}",
            tag = tag,
            hosts = hosts
        ));
    }
    parts.join(" \u{b7} ")
}

/// Include on a pane that can't take input now (signing in, ended, locked): it stays out.
fn cant_take_input() -> &'static str {
    tr!(
        safety,
        "This pane can't take input now (signing in, ended or locked), so it stays out of multi-input."
    )
}

/// Panes per tab; beyond this a split is refused (each pane is a PTY + connection).
const MAX_PANES: usize = 9;

/// The order a tab's tooltip lists its panes (MULTI_HOST_SPLIT.md §2.6, Fable MI-B S8): the PROD ones (`prod[i]`)
/// first, each group in pane order.
fn prod_first(prod: &[bool]) -> SmallVec<[usize; MAX_PANES]> {
    let mut order: SmallVec<[usize; MAX_PANES]> = (0..prod.len()).collect();
    order.sort_by_key(|&i| !prod[i]);
    order
}

struct TermTab {
    /// Stable identity for the tab-recency list (see `next_tab_uid`).
    uid: u64,
    /// Counts up with every tab, for "which of two is older": `uid` can't tell, GPUI reuses freed slots.
    opened: u64,
    panes: Vec<Pane>,
    focused: usize,
    layout: Layout,
    /// Multi-input: keystrokes and pastes in a member pane go to every other member of this tab (each pane's
    /// `member`; PROD and ADMIN panes only when included, UI_SPEC §5). Never saved.
    broadcast: Broadcast,
    /// Split sizes (APP_REVIEW_R1 #4). In memory with the tab: saved workspaces keep the layout, not the sizes.
    splits: Splits,
    /// The pane area's size in px from the last frame (written at prepaint), for keyboard resize limits and the
    /// 80-column check.
    area: std::rc::Rc<std::cell::Cell<Option<(f32, f32)>>>,
    /// The "narrower than 80 columns" note was shown for this tab (UI_SPEC §1: warn once).
    narrow_warned: bool,
    /// The tmux window this tab shows (TERM-113): its panes are placed by tmux.
    tmux: Option<tmux_tabs::Shown>,
}

/// A tab's title with its number among the tabs on the same host: "sw-1", "sw-1 (2)".
fn twin_title(title: String, n: usize) -> String {
    if n > 1 {
        format!("{title} ({n})") // l10n: not-ui a number
    } else {
        title
    }
}

/// Panes per row for `n` panes in `layout`.
fn layout_cols(layout: Layout, n: usize) -> usize {
    match layout {
        Layout::Columns => n,
        Layout::Rows => 1,
        Layout::Grid => (n as f32).sqrt().ceil() as usize,
    }
    .max(1)
}

impl TermTab {
    /// A tab of `panes` in `layout` with equal split sizes and multi-input off.
    fn new(uid: u64, panes: Vec<Pane>, focused: usize, layout: Layout) -> Self {
        static OPENED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut t = Self {
            uid,
            opened: OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            panes,
            focused,
            layout,
            broadcast: Broadcast::Off,
            splits: Splits::default(),
            area: Default::default(),
            narrow_warned: false,
            tmux: None,
        };
        t.fit_splits();
        t
    }

    /// A new tab with one pane.
    fn single(pane: Pane, cx: &mut App) -> Self {
        Self::new(next_tab_uid(cx), vec![pane], 0, Layout::Columns)
    }

    /// Panes per row in the current layout.
    fn cols(&self) -> usize {
        layout_cols(self.layout, self.panes.len())
    }

    /// Makes the split sizes belong to the current arrangement (equal shares if it changed some other way).
    fn fit_splits(&mut self) {
        let (cols, n) = (self.cols(), self.panes.len());
        self.splits.fit(cols, n);
    }

    fn pane(&self) -> &Pane {
        &self.panes[self.focused.min(self.panes.len() - 1)]
    }

    fn pane_mut(&mut self) -> &mut Pane {
        let i = self.focused.min(self.panes.len() - 1);
        &mut self.panes[i]
    }
}

enum Tab {
    Home,
    Terminal(TermTab),
    About(Entity<AboutView>),
    Help(Entity<crate::help_view::HelpView>),
    Credentials(Entity<CredentialsView>),
    Tunnels(Entity<TunnelsView>),
    NetTools(Entity<NettoolsView>),
    /// SSH keys, agent and known hosts (SSH-014, SSH-111).
    Keys(Entity<KeysView>),
    /// Run command on hosts (AUTO-002): one tab; a run never blocks the window.
    RunOn(Entity<RunOnView>),
    /// The Settings page (APP-007), rendered by the workspace (it owns the settings).
    Settings,
    /// Two-panel Commander over an SSH tab's connection (SFTP-005).
    Commander(Entity<CommanderView>),
    /// A remote file to look at (SFTP-004): read into memory over an SSH tab's connection.
    Preview(Entity<crate::preview_view::PreviewView>),
    /// A remote desktop in a tab (PROTO-003, experimental): one helper process per tab.
    Rdp(Entity<crate::rdp_view::RdpView>),
    /// VNC in a tab (PROTO-004): one helper process per tab, like RDP.
    Vnc(Entity<crate::vnc_view::VncView>),
    /// A web session's page (PROTO-008): the system engine beneath GPUI; cold until its own press (W13).
    Web(Entity<crate::web_tab::WebTab>),
    /// The Updates page (UPD-001/002), rendered by the workspace (it owns the updater).
    Updates,
    /// A saved tab that has not connected yet (WS-001 cold tabs): identity and layout only, no process, no socket.
    Cold(workspaces_view::ColdTab),
    /// The Workspaces page (WS-001), rendered by the workspace (it owns the saved workspaces).
    Workspaces,
    /// An agent tab (MCP-001 step 3c): one client's requests for one profile, opened in the background.
    #[cfg(feature = "agents")]
    Agent(Entity<crate::agent_tab_view::AgentTabView>),
    /// The AI agents page (MCP-001 step 3d), rendered by the workspace (it owns the agent service).
    #[cfg(feature = "agents")]
    AgentsPage,
}

/// The last component of a working directory for a tab title: `~` for the home directory, `/` for the root.
fn dir_label(path: &str, home: Option<&str>) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".into();
    }
    if home.is_some_and(|h| h.trim_end_matches('/') == trimmed) {
        return "~".into();
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_string()
}

impl Tab {
    /// Stable key for the tab-recency list.
    fn key(&self) -> u64 {
        match self {
            Tab::Home => 0,
            Tab::Settings => 1,
            Tab::Updates => 2,
            Tab::Workspaces => 3,
            Tab::Cold(t) => t.uid,
            Tab::Terminal(t) => t.uid,
            Tab::About(v) => v.entity_id().as_u64(),
            Tab::Help(v) => v.entity_id().as_u64(),
            Tab::Credentials(v) => v.entity_id().as_u64(),
            Tab::Tunnels(v) => v.entity_id().as_u64(),
            Tab::NetTools(v) => v.entity_id().as_u64(),
            Tab::Keys(v) => v.entity_id().as_u64(),
            Tab::RunOn(v) => v.entity_id().as_u64(),
            Tab::Commander(v) => v.entity_id().as_u64(),
            Tab::Preview(v) => v.entity_id().as_u64(),
            Tab::Rdp(v) => v.entity_id().as_u64(),
            Tab::Vnc(v) => v.entity_id().as_u64(),
            #[cfg(feature = "agents")]
            Tab::Agent(v) => v.entity_id().as_u64(),
            #[cfg(feature = "agents")]
            Tab::AgentsPage => 4,
            Tab::Web(v) => v.entity_id().as_u64(),
        }
    }

    /// Title of a tool tab (terminal tabs: `Workspace::tab_title`, which knows session names).
    fn tool_title(&self, cx: &App) -> String {
        match self {
            Tab::Terminal(t) => t.pane().view.read(cx).title().to_string(),
            Tab::About(_) => tr!(ctx = "tab title", "About MyXterm").into(),
            Tab::Help(_) => tr!(ctx = "tab title", "Help").into(),
            Tab::Credentials(_) => tr!(ctx = "tab title", "Credentials").into(),
            Tab::Tunnels(_) => tr!(ctx = "tab title", "Tunnels").into(),
            Tab::NetTools(_) => tr!(ctx = "tab title", "Network tools").into(),
            Tab::Keys(_) => tr!(ctx = "tab title", "SSH keys").into(),
            Tab::RunOn(_) => tr!(ctx = "tab title", "Run on hosts").into(),
            Tab::Settings => tr!(ctx = "tab title", "Settings").into(),
            Tab::Updates => tr!(ctx = "tab title", "Updates").into(),
            Tab::Workspaces => tr!(ctx = "tab title", "Workspaces").into(),
            Tab::Cold(_) => tr!(ctx = "tab title", "Not connected").into(),
            Tab::Commander(v) => v.read(cx).title(),
            Tab::Preview(v) => v.read(cx).title(),
            Tab::Rdp(v) => v.read(cx).title(),
            Tab::Vnc(v) => v.read(cx).title(),
            #[cfg(feature = "agents")]
            Tab::Agent(v) => v.read(cx).title(),
            #[cfg(feature = "agents")]
            Tab::AgentsPage => tr!(ctx = "tab title", "AI agents").into(),
            Tab::Web(v) => v.read(cx).title(),
            Tab::Home => tr!(ctx = "tab title", "Hosts").into(),
        }
    }

    fn view(&self) -> Option<AnyView> {
        match self {
            Tab::About(v) => Some(v.clone().into()),
            Tab::Help(v) => Some(v.clone().into()),
            Tab::Credentials(v) => Some(v.clone().into()),
            Tab::Tunnels(v) => Some(v.clone().into()),
            Tab::NetTools(v) => Some(v.clone().into()),
            Tab::Keys(v) => Some(v.clone().into()),
            Tab::RunOn(v) => Some(v.clone().into()),
            Tab::Settings | Tab::Updates | Tab::Workspaces | Tab::Cold(_) => None,
            Tab::Commander(v) => Some(v.clone().into()),
            Tab::Preview(v) => Some(v.clone().into()),
            Tab::Rdp(v) => Some(v.clone().into()),
            Tab::Vnc(v) => Some(v.clone().into()),
            #[cfg(feature = "agents")]
            Tab::Agent(v) => Some(v.clone().into()),
            #[cfg(feature = "agents")]
            Tab::AgentsPage => None,
            Tab::Web(v) => Some(v.clone().into()),
            Tab::Terminal(_) | Tab::Home => None,
        }
    }

    fn icon(&self, cx: &App) -> &'static str {
        match self {
            Tab::Home => "home",
            Tab::About(_) => "info",
            Tab::Help(_) => "file",
            Tab::Credentials(_) => "key",
            Tab::Tunnels(_) => "link",
            Tab::NetTools(_) => "globe",
            Tab::Keys(_) => "lock",
            Tab::RunOn(_) => "server",
            Tab::Settings => "gear",
            Tab::Updates => "arrow-down",
            Tab::Workspaces => "grid",
            Tab::Cold(t) => t.icon,
            Tab::Commander(v) => v.read(cx).own_kind(cx).map_or("columns", kind_icon),
            Tab::Preview(_) => "eye",
            Tab::Rdp(_) => kind_icon(Kind::Rdp),
            Tab::Vnc(_) => kind_icon(Kind::Vnc),
            #[cfg(feature = "agents")]
            Tab::Agent(_) => "server",
            #[cfg(feature = "agents")]
            Tab::AgentsPage => "server",
            Tab::Web(_) => kind_icon(Kind::Web),
            Tab::Terminal(t) if t.panes.len() > 1 => "grid",
            // The focused pane's kind, in the same glyph family as the sidebar (SESSION_TREE_R1 §3.3).
            Tab::Terminal(t) => match t.pane().view.read(cx).identity() {
                Identity::Local { .. } => kind_icon(Kind::Local),
                i if i
                    .container()
                    .is_some_and(|p| p.what == myxterm_containers::What::Logs) =>
                {
                    "list"
                }
                Identity::Ssh(t) if t.container.is_some() => "dev-container",
                Identity::Pod { .. } => "dev-container",
                Identity::Ssh(_) => kind_icon(Kind::Ssh),
                Identity::Serial { .. } => kind_icon(Kind::Serial),
                Identity::Telnet { .. } => kind_icon(Kind::Telnet),
                Identity::Mosh { .. } => kind_icon(Kind::Mosh),
            },
        }
    }
}

/// What a right-click menu acts on.
#[derive(Clone)]
enum MenuTarget {
    Session(String),
    Folder(Vec<String>),
    /// The "Import" button's source picker.
    Import,
    /// One menu of the menu bar (index into `palette::MENUS`): its commands with their shortcuts.
    Menu(usize),
    /// The menu titles folded into ☰ when the window is too narrow for them.
    Menus,
    /// The command bar's "»": the buttons from this index on, which didn't fit.
    Overflow(usize),
    /// The command bar's theme picker (owner request: light/dark one click away).
    Theme,
    /// A tab's right-click menu, by the tab's key (`Tab::key`), never its position (TAB_MENU_R1 M1): a tab opened or
    /// closed while the menu is up can't retarget it to another host.
    Tab(u64),
    /// The tab strip's empty area and the Hosts tab: new terminal / session / connect.
    Strip,
    /// The "+" button's menu (issue #356): the strip's commands and these recent saved sessions (ids, captured when
    /// the menu opened, so a session opened meanwhile can't shift a row onto another host).
    Plus(Vec<String>),
    /// Issue #391: a terminal pane's right-click menu, by the pane's entity (never "the focused pane": a click
    /// elsewhere while the menu is up can't retarget it to another host).
    Pane(gpui::EntityId),
    /// The Files list's right-click menu: that panel, and what was selected when it opened.
    Files(gpui::WeakEntity<FilesPanel>, crate::files_menu::MenuFor),
}

/// The commands [`Workspace::command_checked`] can answer "on" for.
const CHECKED_COMMANDS: [&str; 19] = [
    "a-copy-mode",
    "a-lock-title",
    "a-watch",
    "a-sidebar",
    "a-files",
    "a-files-auto",
    "a-history-panel",
    "a-monitor-panel",
    "a-snippets-panel",
    "a-line-times",
    "a-long-lines",
    "a-bar-pin",
    "a-bar-labels",
    "a-multi",
    "a-log",
    "a-theme-system",
    "a-theme-dark",
    "a-theme-light",
    "a-theme-hc",
];

/// Issue #391: a terminal pane's right-click menu: (palette command, row id), `None` for a separator. Labels,
/// icons and shortcuts come from the command itself, so the menu and the palette can't disagree.
const PANE_MENU: [Option<(&str, &str)>; 16] = [
    Some(("a-copy", "pm-copy")),
    Some(("a-paste", "pm-paste")),
    None,
    Some(("a-find", "pm-find")),
    Some(("a-save-out", "pm-save")),
    None,
    // Destructive, so in a group of its own (not next to Save output).
    Some(("a-clear", "pm-clear")),
    None,
    Some(("a-split-r", "pm-split-r")),
    Some(("a-split-d", "pm-split-d")),
    // Issue #457: also with the strip's own buttons gone in a narrow pane.
    Some(("a-pane-to-tab", "pm-to-tab")),
    None,
    Some(("a-long-lines", "pm-long")),
    Some(("a-term-scheme", "pm-scheme")),
    None,
    Some(("a-close", "pm-close")),
];

/// DES-007 §5.1.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

#[derive(Clone, Copy)]
pub(crate) enum ImportSource {
    MobaXterm,
    Putty,
    SecureCrt,
    Xshell,
    WindTerm,
    Csv,
    /// "Other programs…": the file or folder says by its content which program wrote it.
    Other,
    Kitty,
    SuperPutty,
    MRemoteNg,
    Remmina,
    Tabby,
    Electerm,
    Rdp,
    RdcMan,
}

impl ImportSource {
    fn name(self) -> &'static str {
        match self {
            ImportSource::MobaXterm => "MobaXterm",
            ImportSource::Putty => "PuTTY",
            ImportSource::SecureCrt => "SecureCRT",
            ImportSource::Xshell => "Xshell", // l10n: not-ui product name
            ImportSource::WindTerm => "WindTerm",
            ImportSource::Csv => tr!("CSV table"),
            ImportSource::Other => tr!("another program"),
            ImportSource::Kitty => "KiTTY",
            ImportSource::SuperPutty => "SuperPuTTY",
            ImportSource::MRemoteNg => "mRemoteNG",
            ImportSource::Remmina => "Remmina", // l10n: not-ui product name
            ImportSource::Tabby => "Tabby",     // l10n: not-ui product name
            ImportSource::Electerm => "electerm",
            ImportSource::Rdp => tr!("Remote Desktop files"),
            ImportSource::RdcMan => "RDCMan", // l10n: not-ui product name
        }
    }
}

struct ContextMenu {
    target: MenuTarget,
    at: gpui::Point<gpui::Pixels>,
    /// Issue #335 (Fable M9, B1): the pane whose PROD SOCKS row was pressed once, and when. It lives in the open
    /// menu, so every way the menu closes or reopens drops it; the next act in the menu, a section change or the
    /// keyboard cursor leaving the row drops it too.
    armed: Option<ProxyArm>,
    /// The window it is drawn in (Fable M6).
    win: strips::WinId,
}

/// A PROD "Open a SOCKS proxy" row pressed once (issue #335).
#[derive(Clone, Copy, Debug)]
pub(super) struct ProxyArm {
    pub pane: u64,
    pub at: std::time::Instant,
    /// A key was released since it was armed (a click counts as released). A key press opens the proxy only after
    /// one: X11 marks no key repeat as held, and its repeat delay is longer than the 500 ms guard (Fable N1).
    pub released: bool,
}

/// An inline tab rename in progress (Enter commits, Esc cancels, leaving the field commits; empty restores the
/// automatic title).
struct TabRename {
    key: u64,
    input: Entity<TextInput>,
    _blur: gpui::Subscription,
}

pub struct Workspace {
    tabs: strips::Tabs,
    editor: Option<Entity<SessionEditor>>,
    /// The first press of a two-step multi-input include (PROD / ADMIN), for one tab and one target only
    /// (MULTI_HOST_SPLIT.md §2.4). Replaces a workspace-wide flag that let an arm in one tab include in another.
    armed: Option<multi_input::Arm>,
    /// Clears `armed` 10 s after it was set; exists only while armed.
    arm_timer: Option<gpui::Task<()>>,
    /// Where the strip's "Include all PROD/ADMIN" control was last drawn (`None` when it isn't): a press there is its
    /// own, never "another press" that clears the arm it confirms.
    mi_all_hitbox: std::rc::Rc<std::cell::RefCell<Option<gpui::Hitbox>>>,
    /// Tabs waiting for "close anyway?" because they hold live sessions, by key (TAB_MENU_R1 M1: resolved when the
    /// sheet is answered, so a tab opened or closed meanwhile never shifts the close onto another tab).
    pending_close: Option<Vec<u64>>,
    /// Issue #342 (Fable M6): the window whose close sheet, palette or tab menu is open. These are single slots; a
    /// request for one from another window while it is taken is refused, and the window holding it comes forward.
    sheet_win: strips::WinId,
    /// The close sheet asks about closing this detached window (three buttons: Cancel, Move tabs to main window,
    /// Close), not about tabs.
    pending_window: Option<strips::WinId>,
    /// In that sheet, "Move tabs to main window" is the selected button.
    close_on_move: bool,
    /// The next detached window's `WinId`.
    next_win: u64,
    /// A dialog only the main window shows was open after the last change (`raise_main_for_sheet`).
    main_sheet_open: bool,
    /// Issue #342 (Fable M-1): the window the Command history sheet was asked in. It is drawn and has the keyboard
    /// there, never in another window.
    history_win: strips::WinId,
    /// The tunnel manager outlives its tab: closing the tab never stops running tunnels.
    tunnels: Option<Entity<TunnelsView>>,
    /// RDP/VNC launcher (SESS-111), created on first use; owns the tunnels it starts.
    desktops: Option<Entity<crate::remote_desktop::Launcher>>,
    /// Web sessions (PROTO-008): the PROD-over-HTTP arming of Open. Web pages open only in MyXterm's own tabs.
    web: crate::web_session::Opener,
    /// Live web pages, most recently shown first (tab review W14: at most `myxterm_webview::MAX_LIVE`).
    web_live: myxterm_webview::LiveSet,
    /// Whether this build shows web pages in tabs (macOS; tests set it either way). Elsewhere a web tab says so (W12).
    pub(crate) web_supported: bool,
    /// "RDP client" in Settings (PROTO-003): the built-in tab (default) or the system app; a session can override it.
    rdp_client: crate::app_settings::RdpClient,
    /// "VNC client" in Settings (PROTO-004): the system app (default) or the built-in tab; a session can override it.
    vnc_client: crate::app_settings::VncClient,
    rdp_clipboard: bool,
    /// "Windows key in RDP tabs" (issue #462).
    rdp_win_key: bool,
    /// "Sharp RDP picture on scaled displays" (issue #354).
    rdp_sharp: crate::app_settings::RdpSharp,
    /// "Option as Meta" in Settings (S14.02); the terminals read the app-wide copy in `terminal_view`.
    pub(crate) option_as_meta: crate::app_settings::OptionAsMeta,
    /// Saved session id of each RDP tab (by view entity).
    rdp_ids: std::collections::HashMap<gpui::EntityId, String>,
    /// The saved session each VNC tab shows.
    vnc_ids: std::collections::HashMap<gpui::EntityId, String>,
    /// Which saved session each web tab shows.
    web_ids: std::collections::HashMap<gpui::EntityId, String>,
    /// The saved session of each FTP or S3 tab (a Commander with a connection of its own).
    files_ids: std::collections::HashMap<gpui::EntityId, String>,
    /// The pending close is a quit (⌘Q / Ctrl+Shift+Q with live sessions).
    pending_quit: bool,
    /// Settings > Backups, and the restore it prepares.
    pub(super) backups: backup_page::Backups,
    /// Sync through a folder (SYNC-001).
    pub(super) syncs: sync_run::SyncState,
    pub(super) teams: teams_run::Teams,
    pub(super) teams_page: teams_page::Page,
    pub(super) reach: reach_view::Reach,
    pub(super) last: last_view::LastUse,
    pub(super) removed: removed_page::Removed,
    /// The close sheet went away by itself (every tab it was about closed): the next frame gives the keyboard back
    /// to the active tab if the sheet still had it.
    close_refocus: bool,
    /// The one box (⌘K / Ctrl+Shift+K, alias ⌘⇧P): open tabs, hosts, commands and user@host in one fuzzy list.
    palette: Option<PaletteState>,
    /// Hosts tab layout: Some(true) = list, Some(false) = cards, None = automatic (list above 200 hosts).
    home_list: Option<bool>,
    /// The Hosts page's rows for the current store and filter (sorted once per store change, never per frame).
    home_order: std::cell::RefCell<crate::host_index::HomeOrder>,
    /// Where the Hosts page's card column and list are scrolled: PageUp / PageDown in the search box move them (BUG-080).
    home_scroll: gpui::ScrollHandle,
    /// Tab to a host out of sight scrolls to it.
    home_watch: crate::reveal::Watch,
    /// The Settings, Updates and Workspaces pages' scroll positions and scrollbars (BUG-098, BUG-110).
    pub(super) settings_scroll: crate::page_scroll::PageScroll,
    pub(super) updates_scroll: crate::page_scroll::PageScroll,
    pub(super) workspaces_scroll: crate::page_scroll::PageScroll,
    home_list_scroll: gpui::UniformListScrollHandle,
    /// The palette's host texts and the scored hosts of its last query (scored once per keystroke).
    palette_hosts: std::cell::RefCell<crate::host_index::PaletteHosts>,
    theme_choice: crate::app_settings::ThemeChoice,
    /// Command bar (DES-006): a layout row when pinned; when unpinned it takes no space and shows as an
    /// overlay only on an explicit request (`bar_peek`), so it never resizes a terminal.
    bar_pinned: bool,
    bar_labels: bool,
    bar_peek: bool,
    /// Mouse went down on the bar's empty space: the next move starts a window drag.
    drag_armed: bool,
    /// Label widths measured once with the UI font (overflow decisions use real text widths).
    bar_metrics: Option<command_bar::Metrics>,
    /// Recently opened session ids, newest first (Hosts page "Recent"; saved in settings.toml).
    recent: Vec<String>,
    /// Tab keys (`Tab::key`), most recently activated first: the palette's "Open tabs" order.
    tab_mru: Vec<u64>,
    /// The last focus move was Tab / Shift+Tab: inputs then show the full focus ring, not only the accent border
    /// (design review R3 C5: an input focused automatically on tab activation stays quiet).
    tab_nav: bool,
    /// The Settings page's search field (created when the page first opens).
    settings_search: Option<Entity<TextInput>>,
    /// Settings: the section shown and the row a link led to.
    settings_nav: settings_nav::SettingsNav,
    /// Settings whose whole help is shown ("More").
    settings_help: std::collections::HashSet<&'static str>,
    /// Settings > Hosts > Environment labels (discussion #86).
    envl: env_labels_page::EnvLabelsState,
    /// Settings > Keyboard (APP-009).
    keys_page: keys_page::KeysPage,
    close_focus: FocusHandle,
    /// Which close-dialog button the keyboard is on: false = Cancel (the default), true = Close.
    close_on_confirm: bool,
    /// A single live pane of a split tab waiting for "close anyway?".
    pending_pane: Option<Entity<TerminalView>>,
    /// Files edited in a local editor with changes not uploaded: the close / quit card (SFTP-006, R1 M8).
    edits_guard: Option<edit_guard::EditsGuard>,
    /// The card was answered: the close or quit it held goes on once without asking again.
    edits_guard_passed: bool,
    /// `request_quit` runs for the window's close button (not Quit): the card then closes just this window.
    closing_window: bool,
    /// Settings › Files › Edit with (created when the page first opens).
    edit_with_input: Option<Entity<TextInput>>,
    /// The rows of "another editor for some file types" (issue #437), as typed.
    edit_rules: Vec<edit_guard::EditRuleRow>,
    /// Settings › Files › Download folder (issue #337).
    download_folder_input: Option<Entity<TextInput>>,
    /// A split divider being dragged (APP_REVIEW_R1 #4); its tab's terminals hold their size until it settles.
    split_drag: Option<pane_split::SplitDrag>,
    /// A tab being dragged (issue #213: it can join the tab on screen).
    tab_drag: Option<tab_split_drag::TabDrag>,
    menu: Option<ContextMenu>,
    /// The tab and strip menus own the keyboard while open (TAB_MENU_R1 M3): this is their focus, and
    /// `menu_return` is what had focus before, given back exactly on Esc, click-out or a row that stays here.
    menu_focus: FocusHandle,
    menu_return: Option<FocusHandle>,
    /// Keyboard row of the tab / strip menu (Up/Down, Enter); `None` after a right-click until an arrow key.
    menu_cursor: Option<usize>,
    /// Issue #391: which rows of the open pane menu do something, read when it opens (not per frame).
    pane_menu_on: [bool; PANE_MENU.len()],
    /// The tab menu shows its "Close other tabs" section (all others / left / right) instead of its rows.
    menu_section: crate::tab_menu::Section,
    /// The open menu's saved session signs in with a stored login password (session id): "Change saved password…"
    /// is offered. Read from the credential index once when the menu opens, never per frame.
    menu_password: Option<String>,
    /// "Change saved password…" without the editor (tab menu, session tree), and what had focus before it.
    /// "Passwords from MobaXterm" after an import (VAULT-103), and what had the keyboard before it.
    moba_sheet: Option<(
        Entity<crate::moba_passwords::MobaSheet>,
        Option<FocusHandle>,
    )>,
    pw_sheet: Option<(
        Entity<crate::password_change::PasswordSheet>,
        Option<FocusHandle>,
    )>,
    /// TERM-125: the Command history sheet, and what had focus before it.
    history_sheet: Option<(
        Entity<crate::cmd_history::HistorySheet>,
        Option<FocusHandle>,
    )>,
    /// The close sheet is a Disconnect confirmation for the one tab in `pending_close` (the tab stays).
    pending_disconnect: bool,
    /// The close sheet asks whether to end the tmux window of the one tab in `pending_close` (TERM-113).
    pending_tmux_kill: bool,
    /// The pane whose Reconnect button asked for that Disconnect: it connects again once the user agreed (BUG-268).
    reconnect_after: Option<Entity<TerminalView>>,
    /// Where each drawn tab pill is (for the keyboard route: the menu opens under the tab).
    tab_bounds:
        std::rc::Rc<std::cell::RefCell<std::collections::HashMap<u64, gpui::Bounds<gpui::Pixels>>>>,
    /// Custom tab titles (Rename tab…), for the tab's life only. The pill shows it; everything that identifies a host
    /// (PROD plate, band, tooltip, close sheet, identity strip) keeps the real names (TAB_MENU_R1 M7).
    tab_names: std::collections::HashMap<u64, String>,
    /// Background tabs with output since they were last shown (issue #322): their pill says so until shown.
    new_output: std::collections::HashSet<u64>,
    /// Long commands that ended, programs that wait, panes that went quiet (TERM-145).
    alerts: pane_alerts::PaneAlerts,
    /// Settings > Terminal: what a bell does, for sessions without a choice of their own.
    bell: myxterm_sessions::terminal::BellMode,
    /// Settings > Terminal: mark the tab, from how many seconds on, and tell the system too.
    alert_mark: bool,
    alert_after: u16,
    alert_notify: bool,
    /// The tab being renamed inline in its pill.
    renaming: Option<TabRename>,
    /// Workspaces, cold tabs and bulk connect (WS-001, SESS-102): workspaces_view.rs.
    wsp: workspaces_view::WsState,
    /// Settings → Workspaces (see `app_settings::Settings`).
    restore_last: bool,
    /// Setting "Recent hosts shown" (0: the Hosts page has no Recent group).
    home_recent: usize,
    connect_restored: bool,
    tab_history: bool,
    /// TERM-101: the drop-down terminal, its settings and its key.
    drop: drop_terminal::DropTerminal,
    open_many_cold: bool,
    /// Settings > Hosts > "One-click SOCKS proxy on PROD" (issue #335): ask twice (true) or off.
    pub(super) prod_socks_proxy: bool,
    /// Settings → Workspaces → "Reconnect lost sessions automatically" (issue #327). Off by default; a policy can only
    /// keep it off.
    auto_reconnect: bool,
    /// Settings > Hosts > "Ask for the user name of a typed host" (issue #465).
    ask_quick_user: bool,
    /// The names that signed in on hosts that ask, in this run.
    who_names: crate::who::Names,
    /// "Always type the fingerprint" (host_key_rule.rs).
    always_type_fingerprint: bool,
    offline: bool,
    /// The automatic reconnect's scheduler and its one timer (workspace_auto.rs).
    auto: workspace_auto::AutoState,
    /// Settings → Terminal (TERM-126): the stored font, size and scheme, and the page's controls.
    term_look: term_settings::TermLook,
    term_ui: term_settings::TermUi,
    /// The tabs of each window, in `tabs` order: the main window's first (issue #342, strips.rs).
    strips: Vec<strips::Strip>,
    /// A warning or error (stays until dismissed). Confirmations go to `info` and become toasts.
    banner: Option<String>,
    /// The banners the notification center already has.
    banners_kept: [Option<String>; 2],
    sheet: Option<notices::OpenSheet>,
    /// The banner about a VNC viewer that couldn't be started, while it may be shown: a new viewer in Settings takes
    /// it away (issue #422).
    viewer_banner: Option<String>,
    /// A problem with the app's own files found at start (damaged preferences, F-SEC-2): its own bar, which later
    /// banners never replace; it stays until dismissed.
    data_notice: Option<String>,
    /// The last run ended with a panic: where its report is. Its own quiet bar, shown once, until dismissed.
    crash_notice: Option<std::path::PathBuf>,
    /// A confirmation ("Moved to …"): shown as a toast, never as a banner.
    info: Option<String>,
    toasts: Vec<toasts::Toast>,
    toast_seq: u64,
    /// The toast under the pointer (its timer waits).
    toast_hover: Option<u64>,
    /// The window is active (the update toast's time counts only then).
    win_active: bool,
    /// The update toast's one-shot timer (none while it is paused).
    update_toast_timer: Option<gpui::Task<()>>,
    /// Saved sessions deleted while open in a tab: the tab keeps their identity (environment, PROD guards).
    detached: Vec<Entry>,
    /// What the open panes' PROD state was last derived from ([`Self::sync_safety`]).
    safety_seen: Option<SafetySeen>,
    /// The sessions-file revision the credential usage counts were last taken from (BUG-089).
    usage_seen: Option<u64>,
    /// Demo mode (invented inventory): shown as a DEMO plate in the status bar.
    demo: bool,
    focus: FocusHandle,
    sidebar_open: bool,
    /// The sidebar's width the user dragged (issue #448); `None` = the default, which follows the window.
    sidebar_width: Option<f32>,
    /// The sidebar is on the window's right (issue #448).
    sidebar_right: bool,
    /// The Commands panel under the session tree (issue #202).
    history: sidebar_history::HistoryPanel,
    /// Its other half: the load of the host in front (MON-001).
    monitor: sidebar_monitor::MonitorPanel,
    /// "tmux sessions…" while it is open (SSH-108).
    tmux_pick: Option<tmux_view::TmuxPick>,
    /// The tmux sessions open as tabs (TERM-113).
    tmux: Vec<tmux_tabs::Group>,
    paste_pick: Option<paste_history::PastePick>,
    /// "Containers of this host…" while it is open (PROTO-104).
    containers: Option<containers_view::OpenList>,
    /// "Connection details" while it is open (SSH-002).
    conn_details: Option<conn_details_view::OpenDetails>,
    /// The host the list asks instead of a tab's own.
    #[cfg(test)]
    containers_fake: Option<std::sync::Arc<dyn myxterm_files::Channels>>,
    /// And its third: saved commands (AUTO-001).
    snip: sidebar_snippets::SnippetsPanel,
    monitor_not: Vec<String>,
    monitor_prod: bool,
    /// Figures of the host in front in the status bar.
    monitor_bar: bool,
    /// The sidebar's edge is being dragged: terminals keep their grid size until it ends.
    sidebar_drag: bool,
    files_open: bool,
    /// "Open Files automatically" (files_auto).
    files_auto: bool,
    /// Issue #335: the tab that runs each saved session's forwards (one owner; gone when its view is).
    forward_owner: std::collections::HashMap<String, gpui::WeakEntity<TerminalView>>,
    /// Network listeners the user allowed on this machine (session_forwards::Consent).
    forward_consent: crate::session_forwards::Consent,
    /// PROD sessions whose network listeners the user allowed for this app run.
    forward_prod_allowed: std::collections::HashSet<String>,
    /// Ids of the saved sessions whose server had SFTP the last time it answered: their tabs open with the Files
    /// column already in place (files_auto, BUG-075).
    files_seen: Vec<String>,
    /// The user closed the Files dock by hand last time (issue #212 item 5; files_auto::dock_open). Saved.
    files_hidden: bool,
    /// Keyword highlighting of terminal output (TERM-015), app-wide.
    highlight: bool,
    /// The Rich highlighting profile (ENV_COLOUR_R1 §4.2), app-wide.
    highlight_rich: bool,
    highlight_rules: Vec<crate::app_settings::HighlightRule>,
    external_tools: Vec<crate::app_settings::ExternalTool>,
    /// "Copy on select" and "Paste with the mouse" (TERM-124), app-wide, both off by default.
    copy_on_select: bool,
    /// Issue #391: the I-beam pointer over terminal text.
    text_pointer: bool,
    /// TERM-146: long lines without wrapping, for panes without a switch of their own.
    long_lines: bool,
    mouse_paste: crate::app_settings::MousePaste,
    /// "Command suggestions" (TERM-147).
    suggestions: crate::app_settings::CommandSuggestions,
    /// "Allow right-click paste in PROD tabs" (issue #467), and whether its row asks to confirm right now.
    prod_right_paste: bool,
    prod_right_paste_ask: Option<std::time::Instant>,
    /// The keyboard of that row: its switch, then the question's Cancel.
    prod_right_paste_focus: gpui::FocusHandle,
    /// "New tab button" (issue #356): what a click on "+" opens, and the saved session for `PlusOpens::Saved`.
    plus_opens: crate::app_settings::PlusOpens,
    plus_session: Option<String>,
    /// Settings › Workspaces › Tab width (issue #358).
    tab_width: crate::app_settings::TabWidth,
    /// Settings > Workspaces: whose title the tabs show.
    title_from: myxterm_sessions::terminal::TabTitle,
    /// The one-time "running as administrator" note was shown (issue #360 M6).
    elevated_note_shown: bool,
    /// The App Store edition's window was shown at a first start (MAS-001).
    edition_note_shown: bool,
    /// The AI agents master switch (MCP-001); acted on only with the `agents` feature.
    agents_enabled: bool,
    /// Agent tabs and the requests waiting in them (MCP-001 step 3c).
    #[cfg(feature = "agents")]
    agents: agents_ws::AgentsUi,
    /// Settings › Appearance › Language (APP-111): the saved choice, empty = system. Applies at the next start.
    ui_language: String,
    /// The one-time offer of a draft translation of the system language was answered (review M13).
    language_note_shown: bool,
    /// "Restart now" for a setting was chosen: how the next start begins (settings_restart.rs). Empty: this run just ends.
    after_restart: &'static str,
    /// Settings › Appearance › Interface size, in percent (issue #347): the saved step. `MYXTERM_UI_SCALE` (QA) may
    /// have started the app at another size; choosing one here applies and saves it.
    ui_scale: u16,
    /// Settings › Remote desktop › VNC viewer program (issue #362): its field, made when Settings opens.
    vnc_viewer_input: Option<Entity<TextInput>>,
    /// "Ctrl+PgUp / Ctrl+PgDn switch tabs" (issue #201), on by default.
    ctrl_page_tabs: bool,
    /// "Alt+1 to Alt+9 switch tabs" (issue #463), on by default.
    alt_digit_tabs: bool,
    /// "Confirm closing live sessions" (issue #227), on by default. Off: non-PROD live sessions close without the
    /// close sheet (see [`Self::close_asks`]).
    confirm_close: bool,
    /// A single click on an open session in the sidebar goes to its tab (issue #466).
    click_goes_to_tab: bool,
    /// "Ctrl+C copies the selection" and "Ctrl+V pastes" (TERM-127), app-wide, both off by default.
    ctrl_c_copies: bool,
    ctrl_v_pastes: bool,
    /// Session logging preferences (TERM-014).
    log_settings: crate::app_settings::LogSettings,
    /// The Settings page's log folder and file name fields (created with the page).
    log_inputs: Option<(Entity<TextInput>, Entity<TextInput>)>,
    store: Option<Store>,
    imported: Vec<Entry>,
    filter: String,
    filter_focus: FocusHandle,
    home_focus: FocusHandle,
    /// The two host search fields (sidebar, Hosts page) edit one filter, `filter` (R2 #12).
    saved_searches: Vec<String>,
    /// The Kubernetes contexts the user marked as production (CONT-001).
    prod_clusters: Vec<String>,
    /// This computer's own kubectl may be asked (a field, so that the App Store edition is tested in every build).
    kubectl_here: bool,
    side_filter: Entity<TextInput>,
    home_filter: Entity<TextInput>,
    selected: Option<String>,
    /// The Sessions tree: index, visible rows, cursor, collapse state (sidebar_tree.rs).
    tree: sidebar_tree::TreeState,
    /// Update checker and installer state (UPD-001/002).
    upd: crate::updates::Updater,
    /// The next scheduled check (one OS timer; replaced when re-armed, dropped = cancelled).
    upd_timer: Option<gpui::Task<()>>,
    /// The running check or download (its result comes back through a channel).
    #[cfg_attr(not(feature = "update-checker"), allow(dead_code))]
    upd_job: Option<gpui::Task<()>>,
    /// The first-frame timers are armed.
    upd_started: bool,
    upd_sheet: Option<update_view::UpdateSheet>,
    /// The sheet just opened from the Updates page: give it the keyboard on the next frame.
    upd_sheet_focus: bool,
    /// The main window's size, position and state, written when it changes and restored at the next start (#212).
    geometry: crate::window_geometry::Tracker,
    /// The end-of-run work ran (`shutdown`): once, from whichever comes first, the quit or the last window closing.
    shut_down: bool,
    /// The main window: hub callbacks run there, never in whichever window drew the hub last (issue #342, M1).
    main: gpui::AnyWindowHandle,
    _subs: Vec<Subscription>,
}

/// The local shell command for a new local tab, starting in `dir` (home when `None`).
/// The crash bar's text: what happened, where the report is, and that nothing left this computer.
fn crash_text(report: &std::path::Path) -> String {
    tr!(
        "{app} closed unexpectedly last time. A report was saved on this computer: {path}. Nothing was sent anywhere.",
        app = crate::about::NAME,
        path = report.display()
    )
}

fn local_command(dir: Option<std::path::PathBuf>) -> Command {
    let (program, args, _) = crate::platform::local_shell();
    Command {
        program: Some(program),
        args,
        working_directory: dir.or_else(crate::platform::home_dir),
        ..Default::default()
    }
}

/// Sets the process-wide theme from a choice (System reads the window's current OS appearance).
fn apply_theme(choice: crate::app_settings::ThemeChoice, window: &Window) {
    use crate::app_settings::ThemeChoice;
    use crate::theme::Theme;
    let t = match choice {
        ThemeChoice::Dark => Theme::Dark,
        ThemeChoice::Light => Theme::Light,
        ThemeChoice::HighContrast => Theme::HighContrast,
        ThemeChoice::System => match window.appearance() {
            gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight => Theme::Light,
            _ => Theme::Dark,
        },
    };
    crate::theme::set_theme(t);
    crate::platform::match_title_bar(window, t.is_dark());
}

fn shell_name() -> String {
    crate::platform::local_shell().2
}

/// Sidebar, list, card and palette glyph of a session type (SESSION_TREE_R1 §3). No wildcard arm: a new `Kind`
/// does not compile until it has its own glyph (it must never fall back to a generic server).
/// The glyph is never a security indicator: "not encrypted" is said in words (tooltip, editor, strip).
pub(crate) fn kind_icon(k: Kind) -> &'static str {
    match k {
        Kind::Ssh => "kind-ssh",
        Kind::Mosh => "kind-mosh",
        Kind::Telnet => "kind-telnet",
        Kind::Local => "kind-local",
        Kind::Serial => "kind-serial",
        Kind::Rdp => "kind-rdp",
        Kind::Vnc => "kind-vnc",
        Kind::Web => "kind-web",
        Kind::Ftp => "kind-ftp",
        Kind::S3 => "kind-s3",
    }
}

/// Saved sessions per credential id, every kind (SSH, Telnet, serial, RDP, …): a session counts once for each
/// credential it names, as its sign-in or as its proxy's or gateway's password.
pub(crate) fn credential_usage_of<'a>(
    entries: impl IntoIterator<Item = &'a Entry>,
) -> std::collections::HashMap<String, usize> {
    let mut m = std::collections::HashMap::new();
    for e in entries {
        let sign_in = e.credential.as_deref();
        let proxy = e.ssh.proxy.as_ref().and_then(|p| p.credential.as_deref());
        let gateway = (e.desktop.gateway.as_ref()).and_then(|g| g.credential.as_deref());
        let used: std::collections::HashSet<&str> =
            [sign_in, proxy, gateway].into_iter().flatten().collect();
        for id in used {
            *m.entry(id.to_string()).or_insert(0) += 1;
        }
    }
    m
}

/// The row tooltip's protocol note for kinds that send everything in clear text (R1 §3.1 rule 3).
pub(crate) fn kind_note(k: Kind) -> Option<&'static str> {
    match k {
        Kind::Telnet => Some(tr!("Telnet · not encrypted")),
        // Per session, not per kind: an `http://` web session's row says so ([`web_cleartext_note`]), and a plain FTP
        // session's too.
        Kind::Ssh
        | Kind::Mosh
        | Kind::Local
        | Kind::Serial
        | Kind::Rdp
        | Kind::Vnc
        | Kind::Web
        | Kind::Ftp
        | Kind::S3 => None,
    }
}

/// The "Send saved password" offer of a Telnet or serial session: its credential, if the index marks it "may be sent
/// unencrypted" (a keychain-stored login password). Reads the index only, never the keychain.
fn saved_password_of(e: &Entry) -> Option<crate::terminal_view::SavedPassword> {
    let id = e.credential.as_deref()?;
    let host = crate::terminal_view::saved_password_host(e)?;
    let store = crate::credentials_view::open_store().ok()?;
    let row = store.get(id)?;
    (row.unencrypted && row.provider.is_none() && row.kind == myxterm_vault::Kind::Password).then(
        || crate::terminal_view::SavedPassword {
            id: row.id.clone(),
            label: row.label.clone(),
            host,
        },
    )
}

fn target_of(e: &Entry) -> Result<SshTarget, String> {
    if e.user.is_none()
        && !e.ssh.ask_sign_in
        && let Some(id) = &e.credential
        && let Some(user) = crate::vault_io::cached(id).and_then(|c| c.username)
    {
        // The credential's login name (from the keychain record, the authoritative copy, read off the UI thread
        // before the session opens: BUG-019).
        let mut e = e.clone();
        e.user = Some(user);
        return target_of(&e);
    }
    target_from_entry(e)
}

/// The SSH target of a saved session. Entries are validated when edited; one that still fails (hand-edited or synced
/// file) falls back to the plain destination, whose error the editor shows. Never for a session with a proxy: that
/// fallback would connect directly, so a proxy session that fails validation doesn't open (SSH_PROXIES_R1 B2).
pub(crate) fn target_from_entry(e: &Entry) -> Result<SshTarget, String> {
    connect::from_entry(e).or_else(|m| {
        // TEAM-001: a session that must ask first, and one whose place somebody else chose, never opens around its checks.
        if e.team.is_some() {
            return Err(m);
        }
        if e.ssh.proxy.is_some() || !e.ssh.proxy_command.is_empty() {
            return Err(tr!(
                "{why}. This session uses a proxy, so it isn't opened without it: edit the session.",
                why = m
            ));
        }
        Ok(SshTarget {
            user: e.user.clone(),
            host: e.host.clone(),
            port: e.port,
            jump: e.jump.clone(),
            identity_file: e.identity_file.clone(),
            options: Default::default(),
            // An invalid hand-edited terminal type is never sent: the default applies (TERM-126).
            term: None,
            container: None,
            team: false,
        })
    })
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Workspace {
        let side_filter = cx.new(|cx| {
            TextInput::new(tr!("Filter this tree"), "", cx)
                .bare()
                .first_line_paste()
                .max_len(256)
        });
        let home_filter = cx.new(|cx| {
            // APP_REVIEW_R1 #7: each search names its scope (the tree, saved sessions, the one box).
            TextInput::new(tr!("Search saved sessions"), "", cx)
                .bare()
                .first_line_paste()
                .max_len(256)
        });
        let (settings, settings_notice) = crate::app_settings::load();
        crate::edit_copy::set_edit_with(&settings.files_edit_with);
        crate::edit_copy::set_edit_rules(&settings.files_edit_rules);
        // Issue #337: a folder that no longer passes the check is kept as typed; downloads then say it is missing.
        crate::downloads::set_folder(&settings.download_folder);
        crate::downloads::set_ask(settings.download_ask);
        crate::downloads::set_keep_dates(settings.download_keep_dates);
        crate::downloads::set_one_stream(settings.files_one_stream);
        let (store, banner) = match myxterm_sessions::data_dir()
            .map(|d| Store::load(d.join("sessions.toml")))
        {
            Some(Ok(mut s)) => {
                // SESSION_TREE_R1 §1.1: a newer file is shown, never written.
                let mut note = s.read_only().then(|| {
                    tr!(
                        "Saved by a newer MyXterm. Read-only here: changes to sessions and folders are off."
                    )
                    .to_string()
                });
                // APP-101: a portable folder on read-only media is loaded, never written, never swapped for the profile.
                if let Err(why) = myxterm_sessions::data_writable() {
                    s.lock(why.clone());
                    note = Some(why);
                }
                // BUG-071 (macOS): a portable marker that doesn't count is said at start, not quietly ignored.
                let layout = myxterm_paths::layout();
                if note.is_none() && layout.marker_ignored() {
                    note = layout.portable_note().map(str::to_string);
                }
                (Some(s), note)
            }
            Some(Err(e)) => (
                None,
                Some(tr!(
                    "Saved sessions couldn't be read ({e}); the file was left untouched.",
                    e = e
                )),
            ),
            None => (
                None,
                Some(tr!("No home directory: saved sessions are unavailable.").to_owned()),
            ),
        };
        // Demo mode (DES-004 §5.10): invented inventory in a throw-away store; real sessions are not loaded.
        let demo = std::env::var_os("MYXTERM_DEMO").is_some();
        let (store, banner) = if demo {
            // Demo mode is a status-bar plate, not a banner (DES-007 §5.10).
            (demo_store().0, None)
        } else {
            let mut store = store;
            if let Some(s) = &mut store {
                // What was taken away in a session is taken out of the agreements at once (PROTO-107).
                s.watch(crate::rdp_shares::sessions_saved);
            }
            (store, banner)
        };
        // Custom environment labels (discussion #86), before anything is drawn or gated.
        let banner = match (load_env_labels(), banner) {
            (Some(l), Some(b)) => Some(format!("{l} {b}")),
            (l, b) => l.or(b),
        };
        let (imported, sshcfg_note) = if demo {
            (Vec::new(), None)
        } else {
            let import = ssh_config::import_user_config();
            // Hosts left out because their jump host can't be known here (issue #205): said, never silent, so nobody
            // re-creates them by hand without the proxy.
            let note = import.not_imported_summary();
            (import.entries, note)
        };
        let mut ws = Workspace {
            tabs: strips::Tabs::new(),
            editor: None,
            armed: None,
            arm_timer: None,
            mi_all_hitbox: Default::default(),
            pending_close: None,
            sheet_win: strips::WinId::MAIN,
            pending_window: None,
            close_on_move: false,
            pending_quit: false,
            backups: backup_page::Backups::default(),
            syncs: sync_run::SyncState::default(),
            teams: teams_run::Teams::default(),
            teams_page: teams_page::Page::default(),
            reach: reach_view::Reach::default(),
            last: last_view::LastUse::new(),
            removed: removed_page::Removed::default(),
            close_refocus: false,
            tunnels: None,
            desktops: None,
            web: Default::default(),
            web_live: Default::default(),
            web_supported: myxterm_webview::SUPPORTED || cfg!(test),
            rdp_client: settings.rdp_client,
            vnc_client: settings.vnc_client,
            rdp_clipboard: {
                crate::rdp_view::set_clipboard_allowed(settings.rdp_clipboard);
                settings.rdp_clipboard
            },
            rdp_win_key: {
                crate::rdp_view::set_win_key(settings.rdp_win_key);
                settings.rdp_win_key
            },
            rdp_sharp: {
                crate::rdp_view::set_sharp(settings.rdp_sharp);
                settings.rdp_sharp
            },
            option_as_meta: {
                crate::terminal_view::set_option_as_meta(settings.option_as_meta);
                settings.option_as_meta
            },
            rdp_ids: std::collections::HashMap::new(),
            vnc_ids: std::collections::HashMap::new(),
            web_ids: std::collections::HashMap::new(),
            files_ids: std::collections::HashMap::new(),
            palette: None,
            // Saved since issue #212 item 4.
            home_list: settings.home_list,
            home_order: Default::default(),
            home_scroll: gpui::ScrollHandle::new(),
            home_watch: Default::default(),
            settings_scroll: crate::page_scroll::PageScroll::new(),
            updates_scroll: crate::page_scroll::PageScroll::new(),
            workspaces_scroll: crate::page_scroll::PageScroll::new(),
            home_list_scroll: gpui::UniformListScrollHandle::new(),
            palette_hosts: Default::default(),
            theme_choice: settings.theme,
            bar_pinned: settings.command_bar_pinned,
            bar_labels: settings.command_bar_labels,
            bar_peek: false,
            drag_armed: false,
            bar_metrics: None,
            recent: settings.recent.clone(),
            home_recent: settings.home_recent,
            tab_mru: Vec::new(),
            tab_nav: false,
            settings_search: None,
            settings_nav: settings_nav::SettingsNav::new(cx),
            settings_help: std::collections::HashSet::new(),
            envl: Default::default(),
            keys_page: Default::default(),
            close_focus: cx.focus_handle(),
            close_on_confirm: false,
            pending_pane: None,
            edits_guard: None,
            edits_guard_passed: false,
            closing_window: false,
            edit_with_input: None,
            edit_rules: Vec::new(),
            download_folder_input: None,
            split_drag: None,
            tab_drag: None,
            menu: None,
            menu_focus: cx.focus_handle(),
            menu_return: None,
            menu_cursor: None,
            pane_menu_on: [false; PANE_MENU.len()],
            menu_section: crate::tab_menu::Section::Main,
            menu_password: None,
            pw_sheet: None,
            moba_sheet: None,
            history_sheet: None,
            banners_kept: Default::default(),
            sheet: None,
            pending_disconnect: false,
            pending_tmux_kill: false,
            reconnect_after: None,
            tab_bounds: Default::default(),
            tab_names: std::collections::HashMap::new(),
            new_output: Default::default(),
            alerts: pane_alerts::PaneAlerts::new(),
            bell: settings.bell,
            alert_mark: settings.alert_mark,
            alert_after: settings.alert_after,
            alert_notify: settings.alert_notify,
            renaming: None,
            wsp: workspaces_view::WsState::new(cx),
            restore_last: settings.restore_last_session,
            connect_restored: settings.connect_restored,
            tab_history: settings.tab_history,
            drop: drop_terminal::DropTerminal::new(&settings),
            open_many_cold: settings.open_many_cold,
            prod_socks_proxy: settings.prod_socks_proxy,
            auto_reconnect: settings.auto_reconnect,
            ask_quick_user: settings.ask_quick_user,
            who_names: Default::default(),
            always_type_fingerprint: settings.always_type_fingerprint,
            // Before the updater below, which reads it.
            offline: {
                crate::offline::apply(settings.offline);
                settings.offline
            },
            auto: Default::default(),
            term_look: term_settings::TermLook::from_settings(&settings),
            term_ui: term_settings::TermUi::new(cx),
            strips: vec![strips::Strip::new(
                strips::WinId::MAIN,
                Some(window.window_handle()),
            )],
            next_win: 1,
            main_sheet_open: false,
            history_win: strips::WinId::MAIN,
            banner,
            viewer_banner: None,
            data_notice: match (settings_notice, crate::keybinds::take_notice()) {
                (Some(a), Some(b)) => Some(format!("{a} {b}")),
                (a, b) => a.or(b),
            },
            crash_notice: crate::CRASH_NOTICE.lock().ok().and_then(|mut n| n.take()),
            info: None,
            toasts: Vec::new(),
            toast_seq: 0,
            toast_hover: None,
            win_active: window.is_window_active(),
            update_toast_timer: None,
            detached: Vec::new(),
            safety_seen: None,
            usage_seen: None,
            demo,
            focus: cx.focus_handle(),
            sidebar_open: !settings.sidebar_hidden,
            sidebar_width: settings.sidebar_width.map(f32::from),
            sidebar_right: settings.sidebar_right,
            monitor: sidebar_monitor::MonitorPanel::new(cx),
            tmux_pick: None,
            tmux: Vec::new(),
            paste_pick: None,
            containers: None,
            conn_details: None,
            #[cfg(test)]
            containers_fake: None,
            snip: sidebar_snippets::SnippetsPanel::new(cx),
            monitor_not: settings.monitor_not.clone(),
            monitor_prod: settings.monitor_prod,
            monitor_bar: settings.monitor_bar,
            history: sidebar_history::HistoryPanel::new(
                settings.history_panel,
                settings.history_panel_height,
                sidebar_history::Side::from_setting(&settings.side_panel),
                cx,
            ),
            sidebar_drag: false,
            files_open: false,
            files_auto: settings.files_auto_open,
            forward_owner: Default::default(),
            forward_consent: crate::session_forwards::Consent::load(),
            forward_prod_allowed: Default::default(),
            files_seen: settings.files_seen.clone(),
            files_hidden: settings.files_dock_hidden,
            highlight: {
                crate::terminal_view::set_highlight(settings.highlight_output);
                settings.highlight_output
            },
            external_tools: settings.external_tools.clone(),
            highlight_rules: {
                own_rules::apply(&settings.highlight_rules);
                settings.highlight_rules.clone()
            },
            highlight_rich: {
                crate::terminal_view::set_highlight_rich(settings.highlight_rich);
                settings.highlight_rich
            },
            copy_on_select: {
                crate::terminal_view::set_copy_on_select(settings.copy_on_select);
                settings.copy_on_select
            },
            text_pointer: {
                crate::terminal_view::set_text_pointer(settings.text_pointer);
                settings.text_pointer
            },
            long_lines: {
                crate::terminal_view::long_lines::set_default(settings.long_lines);
                settings.long_lines
            },
            prod_right_paste: {
                settings_page::apply_prod_right_paste(settings.prod_right_paste);
                settings.prod_right_paste
            },
            prod_right_paste_ask: None,
            prod_right_paste_focus: cx.focus_handle().tab_stop(true).tab_index(0),
            mouse_paste: {
                crate::terminal_view::set_mouse_paste(settings.mouse_paste);
                settings.mouse_paste
            },
            suggestions: settings.command_suggestions,
            plus_opens: settings.plus_opens,
            plus_session: settings.plus_session.clone(),
            tab_width: settings.tab_width,
            title_from: settings.tab_title,
            elevated_note_shown: settings.elevated_note_shown,
            edition_note_shown: settings.edition_note_shown,
            agents_enabled: settings.agents_enabled,
            #[cfg(feature = "agents")]
            agents: Default::default(),
            ui_language: settings.ui_language.clone(),
            language_note_shown: settings.language_note_shown,
            after_restart: "",
            ui_scale: myxterm_ui_scale::step_of(settings.ui_scale),
            vnc_viewer_input: {
                // Only a path that passes the checks is used (Fable M10); one that no longer does is refused at launch.
                if crate::remote_desktop::check_viewer(
                    &settings.vnc_viewer,
                    crate::remote_desktop::Os::current(),
                    &|_| true,
                )
                .is_ok()
                {
                    crate::remote_desktop::set_vnc_viewer(&settings.vnc_viewer);
                }
                None
            },
            ctrl_page_tabs: {
                crate::terminal_view::set_ctrl_page_tabs(settings.ctrl_page_switches_tabs);
                settings.ctrl_page_switches_tabs
            },
            alt_digit_tabs: {
                crate::terminal_view::set_alt_digit_tabs(settings.alt_digits_switch_tabs);
                settings.alt_digits_switch_tabs
            },
            confirm_close: settings.confirm_close_live,
            click_goes_to_tab: settings.click_goes_to_tab,
            ctrl_c_copies: {
                crate::terminal_view::set_ctrl_c_copies(settings.ctrl_c_copies);
                settings.ctrl_c_copies
            },
            ctrl_v_pastes: {
                crate::terminal_view::set_ctrl_v_pastes(settings.ctrl_v_pastes);
                settings.ctrl_v_pastes
            },
            log_settings: {
                use crate::app_settings::LogStamps;
                crate::line_times::set_utc(settings.logging.timestamps == LogStamps::Utc);
                settings.logging.clone()
            },
            log_inputs: None,
            store,
            imported,
            filter: String::new(),
            filter_focus: side_filter.focus_handle(cx),
            home_focus: home_filter.focus_handle(cx),
            saved_searches: saved_search::checked(&settings.saved_searches),
            prod_clusters: kube_view::checked_marks(&settings.prod_clusters),
            kubectl_here: crate::platform::KUBECTL_HERE,
            side_filter: side_filter.clone(),
            home_filter: home_filter.clone(),
            selected: None,
            tree: sidebar_tree::TreeState::new(&settings, cx),
            upd: crate::updates::Updater::new(
                crate::EARLY_NOTICE.lock().ok().and_then(|mut n| n.take()),
            ),
            upd_timer: None,
            upd_job: None,
            upd_started: false,
            upd_sheet: None,
            upd_sheet_focus: false,
            geometry: crate::window_geometry::Tracker::new(),
            shut_down: false,
            main: Self::main_window(window),
            _subs: Vec::new(),
        };
        // Issue #212: the window comes back where it was (written once it has been still for a moment, and at quit).
        let sub = cx.observe_window_bounds(window, |ws, window, cx| {
            ws.geometry
                .changed(window, cx, |ws: &mut Workspace| &mut ws.geometry);
        });
        ws._subs.push(sub);
        // The update toast's time counts only while the window is active (minimised or in the background: paused).
        // A two-step multi-input include is cleared by any key press in this window, bound to an action or not:
        // keystroke observers run after the key was handled, whatever handled it (Fable A1 review M1).
        let me = window.window_handle();
        // Keys a view takes and stops (typing into a terminal) never reach observers: the root's key capture clears it
        // for those (A2: both are needed). Enter / Space on a pane's own multi-input control are that control's press.
        let sub = cx.observe_keystrokes(move |ws, ev, window, cx| {
            if window.window_handle() == me
                && !ws.multi_input_key_claimed(&ev.keystroke, window, cx)
            {
                ws.disarm(cx);
            }
        });
        ws._subs.push(sub);
        let sub = cx.observe_window_activation(window, |ws, window, cx| {
            let active = window.is_window_active();
            ws.toast_window_active(active, cx);
            // Leaving the window (or sleep) ends a two-step include: the second press must follow the first.
            if !active {
                ws.disarm(cx);
                ws.keys_stop(cx);
            }
            // SFTP-006: coming back from the editor is when a save is noticed (no polling, no file watcher).
            if active {
                ws.sync_alerts(true, cx);
                ws.check_all_edits(cx);
                // Issue #327 (Fable code review 3): a wake is noticed when the window comes back too.
                ws.auto_observe_sleep(cx);
                ws.sync_activated(cx);
                ws.teams_activated(cx);
            }
        });
        ws._subs.push(sub);
        // A change while the window was covered or minimized is recorded once it shows again. X11: the first time it
        // shows, a saved maximized / full-screen state is asked for (the window manager ignores it any earlier).
        let sub = cx.observe_window_visibility(window, |ws, visibility, window, cx| {
            if visibility.is_visible() {
                ws.geometry.shown(window);
                ws.geometry
                    .changed(window, cx, |ws: &mut Workspace| &mut ws.geometry);
                // The figures of the host in front are asked for again.
                cx.notify();
            } else {
                ws.hide_monitor(cx);
            }
        });
        ws._subs.push(sub);
        if window.is_visible() {
            ws.geometry.shown(window);
        }
        // BUG-072: every change of the workspace is followed by a look at what the open panes' PROD state derives
        // from (two integers and a pointer); only a change there walks the panes.
        // Issue #342 (M1, R4): what used to run while drawing runs after every change instead.
        let sub = cx.observe_self(|ws, cx| ws.after_change(cx));
        ws._subs.push(sub);
        // An update notice from this start: warnings stay as a banner, "Updated to …" is a toast.
        if let Some(n) = ws.upd.notice.take() {
            if n.is_warning() {
                ws.banner = Some(n.text());
            } else {
                ws.info = Some(tr!(
                    "{text} See Tools → Updates for what changed.",
                    text = n.text()
                ));
            }
        }
        if let Some(note) = sshcfg_note {
            ws.banner = Some(match ws.banner.take() {
                Some(b) => format!("{b} {note}"),
                None => note,
            });
        }
        ws.backups_at_start(window, cx);
        ws.sync_at_start(window, cx);
        ws.teams_at_start(window, cx);
        // Before any local shell starts (discussion #473).
        ws.sync_tab_history(cx);
        ws.sync_suggestions(cx);
        // The app-level Quit asks this workspace (issue #342, Fable M-2).
        cx.set_global(HubGlobal(cx.weak_entity()));
        // Quit (menu, keys, the drawn close button, "Restart now"): the app's end-of-run work (`shutdown`). A close with
        // the window's own button runs it from the should-close handler below instead (BUG-111).
        let quit = cx.on_app_quit(|ws, cx| {
            ws.shutdown(cx);
            async {}
        });
        // ...nor a run that ended without a clean quit: swept once per start, off the UI thread.
        static SWEPT: std::sync::Once = std::sync::Once::new();
        SWEPT.call_once(|| {
            cx.background_spawn(async { crate::rdp_files::sweep_staging() })
                .detach();
            // Edited copies from an earlier run: clean ones go, changed ones are listed once in Files (R1 B3, M8).
            cx.background_spawn(async { crate::edit_copy::sweep_at_start() })
                .detach();
        });
        ws._subs.push(quit);
        #[cfg(all(feature = "agents", debug_assertions))]
        ws.agents_fake_from_env(cx);
        // MCP-001 step 3d: the agent service starts after the first frame, never before the window is up.
        #[cfg(feature = "agents")]
        {
            let this = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |ws, cx| ws.agents_first_frame(cx));
            });
        }
        apply_theme(ws.theme_choice, window);
        // "Follow system": re-apply when the OS switches between light and dark.
        let appearance = window.observe_window_appearance(|window, _cx| {
            if crate::app_settings::saved_theme() == crate::app_settings::ThemeChoice::System {
                apply_theme(crate::app_settings::ThemeChoice::System, window);
                window.refresh();
            }
            // Windows: GPUI sets the title bar from the OS mode right after this callback returns, so the app's
            // own theme is put back on the next frame (BUG-058; a Dark app stays dark when Windows turns Light).
            if crate::platform::IS_WINDOWS {
                window.on_next_frame(|window, _| {
                    crate::platform::match_title_bar(window, crate::theme::theme().is_dark());
                });
            }
        });
        ws._subs.push(appearance);
        for input in [side_filter, home_filter] {
            let sub = cx.subscribe(
                &input,
                |ws, input, _: &crate::text_input::InputEvent, cx| {
                    let text = input.read(cx).text();
                    ws.set_filter(text, cx);
                },
            );
            ws._subs.push(sub);
        }
        // The window's own close button (red button, title-bar X, drawn Linux control) goes through the same
        // live-session guard as Quit: it must never drop sessions without asking.
        // BUG-109 / BUG-111: when the last window closes, the app's end-of-run work runs now. The window and this
        // workspace are gone before the app quits, so `on_app_quit` above never runs after a close with the window's
        // button: session logs lost their end, a staged update was not installed, and the window's size was not
        // saved. Closing one of several windows ends nothing app-wide.
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |ws, cx| {
                ws.closing_window = true;
                let close = ws.request_quit(window, cx);
                ws.closing_window = false;
                if close {
                    ws.main_window_closes(cx);
                }
                close
            })
            .unwrap_or(true)
        });
        // TERM-126: the terminal font, size and scheme, before the first pane draws.
        ws.apply_terminal_look(cx);
        ws.push_tab(MAIN_STRIP, Tab::Home);
        ws.activate(0, window, cx);
        // WS-001: the last session's tabs come back cold (nothing connects; local shells start when looked at).
        if let Some(r) = crate::cli::asked() {
            ws.wsp.apart = true;
            ws.open_asked(r, window, cx);
        } else if !demo {
            ws.wsp.start = settings.start_workspace.clone();
            if !ws.after_settings_restart(&settings.after_restart, window, cx)
                && !ws.open_start_workspace(window, cx)
                && ws.restore_last
            {
                ws.restore_last_session(window, cx);
            }
        }
        ws.take_handed(cx);
        // The Hosts page lists the saved workspaces: read after the first frame. A file that can't be read is said
        // where workspaces are used, not here.
        cx.on_next_frame(window, |ws, _, cx| {
            if ws.saved_workspaces().is_ok() {
                cx.notify();
            }
            // TERM-101: the drop-down terminal's key, if it has one.
            if ws.drop.on {
                ws.sync_drop(cx);
            }
            if crate::cli::drop_asked() {
                ws.drop_toggle(cx);
            }
        });
        // Issue #360 M6: MyXterm runs as administrator: say what that means, once per install. A banner: not modal,
        // it takes no focus, and it stays until dismissed.
        if let Some(note) =
            crate::admin::elevated_note(crate::admin::note_elevated(), ws.elevated_note_shown)
        {
            ws.banner = Some(note.to_string());
            ws.elevated_note_shown = true;
            ws.save_settings();
        } else if !demo {
            // APP-111 review M13: the system language has an unreviewed draft and the app runs in English. The
            // administrator note above goes first; this waits for the next start then.
            ws.offer_language(cx);
        }
        if !demo {
            ws.offer_edition(window, cx);
        }
        // Layout checks (like MYXTERM_WINDOW): MYXTERM_OPEN=updates opens the Updates tab at start, and
        // MYXTERM_OPEN=updates-sheet also its restart sheet. UI only: nothing is checked, downloaded or installed.
        match std::env::var("MYXTERM_OPEN").as_deref() {
            Ok("updates") => ws.open_updates(window, cx),
            // AUTO-002 layout check: the Run on hosts tab (nothing runs until its buttons are pressed).
            Ok("run-on") => ws.open_run_on(window, cx),
            // The About page (its app icon is checked in dark, light and high contrast).
            Ok("about") => ws.open_about(window, cx),
            Ok("edition") => ws.open_edition(None, window, cx),
            Ok("help") => ws.open_help(HelpAt::Pages, window, cx),
            Ok("licences") => ws.open_help(HelpAt::Licences, window, cx),
            // Settings (B45: its rows at every interface size, with MYXTERM_UI_SCALE and MYXTERM_WINDOW);
            // `settings:<words>` goes to the row they name.
            Ok("settings") => ws.open_settings(window, cx),
            Ok(o) if o.starts_with("settings:") => {
                ws.open_settings_words(&o["settings:".len()..], window, cx)
            }
            // The tool pages and the new-tunnel form (their text is checked in dark, light and high contrast, #219).
            Ok("tunnels") => ws.open_tunnels(window, cx),
            Ok("tunnels-form") => {
                ws.open_tunnels(window, cx);
                if let Some(t) = ws.tunnels.clone() {
                    t.update(cx, |t, cx| t.open_form(None, window, cx));
                }
            }
            Ok("credentials") => ws.open_credentials(window, cx),
            Ok("keys") => ws.open_keys(window, cx),
            Ok("network") => ws.open_nettools(window, cx),
            Ok("updates-sheet") => {
                ws.open_updates(window, cx);
                ws.upd_sheet = Some(update_view::UpdateSheet {
                    mode: update_view::SheetMode::Install,
                    focus: crate::updates::SheetButton::InstallOnQuit,
                });
            }
            _ => {}
        }
        ws
    }

    fn open_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::edition::STORE {
            // A new tab there is a new connection.
            return self.open_palette_with(connect_placeholder(), "", window, cx);
        }
        // Login shell on Unix (profile and PATH load), PowerShell on Windows: see platform::local_shell.
        let cmd = local_command(None);
        self.open_terminal(
            cmd,
            Identity::Local {
                shell: shell_name(),
            },
            None,
            window,
            cx,
        );
    }

    fn open_entry(
        &mut self,
        entry: &Entry,
        force_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = crate::edition::refusal(crate::edition::STORE, entry) {
            self.open_edition(Some(why), window, cx);
            return;
        }
        // TEAM-001: the first connection to a session of the team, and one whose place the team has changed, is a question.
        if (force_new || !self.is_open_live(&entry.id, cx))
            && self.team_question(
                &entry.id,
                teams_ask::Resume::Open(entry.id.clone(), force_new),
                window,
                cx,
            )
        {
            return;
        }
        if !entry.id.is_empty() {
            crate::app_settings::push_recent(&mut self.recent, &entry.id);
            self.save_settings();
            self.note_last(&entry.id, myxterm_sessions::last::Outcome::Opened, cx);
        }
        // SYNC-001 M10, S4: a tab without a terminal says it at the bottom of the window (a terminal in its strip).
        if matches!(
            entry.kind,
            Kind::Web | Kind::Rdp | Kind::Vnc | Kind::Ftp | Kind::S3
        ) && !self.is_open(&entry.id)
            && let Some(text) = self.sync_connecting(&entry.id, cx)
        {
            self.info = Some(text);
        }
        // A web session opens in its web tab (PROTO-008): no terminal pane, no credential read, nothing copied.
        if entry.kind == Kind::Web {
            self.open_web(entry, window, cx);
            return;
        }
        // Opening anything else ends a pending PROD web arming (code review S3).
        self.web.disarm();
        // An FTP or S3 session has a Commander tab of its own (PROTO-006, PROTO-007); its vault read is part of its sign-in.
        if entry.kind.files_only() {
            self.open_files_session(entry, window, cx);
            return;
        }
        if !force_new && let Some((i, pi)) = self.open_pane_of(&entry.id, cx) {
            // An open session is focused, never duplicated (UI_SPEC §3); Shift+double-click opens another. A dropped
            // one is also reconnected in place (issue #327): opening it is asking for it, as the Reconnect bar does,
            // so a PROD pane arms on this open and reconnects on the next (or on R in the pane).
            if let Some(Tab::Terminal(t)) = self.tabs.get_mut(i) {
                t.focused = pi;
            }
            self.activate(i, window, cx);
            self.reconnect_if_dropped(i, pi, &entry.name, cx);
            return;
        }
        if !matches!(entry.kind, Kind::Rdp | Kind::Vnc) {
            self.sync_opening(&entry.id, cx);
        }
        if !force_new
            && let Some(i) = self
                .tabs
                .iter()
                .position(|t| matches!(t, Tab::Cold(c) if c.has_session(&entry.id)))
        {
            // R1 N1: opening that one session is consent for that host: its cold tab connects in place.
            self.activate(i, window, cx);
            self.connect_cold(i, workspaces_view::Why::Asked, window, cx);
            return;
        }
        // An RDP tab already open for this session at the same host, port and user is focused (UI_SPEC §3); never a
        // tab of another session on the same host. Shift opens another. Checked before the credential read: focusing
        // an open tab needs no keychain access.
        if !force_new
            && matches!(entry.kind, Kind::Rdp | Kind::Vnc)
            && let Some(i) = self.rdp_tab_for(entry, cx)
        {
            self.activate(i, window, cx);
            return;
        }
        if entry.kind == Kind::Local {
            // The session's shell or WSL distribution (TERM-111), re-checked now; a vanished shell falls back to
            // the default with a notice.
            let (cmd, shell, notice) = crate::shells::session_command(entry);
            if notice.is_some() {
                self.banner = notice;
            }
            self.open_terminal(
                cmd,
                Identity::Local { shell },
                Some(entry.id.clone()),
                window,
                cx,
            );
            return;
        }
        // The credential's keychain record (login name, scope, source) is read off the UI thread first: the keychain
        // can wait on a dialog for as long as the user takes (BUG-019). The session opens when the read is done.
        if matches!(entry.kind, Kind::Ssh | Kind::Rdp) {
            let jumps = self.jump_sessions(entry.jump.as_deref());
            let unread = crate::vault_io::uncached_for(entry, &jumps);
            if !unread.is_empty() {
                self.read_credentials_then(
                    entry.clone(),
                    unread,
                    window,
                    cx,
                    |ws, e, window, cx| ws.open_entry_ready(e, window, cx),
                );
                return;
            }
        }
        self.open_entry_ready(entry, window, cx);
    }

    /// The tab and pane where session `id` is open: a live pane first, else the first one (dropped or exited).
    fn open_pane_of(&self, id: &str, cx: &App) -> Option<(usize, usize)> {
        let mut first = None;
        for (ti, t) in self.tabs.iter().enumerate() {
            let Tab::Terminal(tt) = t else { continue };
            for (pi, p) in tt.panes.iter().enumerate() {
                if p.session.as_deref() != Some(id) {
                    continue;
                }
                let v = p.view.read(cx);
                if !v.link().is_down() && !v.exited() {
                    return Some((ti, pi));
                }
                first.get_or_insert((ti, pi));
            }
        }
        first
    }

    /// Whether a double-click on `entry` opens another tab (issue #466): the session already has a live terminal pane.
    /// A dropped one is reconnected in place instead (issue #327). RDP, VNC and serial sessions are never doubled: a
    /// second desktop sign-in ends the first one on most Windows hosts, and a serial port can't be shared.
    fn doubles(&self, entry: &Entry, cx: &App) -> bool {
        matches!(
            entry.kind,
            Kind::Ssh | Kind::Telnet | Kind::Mosh | Kind::Local
        ) && self.open_pane_of(&entry.id, cx).is_some_and(|(i, pi)| {
            let Some(Tab::Terminal(t)) = self.tabs.get(i) else {
                return false;
            };
            let v = t.panes[pi].view.read(cx);
            !v.link().is_down() && !v.exited()
        })
    }

    /// A double-click on a saved session (sidebar, Hosts card or list row): connects it, in another tab when it is
    /// already connected (issue #466). Enter keeps going to the open tab.
    pub(crate) fn open_by_double_click(
        &mut self,
        entry: &Entry,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new = shift || self.doubles(entry, cx);
        self.open_entry(entry, new, window, cx);
    }

    /// The tab (and pane) a single click on session `id` goes to: a live pane before an ended one, then the most
    /// recently used tab.
    fn tab_to_show(&self, id: &str, cx: &App) -> Option<(usize, Option<usize>)> {
        let mut best: Option<((bool, usize), usize, Option<usize>)> = None;
        for (i, t) in self.tabs.iter().enumerate() {
            let (down, pane) = match t {
                Tab::Terminal(tt) => {
                    let down = |p: &Pane| {
                        let v = p.view.read(cx);
                        v.link().is_down() || v.exited()
                    };
                    // The tab's own focused pane wins over another live pane of the same session.
                    let Some((d, _, pi)) = tt
                        .panes
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| p.is_session(id, cx))
                        .map(|(pi, p)| (down(p), pi != tt.focused, pi))
                        .min()
                    else {
                        continue;
                    };
                    (d, Some(pi))
                }
                Tab::Rdp(v) if self.rdp_session_is(v, id) => (false, None),
                Tab::Vnc(v) if self.vnc_ids.get(&v.entity_id()).is_some_and(|s| s == id) => {
                    (false, None)
                }
                Tab::Web(v) if self.web_ids.get(&v.entity_id()).is_some_and(|s| s == id) => {
                    (false, None)
                }
                Tab::Commander(v)
                    if self.files_ids.get(&v.entity_id()).is_some_and(|s| s == id) =>
                {
                    (false, None)
                }
                Tab::Cold(c) if c.has_session(id) => (true, None),
                _ => continue,
            };
            let used = self
                .tab_mru
                .iter()
                .position(|k| *k == t.key())
                .unwrap_or(usize::MAX);
            if best.as_ref().is_none_or(|(b, _, _)| (down, used) < *b) {
                best = Some(((down, used), i, pane));
            }
        }
        best.map(|(_, i, pane)| (i, pane))
    }

    /// A single click on session `id` in the sidebar (issue #466): shows the tab it is open in. It never connects or
    /// reconnects anything (owner decision D2); a session with no tab is only selected, as before.
    pub(crate) fn show_open_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.click_goes_to_tab {
            return;
        }
        let Some((i, pane)) = self.tab_to_show(id, cx) else {
            return;
        };
        if let (Some(Tab::Terminal(t)), Some(pi)) = (self.tabs.get_mut(i), pane) {
            t.focused = pi;
        }
        self.activate(i, window, cx);
        // The keyboard stays in the list (HOST_KEY_REPLACE_R1 M9): a click that only looks must never send the next
        // keys (F2, Delete, a filter word) into a live, maybe PROD, terminal. Enter goes to the pane.
        window.focus(&self.tree.focus, cx);
        cx.notify();
    }

    /// Session `name` was opened again while its pane `pi` of tab `ti` is dropped: reconnect that pane, as its
    /// Reconnect bar would (a PROD pane arms first and says so).
    fn reconnect_if_dropped(&mut self, ti: usize, pi: usize, name: &str, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        let Some(view) = t.panes.get(pi).map(|p| p.view.clone()) else {
            return;
        };
        if !view.read(cx).link().is_down() {
            return;
        }
        let p = view.update(cx, |v, cx| v.press(crate::reconnect::Ask::Reconnect, cx));
        if matches!(p, crate::reconnect::Press::Armed(_)) {
            self.banner = Some(tr!(
                safety,
                "\"{name}\" is PROD: open it again, or press R in the pane, to reconnect.",
                name = name
            ));
        }
        cx.notify();
    }

    /// Reads the keychain records a session's sign-in plan needs (on the vault thread), then opens it with `open`. A
    /// slow store gets a banner after [`crate::vault_io::STORE_TIMEOUT`]. A failed read is shown and the session opens
    /// anyway without the stored credential's details (it asks for what it needs, as with no credential).
    pub(crate) fn read_credentials_then(
        &mut self,
        entry: Entry,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
        open: impl FnOnce(&mut Self, &Entry, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let store = crate::credentials_view::store_name();
        let rx = crate::vault_io::spawn(move || crate::vault_io::read_details_blocking(&ids));
        // Issue #342 (Fable M-5): the session opens in the window it was asked in, or in the main window if that one
        // closed during the read.
        let win = self.strips[self.strip_in(window)].win;
        cx.spawn(async move |this, cx| {
            let timer = cx
                .background_executor()
                .timer(crate::vault_io::STORE_TIMEOUT);
            let result = match crate::vault_io::first_or_late(rx, timer).await {
                crate::vault_io::Waited::Done(r) => r,
                crate::vault_io::Waited::Late(rx) => {
                    let _ = this.update(cx, |ws, cx| {
                        ws.banner = Some(format!(
                            "Opening \"{}\": {}",
                            entry.name,
                            crate::vault_io::slow_text(store)
                        ));
                        cx.notify();
                    });
                    rx.await.ok()
                }
            };
            let _ = this.update(cx, |ws, cx| {
                ws.in_strip(win, cx, move |ws, window, cx| {
                    ws.banner = match result {
                        Some(Ok(())) => None,
                        Some(Err(e)) => Some(tr!(
                            "\"{name}\": {why}; signing in without it.",
                            name = entry.name,
                            why = e
                        )),
                        None => Some(format!("\"{}\": {}", entry.name, crate::vault_io::lost())),
                    };
                    open(ws, &entry, window, cx);
                    cx.notify();
                })
            });
        })
        .detach();
    }

    /// Opens `entry` once its credential records are read (see [`Self::open_entry`]).
    fn open_entry_ready(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        match entry.kind {
            Kind::Rdp | Kind::Vnc => {
                self.open_remote_desktop(entry, window, cx);
                return;
            }
            Kind::Mosh => {
                match connect::mosh_session(entry) {
                    Ok((cmd, label)) => self.open_terminal(
                        cmd.clone(),
                        Identity::Mosh { label, launch: cmd },
                        Some(entry.id.clone()),
                        window,
                        cx,
                    ),
                    Err(m) => {
                        self.banner = Some(tr!(
                            "Can't open \"{name}\": {why}",
                            name = entry.name,
                            why = m
                        ));
                        cx.notify();
                    }
                }
                return;
            }
            Kind::Serial => {
                if entry.serial.port.trim().is_empty() {
                    self.banner = Some(tr!(
                        "\"{name}\" has no serial port. Edit the session and pick one.",
                        name = entry.name
                    ));
                    cx.notify();
                    return;
                }
                let identity = Identity::Serial {
                    port: myxterm_serial::preferred_path(entry.serial.port.trim()),
                    settings: entry.serial.summary(),
                    break_len: crate::backends::break_duration(&entry.serial),
                };
                let spec = crate::backends::serial_spec(&entry.serial);
                self.open_stream(spec, identity, Some(entry.id.clone()), window, cx);
                return;
            }
            Kind::Telnet => {
                let port = entry.port.unwrap_or(myxterm_sessions::TELNET_PORT);
                let term = entry
                    .term_type()
                    .unwrap_or(myxterm_sessions::DEFAULT_TERM)
                    .to_string();
                let via = match self.telnet_via(entry) {
                    Ok(v) => v,
                    Err(why) => {
                        self.banner = Some(tr!(
                            "Can't open \"{name}\": {why}",
                            name = entry.name,
                            why = why
                        ));
                        cx.notify();
                        return;
                    }
                };
                let size = (100, 30);
                let spec =
                    crate::backends::telnet_spec(&entry.host, port, &term, size, via.clone());
                let identity = Identity::Telnet {
                    host: entry.host.trim().to_string(),
                    port,
                    via,
                };
                self.open_stream(spec, identity, Some(entry.id.clone()), window, cx);
                return;
            }
            // Its own web tab (normally handled in `open_entry` before any credential read).
            Kind::Web => {
                self.open_web(entry, window, cx);
                return;
            }
            Kind::Ftp | Kind::S3 => {
                self.open_files_session(entry, window, cx);
                return;
            }
            // Issue #465: its tab asks who signs in before anything connects.
            Kind::Ssh if entry.ssh.ask_sign_in => {
                self.open_asking_session(entry, window, cx);
                return;
            }
            Kind::Ssh | Kind::Local => {}
        }
        let target = match target_of(entry) {
            Ok(t) => t,
            Err(m) => {
                self.banner = Some(tr!(
                    "Can't open \"{name}\": {why}",
                    name = entry.name,
                    why = m
                ));
                cx.notify();
                return;
            }
        };
        self.open_ssh(target, Some(entry.id.clone()), window, cx);
    }

    /// Opens an SSH tab on the session's engine: the system ssh in a PTY, or the built-in engine with in-pane
    /// sign-in (SSH-013).
    fn open_ssh(
        &mut self,
        target: SshTarget,
        session: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_ssh_with(target, session, None, window, cx);
    }

    /// [`Workspace::open_ssh`]; `share`: the live connection of the tab being duplicated (SESS-106).
    fn open_ssh_with(
        &mut self,
        target: SshTarget,
        session: Option<String>,
        share: Option<myxterm_sshterm::SharedConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.ssh_pane_with(target, session, share, window, cx) {
            Ok(pane) => {
                let i = self.push_tab(
                    self.strip_in(window),
                    Tab::Terminal(TermTab::single(pane, cx)),
                );
                self.activate(i, window, cx);
            }
            Err(e) => {
                self.banner = Some(platform::start_failed_message(&e, self.open_terminals()));
                cx.notify();
            }
        }
    }

    /// A pane for `target` on its engine. Built-in: a new connection with its own broker.
    fn ssh_pane(
        &mut self,
        target: SshTarget,
        session: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<Pane> {
        self.ssh_pane_with(target, session, None, window, cx)
    }

    /// [`Workspace::ssh_pane`]. `share` (SESS-106): the live built-in connection of the pane being duplicated or
    /// split; the new pane opens a shell on it with no new sign-in, or falls back to a new connection. Only Duplicate
    /// and split pass it; opening, restoring, reopening and reconnecting a session never do.
    fn ssh_pane_with(
        &mut self,
        mut target: SshTarget,
        session: Option<String>,
        share: Option<myxterm_sshterm::SharedConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<Pane> {
        // Issue #335: only the tab that owns the session's forwards runs them (decided from the saved session, never
        // from the target this pane was copied from).
        let forwards = {
            let entry = session
                .as_deref()
                .and_then(|id| self.entry_by_id(id))
                .cloned();
            self.forward_plan(session.as_deref(), entry.as_ref(), None, cx)
        };
        target.options.forwards = forwards.run.clone();
        let pane = self.ssh_pane_inner(target, session, share, window, cx)?;
        self.forwards_started(&pane.view, pane.session.as_deref(), forwards, cx);
        Ok(pane)
    }

    /// Issue #335: what a tab of session `id` does about its forwards. `view`: the tab itself when it reconnects
    /// (it stays the owner).
    fn forward_plan(
        &self,
        id: Option<&str>,
        entry: Option<&Entry>,
        view: Option<&Entity<TerminalView>>,
        cx: &App,
    ) -> crate::session_forwards::Plan {
        let (Some(id), Some(e)) = (id, entry) else {
            return Default::default();
        };
        if e.kind != Kind::Ssh || e.ssh.forwards.is_empty() {
            return Default::default();
        }
        let owner = self
            .forward_owner
            .get(id)
            .and_then(|w| w.upgrade())
            .filter(|o| Some(o) != view);
        let owner_label = owner.map(|o| self.view_tab_label(&o, cx));
        crate::session_forwards::plan(
            &e.ssh.forwards,
            id,
            owner_label.as_deref(),
            &self.forward_consent,
            e.environment
                .as_deref()
                .is_some_and(myxterm_sessions::is_prod_env),
            self.forward_prod_allowed.contains(id),
        )
    }

    /// The tab holding `view`, as its tab strip names it.
    fn view_tab_label(&self, view: &Entity<TerminalView>, cx: &App) -> String {
        self.tabs
            .iter()
            .find(|t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| &p.view == view)))
            .map(|t| self.tab_label(t, cx))
            .unwrap_or_else(|| tr!("another tab").to_owned())
    }

    /// A pane of session `id` started (or restarted) with `plan`: it becomes the owner, and its notes are shown.
    fn forwards_started(
        &mut self,
        view: &Entity<TerminalView>,
        id: Option<&str>,
        plan: crate::session_forwards::Plan,
        cx: &mut Context<Self>,
    ) {
        if plan.owns
            && let Some(id) = id
        {
            self.forward_owner.insert(id.to_string(), view.downgrade());
        }
        for (level, text) in plan.notes {
            view.update(cx, |v, cx| v.add_note(level, text, cx));
        }
    }

    /// The tab menu's "Allow network listeners (this app run)" for a PROD session (issue #335, M6.7).
    pub(super) fn allow_prod_forwards(
        &mut self,
        id: &str,
        view: &Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) {
        self.forward_prod_allowed.insert(id.to_string());
        view.update(cx, |v, cx| {
            v.add_note(
                myxterm_sshterm::NoteLevel::Info,
                tr!(
                    safety,
                    "Network listeners allowed for this session until MyXterm quits. They start at its next connection: disconnect and reconnect this tab."
                )
                .to_owned(),
                cx,
            )
        });
        cx.notify();
    }

    /// Whether a stopped network forward may start again now (Fable M12): this computer's consent for it still
    /// holds and, on PROD, network listeners were allowed this app run. Loopback forwards always may.
    pub(super) fn forward_may_start(
        &self,
        session: Option<&str>,
        rule: &myxterm_sshterm::ForwardRule,
    ) -> Result<(), &'static str> {
        if !rule.network() {
            return Ok(());
        }
        let Some(e) = session.and_then(|id| self.entry_by_id(id)) else {
            return Err(tr!("Allow it in Edit session > Advanced SSH first"));
        };
        let saved = e.ssh.forwards.iter().find(|f| {
            f.bind == rule.bind
                && f.port == rule.port
                && f.kind.letter()
                    == match rule.kind {
                        myxterm_sshterm::RuleKind::Local => 'L',
                        myxterm_sshterm::RuleKind::Remote => 'R',
                        myxterm_sshterm::RuleKind::Dynamic => 'D',
                    }
        });
        match saved {
            Some(f) if f.network && self.forward_consent.allows(&f.consent_key(&e.id)) => {}
            _ => return Err(tr!("Allow it in Edit session > Advanced SSH first")),
        }
        let prod = e
            .environment
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env);
        if prod && !self.forward_prod_allowed.contains(&e.id) {
            return Err(tr!("PROD: allow network listeners for this app run first"));
        }
        Ok(())
    }

    /// Whether "Open a SOCKS proxy" may be used on a PROD pane (issue #335, Fable MUST 5): the administrator's lock
    /// first, then Settings > Hosts > "One-click SOCKS proxy on PROD" (ask twice, or off).
    pub(super) fn prod_proxy_allowed(&self) -> Result<(), &'static str> {
        if let Some(why) = settings_page::Policy::current().lock_of("prod_socks_proxy") {
            return Err(why);
        }
        if !self.prod_socks_proxy {
            return Err(tr!(
                ctx = "tab menu",
                "Off on PROD in Settings > Hosts > One-click SOCKS proxy on PROD"
            ));
        }
        Ok(())
    }

    /// The pane whose PROD SOCKS row the open menu has armed (issue #335).
    pub(super) fn proxy_armed_pane(&self) -> Option<u64> {
        self.menu.as_ref().and_then(|m| m.armed).map(|a| a.pane)
    }

    /// The Forwards section of the tab menu for the pane showing `view` (issue #335): its forwards with their
    /// controls, the PROD Allow row, and the temporary SOCKS proxy row. Empty for a tab with nothing to show.
    pub(super) fn forward_menu(
        &self,
        view: &Entity<TerminalView>,
        session: Option<&str>,
        cx: &App,
    ) -> crate::tab_menu::FwdMenu {
        use crate::session_forwards as sf;
        use crate::tab_menu::{FwdKey, FwdMenu, FwdRow};
        use myxterm_sshterm::ForwardState;
        let mut out = FwdMenu::default();
        let v = view.read(cx);
        let Identity::Ssh(target) = v.identity() else {
            return out;
        };
        let entry = session
            .and_then(|id| self.entry_by_id(id))
            .filter(|e| e.kind == Kind::Ssh);
        let prod = v.link().prod()
            || entry
                .and_then(|e| e.environment.as_deref())
                .is_some_and(myxterm_sessions::is_prod_env);
        let info = |line: String| FwdRow {
            key: None,
            detail: line.clone(),
            line,
            copy: None,
            stop: false,
            start: None,
            proxy: false,
        };
        // Saved rules run in one tab (M6.5); another tab's are named, not controlled here (M5).
        let owner = entry.and_then(|e| self.forward_owner.get(&e.id).and_then(|w| w.upgrade()));
        let other_owner = owner.as_ref().filter(|o| *o != view);
        if let (Some(o), Some(e)) = (other_owner, entry)
            && !e.ssh.forwards.is_empty()
        {
            let tab = self.view_tab_label(o, cx);
            out.rows
                .push(info(tr!("Forwarded by the tab \"{tab}\"", tab = tab)));
        }
        if let Some(e) = entry {
            out.waiting = prod
                && other_owner.is_none()
                && !self.forward_prod_allowed.contains(&e.id)
                && e.ssh.forwards.iter().any(|f| f.listens_on_network());
        }
        if !target.is_builtin() {
            // System OpenSSH reports nothing: what it was asked for, as before.
            out.rows.extend(target.options.forwards.iter().map(|f| {
                info(tr!(
                    "{forward} · requested (system OpenSSH)",
                    forward = f.label()
                ))
            }));
            return out;
        }
        let live = v.forwards(cx);
        match live {
            Some(f) if !f.ended && !v.exited() => {
                let generation = f.control.generation();
                for s in &f.rows {
                    let key = FwdKey {
                        generation,
                        id: s.id,
                    };
                    let line = sf::status_line(s);
                    out.rows.push(FwdRow {
                        key: Some(key),
                        detail: tr!(
                            ctx = "tab menu",
                            "{state}, through {host}",
                            state = line,
                            host = target.host
                        ),
                        line,
                        copy: match &s.state {
                            ForwardState::Listening(l) => Some(sf::copy_offer(l)),
                            _ => None,
                        },
                        stop: matches!(
                            s.state,
                            ForwardState::Starting | ForwardState::Listening(_)
                        ),
                        start: (!s.proxy
                            && matches!(
                                s.state,
                                ForwardState::Stopped { .. } | ForwardState::Failed(_)
                            ))
                        .then(|| self.forward_may_start(session, &s.rule)),
                        proxy: s.proxy,
                    });
                }
                out.proxy = if f.proxy().is_some() {
                    None
                } else if prod {
                    Some(self.prod_proxy_allowed())
                } else {
                    Some(Ok(()))
                };
                if out.proxy.is_some()
                    && prod
                    && self.proxy_armed_pane() == Some(view.entity_id().as_u64())
                {
                    out.proxy_armed = Some(tr!(
                        safety,
                        ctx = "tab menu",
                        "PROD {host}: press again to open a SOCKS proxy. Every program on this computer will be able to reach the network behind {host} through it.",
                        host = target.host
                    ));
                }
            }
            Some(f) => out
                .rows
                .extend(f.rows.iter().map(|s| info(sf::ended_line(s)))),
            None => {
                if other_owner.is_none()
                    && let Some(e) = entry
                {
                    out.rows.extend(
                        e.ssh
                            .forwards
                            .iter()
                            .map(|f| info(tr!("{forward} · not running", forward = f.label()))),
                    );
                }
            }
        }
        out
    }

    fn ssh_pane_inner(
        &mut self,
        mut target: SshTarget,
        session: Option<String>,
        share: Option<myxterm_sshterm::SharedConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<Pane> {
        let entry = session
            .as_deref()
            .and_then(|id| self.entry_by_id(id))
            .cloned();
        let prod = entry
            .as_ref()
            .and_then(|e| e.environment.as_deref())
            .is_some_and(myxterm_sessions::is_prod_env);
        if entry.as_ref().is_some_and(|e| e.credential.is_some()) {
            // For "used by N sessions" when the card offers to update a refused saved password.
            self.credential_usage();
        }
        if !target.is_builtin() {
            // A tmux session as tabs needs the built-in engine; the system's ssh shows it as it is (TERM-113).
            let command = target.options.remote_command.as_deref().unwrap_or_default();
            if myxterm_tmux::is_control(command) {
                target.options.remote_command =
                    myxterm_tmux::target_of(command).and_then(|t| myxterm_tmux::attach(&t));
            }
            // System OpenSSH: ssh's password prompt comes to the pane's card (saved password, "Remember this
            // password"); everything else is asked in the terminal as before (VAULT-101).
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut cmd = target.command();
            #[cfg(unix)]
            let plan = crate::ssh_tab::system_sign_in(&target, entry.as_ref(), prod, &mut cmd);
            #[cfg(not(unix))]
            let plan: Result<(), String> =
                Err(tr!("Windows OpenSSH can't hand its password prompt to MyXterm").to_owned());
            let view = TerminalView::open(cmd, Identity::Ssh(target), cx)?;
            match plan {
                #[cfg(unix)]
                Ok(plan) => view.update(cx, |v, cx| v.start_system_sign_in(plan, cx)),
                #[cfg(not(unix))]
                Ok(()) => {}
                // Said in the pane instead of a Remember box that would do nothing (BUG-020).
                Err(why) => {
                    if let Some(text) = crate::ssh_tab::unavailable_note(entry.as_ref(), &why) {
                        view.update(cx, |v, cx| {
                            v.add_note(myxterm_sshterm::NoteLevel::Info, text, cx)
                        });
                    }
                }
            }
            return Ok(self.wire_pane(view, session, window, cx));
        }
        let sessions = self.jump_sessions(target.jump.as_deref());
        // A pane copied from a tab (Duplicate, split) whose saved session was edited since to point elsewhere: its
        // stored credentials are for the new destination, so this sign-in uses none of them (as Reconnect refuses
        // the same case). The session's PROD marking still applies.
        let moved = entry.as_ref().is_some_and(|e| {
            e.kind == Kind::Ssh
                && target_of(e).is_ok_and(|mut now| {
                    crate::who::keep_name(e, &target, &mut now);
                    now.stay_in(&target);
                    !crate::reconnect::same_destination(
                        &Identity::Ssh(now),
                        &Identity::Ssh(target.clone()),
                    )
                })
        });
        let without = entry.as_ref().map(crate::ssh_tab::without_saved_sign_in);
        let sign_in_entry = if moved {
            without.as_ref()
        } else {
            entry.as_ref()
        };
        let tmux = self.tmux_opening(&target, session.clone(), cx);
        let opened = match share {
            Some(shared) => crate::ssh_tab::open_duplicate(
                &target,
                sign_in_entry,
                &sessions,
                prod,
                shared,
                tmux.as_ref(),
                cx,
            ),
            None => {
                crate::ssh_tab::open(&target, sign_in_entry, &sessions, prod, tmux.as_ref(), cx)
            }
        };
        if let Some(client) = &tmux {
            self.tmux_opened(client, opened.as_ref().ok().map(|(v, l)| (v, l)));
        }
        let (view, link) = opened.map_err(std::io::Error::other)?;
        if moved {
            view.update(cx, |v, cx| {
                v.add_note(
                    myxterm_sshterm::NoteLevel::Info,
                    tr!("The saved session now points to another host, so its saved sign-in isn't used for this tab.")
                        .to_owned(),
                    cx,
                )
            });
        }
        let mut pane = self.wire_pane(view, session, window, cx);
        pane.link = Some(link.clone());
        let auto = self.session_files_auto(pane.session.as_deref());
        self.auto_files(&pane.view, Some(link), auto, window, cx);
        Ok(pane)
    }

    /// Whether an RDP session opens in a MyXterm tab (see [`rdp_opens_in_tab`]).
    fn rdp_in_tab(&self, entry: &Entry) -> RdpOpen {
        if entry.kind != Kind::Rdp {
            return RdpOpen::SystemClient;
        }
        if crate::edition::STORE {
            return RdpOpen::Tab;
        }
        rdp_opens_in_tab(
            entry.desktop.embed,
            self.rdp_client,
            myxterm_rdp::engine_path().is_some(),
            || {
                crate::remote_desktop::rdp_client_available(
                    crate::remote_desktop::Os::current(),
                    &crate::remote_desktop::Probe::system(),
                )
            },
        )
    }

    /// The index of the RDP tab showing saved session `entry` at its current endpoint (see
    /// [`crate::rdp_view::find_tab`]).
    fn rdp_tab_for(&self, entry: &Entry, cx: &App) -> Option<usize> {
        let want = crate::rdp_view::Endpoint::of(entry);
        let mut index = Vec::new();
        let mut tabs = Vec::new();
        for (i, t) in self.tabs.iter().enumerate() {
            if let Tab::Rdp(v) = t {
                index.push(i);
                tabs.push((
                    self.rdp_ids.get(&v.entity_id()).map(String::as_str),
                    v.read(cx).endpoint(),
                ));
            }
        }
        crate::rdp_view::find_tab(tabs, &entry.id, &want).map(|k| index[k])
    }

    /// Whether RDP tab `v` shows saved session `id` (kept here because `is_open` has no `App` to read the view).
    fn rdp_session_is(&self, v: &Entity<crate::rdp_view::RdpView>, id: &str) -> bool {
        self.rdp_ids.get(&v.entity_id()).is_some_and(|s| s == id)
    }

    /// RDP/VNC: RDP opens in a MyXterm tab when [`Self::rdp_in_tab`] says so (PROTO-003; the default wherever the
    /// RDP engine is installed); otherwise, and for VNC, the session goes to the system client (SESS-111) with the
    /// outcome (or the PROD confirmation request) as a banner notice. A system client that turns out not to exist
    /// hands an RDP session back to a tab (`on_no_system_client`).
    fn open_remote_desktop(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if entry.kind == Kind::Vnc && crate::edition::STORE {
            return self.open_vnc_tab(entry, window, cx);
        }
        if entry.kind == Kind::Vnc {
            match vnc_opens_in_tab(
                entry.desktop.embed,
                self.vnc_client,
                myxterm_vnc::engine_path().is_some(),
            ) {
                VncOpen::Tab => self.open_vnc_tab(entry, window, cx),
                VncOpen::SystemClient => self.open_in_system_client(entry, false, cx),
            }
            return;
        }
        let how = self.rdp_in_tab(entry);
        if how != RdpOpen::SystemClient {
            if how == RdpOpen::TabNoSystemClient {
                self.info = Some(
                    tr!(
                        "No RDP client is installed on this computer, so the session opens in a MyXterm tab."
                    )
                    .to_owned(),
                );
            }
            // Tunnelled sessions can't be dialled from a tab yet (it would reach the host directly): the system
            // client, which uses the tunnel, opens instead.
            if let Err(m) = crate::rdp_view::tab_supported(entry) {
                self.info = Some(m);
                self.open_in_system_client(entry, false, cx);
                return;
            }
            self.open_rdp_tab(entry, window, cx);
            return;
        }
        self.open_in_system_client(entry, true, cx);
    }

    /// Opens `entry` in the built-in RDP tab, at the end of the tab bar, and shows it.
    fn open_rdp_tab(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        match self.new_rdp_view(entry, window, cx) {
            Ok(view) => {
                let i = self.push_tab(MAIN_STRIP, Tab::Rdp(view));
                self.activate(i, window, cx);
            }
            Err(m) => {
                self.banner = Some(m);
                cx.notify();
            }
        }
    }

    /// Opens `entry` in the built-in VNC tab, at the end of the tab bar, and shows it (a live tab of the same
    /// session is shown instead).
    fn open_vnc_tab(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.tabs.iter().position(|t| {
            matches!(t, Tab::Vnc(v) if crate::vnc_view::same_session(self.vnc_ids.get(&v.entity_id()), &entry.id) && v.read(cx).is_live())
        }) {
            self.activate(i, window, cx);
            return;
        }
        match self.new_vnc_view(entry, window, cx) {
            Ok(view) => {
                let i = self.push_tab(MAIN_STRIP, Tab::Vnc(view));
                self.activate(i, window, cx);
            }
            Err(m) => {
                self.banner = Some(m);
                cx.notify();
            }
        }
    }

    /// The built-in VNC view of `entry`, wired to the workspace; the caller places it in a tab, as with
    /// [`Self::new_rdp_view`].
    pub(crate) fn new_vnc_view(
        &mut self,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Entity<crate::vnc_view::VncView>, String> {
        if let Err(m) = crate::remote_desktop::target(entry) {
            return Err(tr!(
                "Can't open \"{name}\": {why}. Edit the session.",
                name = entry.name,
                why = m
            ));
        }
        // The tunnel session, looked up now and again at every edit (its environment counts: review VNC-TUNNEL-R1 M8).
        let via = self.vnc_via(entry).cloned();
        let jumps = (via.as_ref()).map_or_else(Vec::new, |v| self.jump_sessions_of(v));
        let view = cx.new(|cx| {
            let mut v = crate::vnc_view::VncView::new(entry, via.as_ref(), window, cx);
            v.set_jumps(jumps);
            v
        });
        let last = self.watch_last(&view, &entry.id, crate::vnc_view::VncView::link_now, cx);
        self._subs.push(last);
        let sub = self.hub_subscribe(
            &view,
            cx,
            |ws, v, ev: &crate::vnc_view::VncEvent, window, cx| match ev {
                crate::vnc_view::VncEvent::OpenInSystemClient(e) => {
                    ws.open_in_system_client(e, false, cx)
                }
                crate::vnc_view::VncEvent::EditSession(id) => {
                    ws.open_editor(Some(id.clone()), Vec::new(), window, cx)
                }
                crate::vnc_view::VncEvent::OpenSshSession(id) => {
                    if let Some(e) = ws.entry_by_id(id).cloned() {
                        ws.open_entry(&e, false, window, cx);
                    }
                }
                crate::vnc_view::VncEvent::Close => {
                    let id = v.entity_id();
                    if let Some(i) = ws
                        .tabs
                        .iter()
                        .position(|t| matches!(t, Tab::Vnc(o) if o.entity_id() == id))
                    {
                        ws.request_close(vec![i], window, cx);
                    }
                }
            },
        );
        self._subs.push(sub);
        self.vnc_ids.insert(view.entity_id(), entry.id.clone());
        Ok(view)
    }

    /// The built-in RDP view of `entry`, wired to the workspace; the caller places it in a tab. Creating it moves
    /// neither the active tab nor the keyboard. `Err`: why the session can't open, as the user reads it.
    pub(crate) fn new_rdp_view(
        &mut self,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Entity<crate::rdp_view::RdpView>, String> {
        if let Err(m) = crate::remote_desktop::target(entry) {
            return Err(tr!(
                "Can't open \"{name}\": {why}. Edit the session.",
                name = entry.name,
                why = m
            ));
        }
        // Only a session in the sessions file can keep a remembered password (an imported one can't).
        let saved = self
            .store
            .as_ref()
            .is_some_and(|s| s.get(&entry.id).is_some());
        if entry.credential.is_some() {
            // For "used by N sessions" when the card offers to update a refused saved password.
            self.credential_usage();
        }
        let view = cx.new(|cx| crate::rdp_view::RdpView::new(entry, saved, window, cx));
        let last = self.watch_last(&view, &entry.id, crate::rdp_view::RdpView::link_now, cx);
        self._subs.push(last);
        let sub = self.hub_subscribe(
            &view,
            cx,
            |ws, _, ev: &crate::rdp_view::RdpEvent, _, cx| match ev {
                // Asked for from the tab itself: a missing client is reported, never answered with another tab.
                crate::rdp_view::RdpEvent::OpenInSystemClient(e) => {
                    ws.open_in_system_client(e, false, cx)
                }
                crate::rdp_view::RdpEvent::AssignCredential {
                    session,
                    credential,
                    label,
                    gateway,
                } => {
                    let result = match (ws.store.as_mut(), gateway) {
                        (Some(store), None) => {
                            crate::rdp_view::assign_credential(store, session, credential)
                        }
                        (Some(store), Some(at)) => crate::rdp_view::assign_gateway_credential(
                            store, session, credential, at,
                        ),
                        (None, _) => Err(tr!("saved sessions are unavailable").to_owned()),
                    };
                    match result {
                        Ok(()) => {
                            ws.info = Some(tr!(
                                "Password remembered as \u{201c}{label}\u{201d} in the {store}.",
                                label = label,
                                store = crate::credentials_view::store_name()
                            ))
                        }
                        Err(e) => {
                            ws.banner = Some(tr!(
                                "The password was saved as \u{201c}{label}\u{201d}, but the session couldn't be updated: {e}. Pick the credential in the session editor.",
                                label = label,
                                e = e
                            ))
                        }
                    }
                    cx.notify();
                }
            },
        );
        self._subs.push(sub);
        self.rdp_ids.insert(view.entity_id(), entry.id.clone());
        Ok(view)
    }

    /// Whether opening remote-desktop session `entry` may start another application (the system RDP/VNC client)
    /// instead of a MyXterm tab. Decided without probing the disk for a client: "the system client, as in Settings"
    /// counts as leaving the app even where none turns out to be installed. The background queue never opens such
    /// a session (see [`crate::cold::Exclusion::SystemClient`]).
    pub(crate) fn desktop_leaves_app(&self, entry: &Entry) -> bool {
        // The App Store edition has no other client: only what its own tab can't carry stays behind.
        if crate::edition::STORE {
            return entry.kind == Kind::Rdp && crate::rdp_view::tab_supported(entry).is_err();
        }
        if entry.kind == Kind::Vnc {
            return vnc_opens_in_tab(
                entry.desktop.embed,
                self.vnc_client,
                myxterm_vnc::engine_path().is_some(),
            ) != VncOpen::Tab;
        }
        entry.kind == Kind::Rdp
            && desktop_leaves_app(
                entry.kind == Kind::Rdp,
                entry.desktop.embed,
                self.rdp_client,
                myxterm_rdp::engine_path().is_some(),
                crate::rdp_view::tab_supported(entry).is_ok(),
            )
    }

    /// The system client launcher (SESS-111), also the "Open in system client" fallback of an RDP tab.
    /// `tab_fallback`: an RDP session no system client can open comes back as a MyXterm tab.
    fn open_in_system_client(&mut self, entry: &Entry, tab_fallback: bool, cx: &mut Context<Self>) {
        if crate::edition::STORE {
            self.info = Some(crate::edition::see_more(
                crate::edition::no_other_app().into(),
            ));
            cx.notify();
            return;
        }
        let via = entry
            .desktop
            .tunnel_via
            .as_deref()
            .and_then(|id| self.entry_by_id(id))
            .cloned();
        let launcher = match &self.desktops {
            Some(l) => l.clone(),
            None => {
                let l = cx.new(crate::remote_desktop::Launcher::new);
                let sub = cx.subscribe(&l, |ws, _, n: &crate::remote_desktop::Notice, cx| {
                    if n.about_viewer {
                        ws.viewer_banner = Some(n.text.clone());
                    }
                    // The launcher raises each note with its severity (problems stay banners, "Opened …" is a toast).
                    crate::workspace::toasts::place(
                        n.severity,
                        n.text.clone(),
                        &mut ws.banner,
                        &mut ws.info,
                    );
                    cx.notify();
                });
                self._subs.push(sub);
                let sub = self.hub_subscribe(
                    &l,
                    cx,
                    |ws, _, n: &crate::remote_desktop::NoSystemClient, window, cx| {
                        ws.on_no_system_client(n, window, cx)
                    },
                );
                self._subs.push(sub);
                self.desktops = Some(l.clone());
                l
            }
        };
        launcher.update(cx, |l, cx| l.open(entry, via.as_ref(), tab_fallback, cx));
    }

    /// No system RDP client could open a saved session: the built-in tab opens it when the engine is installed
    /// (issue: "No app on this Mac opens .rdp files" with a working RDP engine in the bundle). Otherwise the
    /// launcher's message stays, with the reason the built-in tab isn't an option.
    fn on_no_system_client(
        &mut self,
        n: &crate::remote_desktop::NoSystemClient,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = self.entry_by_id(&n.session).cloned();
        match no_client_fallback(
            entry.is_some(),
            myxterm_rdp::engine_path().is_some(),
            entry.as_ref().map(crate::rdp_view::tab_supported),
        ) {
            Ok(()) => {
                if let Some(e) = entry {
                    self.info = Some(
                        tr!(
                            "No RDP app is installed on this computer, so the session opens in a MyXterm tab."
                        )
                        .to_owned(),
                    );
                    self.open_rdp_tab(&e, window, cx);
                }
            }
            Err(why) => {
                self.banner = Some(match why {
                    Some(why) => format!("{} {why}", n.message),
                    None => n.message.clone(),
                });
            }
        }
        cx.notify();
    }

    /// The command a split or duplicate of a local pane runs: its saved session's shell, else the default shell.
    fn local_pane_command(&self, session: Option<&str>) -> Command {
        match session.and_then(|id| self.entry_by_id(id)) {
            Some(e) if e.kind == Kind::Local => crate::shells::session_command(e).0,
            _ => local_command(None),
        }
    }

    /// Opens a serial or telnet tab (SER-001, PROTO-001). The tab appears at once; connecting happens off the UI
    /// thread and its outcome is shown in the terminal.
    fn open_stream(
        &mut self,
        spec: StreamSpec,
        identity: Identity,
        session: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match TerminalView::open_stream(spec, identity, cx) {
            Ok(view) => {
                let pane = self.wire_pane(view, session, window, cx);
                let i = self.push_tab(
                    self.strip_in(window),
                    Tab::Terminal(TermTab::single(pane, cx)),
                );
                self.activate(i, window, cx);
            }
            Err(e) => {
                self.banner = Some(platform::start_failed_message(&e, self.open_terminals()));
                cx.notify();
            }
        }
    }

    /// Terminal panes open in this window (every split pane holds its own session), for the out-of-descriptors
    /// banner (BUG-045).
    fn open_terminals(&self) -> usize {
        self.tabs
            .iter()
            .map(|t| match t {
                Tab::Terminal(t) => t.panes.len(),
                _ => 0,
            })
            .sum()
    }

    fn open_terminal(
        &mut self,
        cmd: Command,
        identity: Identity,
        session: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.new_pane(cmd, identity, session, window, cx) {
            Ok(pane) => {
                let i = self.push_tab(
                    self.strip_in(window),
                    Tab::Terminal(TermTab::single(pane, cx)),
                );
                self.activate(i, window, cx);
            }
            Err(e) => {
                self.banner = Some(platform::start_failed_message(&e, self.open_terminals()));
                cx.notify();
            }
        }
    }

    /// Starts a terminal and wires its events (title, exit, close, multi-input) to the workspace.
    fn new_pane(
        &mut self,
        cmd: Command,
        identity: Identity,
        session: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<Pane> {
        let view = TerminalView::open(cmd, identity, cx)?;
        Ok(self.wire_pane(view, session, window, cx))
    }

    /// Wires a terminal view's events (title, exit, close, multi-input) to the workspace.
    fn wire_pane(
        &mut self,
        view: Entity<TerminalView>,
        session: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Pane {
        view.update(cx, |v, cx| v.set_saved(session.is_some(), cx));
        if let Some(text) = session.as_deref().and_then(|id| self.sync_said(id)) {
            view.update(cx, |v, cx| v.say(&text, cx));
        }
        let sub = self.hub_subscribe(
            &view,
            cx,
            |ws, view, ev: &TerminalEvent, window, cx| match ev {
                TerminalEvent::TitleChanged => cx.notify(),
                TerminalEvent::Output => ws.mark_output(view, cx),
                TerminalEvent::Alert(myxterm_terminal::alerts::Alert::Bell) => {
                    ws.bell_rang(view, window, cx)
                }
                TerminalEvent::Alert(alert) => ws.pane_alert(view, alert, cx),
                // A sign-in card shown or answered, signed in, failed, ended: what the bulk-connect queue waits
                // for. These events drive it; it keeps no timer of its own for them (BUG-076).
                // Either can also mean the pane can't take input now: it leaves multi-input (never joins by it).
                TerminalEvent::Exited | TerminalEvent::Attention => {
                    // Issue #327 (Fable code review S18): the session as it was when the pane first signed in.
                    if view.read(cx).was_up()
                        && view.read(cx).auto() == &crate::auto_reconnect::Auto::Off
                        && !ws
                            .auto
                            .connected_rev
                            .contains_key(&view.entity_id().as_u64())
                    {
                        ws.auto_note_connect(view, cx);
                    }
                    ws.note_signed_in(view, cx);
                    ws.note_last_of(view, cx);
                    if matches!(ev, TerminalEvent::Exited) {
                        ws.auto_exited(view, cx);
                    }
                    ws.refresh_members_of(view, cx);
                    ws.queue_event(window, cx);
                    cx.notify()
                }
                // The pane's Files panel subscribes to this itself (ensure_files), but a tmux tab's goes from pane to
                // pane.
                TerminalEvent::CwdChanged | TerminalEvent::Submitted => {
                    ws.tmux_files_hear(view, ev, cx)
                }
                TerminalEvent::FilesWanted => {
                    if let Some(fc) = ws.file_conn_of(view, cx) {
                        view.update(cx, |v, cx| v.upload_connection(fc, cx));
                    }
                }
                // The bar of an ended session, or a sign-in card: changed copies are asked about here as well.
                TerminalEvent::CloseRequested => {
                    if !ws.edits_guard(edit_guard::GuardThen::Pane(view.clone()), window, cx) {
                        ws.close_pane_of(view, window, cx)
                    }
                }
                TerminalEvent::Input(bytes) => ws.mirror(view, cx, |v, cx| v.send_input(bytes, cx)),
                TerminalEvent::Pasted { text, mouse } => {
                    ws.mirror(view, cx, |v, cx| v.send_paste(text, *mouse, cx))
                }
                TerminalEvent::PasteStopped => ws.mirror(view, cx, |v, cx| v.stop_slow(cx)),
                TerminalEvent::ReconnectRequested(req) => ws.reconnect_pane(view, req, cx),
                TerminalEvent::AutoUp(token) => ws.auto_up(view, *token, cx),
                TerminalEvent::AutoChanged => ws.auto_changed(view, cx),
                TerminalEvent::TakenBack => ws.taken_back(view),
                TerminalEvent::DuplicateRequested => ws.duplicate_pane(view, window, cx),
                TerminalEvent::ReconnectLive => ws.reconnect_live(view, window, cx),
                TerminalEvent::ConnectionDetails => ws.open_conn_details_of(view, window, cx),
                TerminalEvent::EditSession => {
                    let id = (ws.tabs.iter())
                        .filter_map(|t| match t {
                            Tab::Terminal(t) => Some(&t.panes),
                            _ => None,
                        })
                        .flatten()
                        .find(|p| p.view == *view)
                        .and_then(|p| p.session.clone());
                    if let Some(id) = id {
                        ws.open_editor(Some(id), Vec::new(), window, cx);
                    }
                }
                TerminalEvent::ContextMenu { at, keyboard } => {
                    ws.follow_pane_focus(view, window, cx);
                    ws.open_pane_menu(view.entity_id(), *at, *keyboard, window, cx);
                }
                // A failed log may have locked the pane's input: it leaves multi-input.
                TerminalEvent::Log(t) => {
                    ws.refresh_members_of(view, cx);
                    ws.tell_log(t.clone(), cx)
                }
                TerminalEvent::AssignCredential {
                    session,
                    credential,
                    label,
                } => ws.assign_remembered(session, credential, label, cx),
                TerminalEvent::Pane(a) => ws.pane_action(view, *a, window, cx),
                TerminalEvent::MultiInputPress(press) => {
                    ws.pane_multi_input_press(view, *press, cx)
                }
                // TERM-107: only filled in; the user reads it and presses Enter.
                TerminalEvent::ConnectTo(host) => {
                    ws.follow_pane_focus(view, window, cx);
                    ws.open_palette_with(palette_placeholder(), host, window, cx);
                }
                TerminalEvent::Command { text, here } => {
                    let (source, label, prod) = ws.history_source(view, cx);
                    crate::cmd_history::record(text, source, label, prod, here.clone(), cx);
                    if ws.history.on {
                        cx.notify();
                    }
                }
            },
        );
        self._subs.push(sub);
        // Issue #327 (Fable code review 7): a closed pane leaves the automatic-reconnect scheduler, its try included.
        let pane_id = view.entity_id().as_u64();
        self._subs
            .push(cx.observe_release(&view, move |ws, _, cx| ws.auto_released(pane_id, cx)));
        // The reconnect bar re-opens this session id, never one inferred later (SSH-012). Whether the session is PROD
        // is not fixed here: `sync_safety` re-derives it whenever saved sessions or labels change (BUG-072).
        let prod_cluster = (view.read(cx).identity().container())
            .and_then(|p| p.pod())
            .is_some_and(|p| p.prod);
        let prod = prod_cluster || self.session_is_prod(session.as_deref());
        let env = match prod_cluster {
            true => Some("prod".into()),
            false => self.session_env(session.as_deref()),
        };
        let colours = self.session_colours(session.as_deref());
        let options = self.session_options(session.as_deref());
        view.update(cx, |v, cx| {
            v.bind_session(session.clone(), prod, env);
            v.set_colours(colours, cx);
            v.set_options(options, cx);
        });
        // Telnet / serial: "Send saved password" for a credential the user marked "may be sent unencrypted" (index
        // hint; the vault re-checks the keychain record, the host and PROD at every press). Never on PROD.
        let saved = self.saved_password_for(session.as_deref(), prod);
        view.update(cx, |v, _| v.set_saved_password(saved));
        // TERM-014: "Log sessions", the saved session's own "Log automatically" or a policy for PROD starts the
        // pane's log at once. Demo mode never logs.
        let forced = crate::session_log::LogPolicy::current().forces(prod);
        let auto = {
            let entry = session.as_deref().and_then(|id| self.entry_by_id(id));
            crate::session_log::effective(&self.log_settings, entry.map(|e| &e.log), forced).auto
        };
        if auto && !self.demo {
            self.start_pane_log(&view, session.as_deref(), forced, cx);
        }
        if matches!(view.read(cx).identity(), Identity::Ssh(t) if !t.is_builtin()) {
            let auto = self.session_files_auto(session.as_deref());
            self.auto_files(&view, None, auto, window, cx);
        }
        // The Files column is decided now, before the shell exists: there from the tab's first frame for a session
        // whose server had SFTP, absent otherwise. The SFTP answer that arrives later changes nothing (BUG-075).
        let auto_dock = crate::files_auto::tries_sftp(view.read(cx).identity())
            && crate::files_auto::decide(
                crate::files_auto::Sftp::None,
                self.had_sftp(session.as_deref()),
            );
        let guard = Guard::of(prod, view.read(cx).admin());
        Pane {
            view,
            session,
            files: None,
            conn: None,
            link: None,
            dock: None,
            auto_dock,
            member: Member::IDLE,
            guard,
            prod_cluster,
        }
    }

    /// "Open Files automatically" for saved session `id`: its own choice (issue #348), else Settings.
    fn session_files_auto(&self, id: Option<&str>) -> bool {
        crate::files_auto::for_session(
            self.files_auto,
            id.and_then(|id| self.entry_by_id(id))
                .and_then(|e| e.files_auto),
        )
    }

    /// "Open Files automatically" as it applies to the active tab: its focused pane's session, else Settings.
    fn active_files_auto(&self, s: usize) -> bool {
        match self.tabs.get(self.active_of(s)) {
            Some(Tab::Terminal(t)) => self.session_files_auto(t.pane().session.as_deref()),
            _ => self.files_auto,
        }
    }

    /// Whether saved session `id`'s server had SFTP the last time it answered.
    fn had_sftp(&self, id: Option<&str>) -> bool {
        id.is_some_and(|id| self.files_seen.iter().any(|s| s == id))
    }

    /// The user acted on the active tab (came to it, moved to another pane of its split, switched the setting):
    /// the automatic Files rule is read for its focused pane now. Besides a pane's opening this is the only place
    /// that writes it, so the dock never appears or disappears behind a running program (BUG-075).
    fn settle_dock(&mut self, s: usize, cx: &mut Context<Self>) {
        self.tmux_files_to_front(self.active_of(s), cx);
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) else {
            return;
        };
        let pane = t.pane();
        if !crate::files_auto::tries_sftp(pane.view.read(cx).identity()) {
            return;
        }
        let sftp = pane
            .files
            .as_ref()
            .map_or(crate::files_auto::Sftp::None, |f| f.read(cx).sftp());
        let decided = crate::files_auto::decide(sftp, self.had_sftp(pane.session.as_deref()));
        let ti = self.active_of(s);
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            t.pane_mut().auto_dock = decided;
        }
    }

    /// SFTP answered (or went) on the pane showing `view`, in the background. The workspace only learns from it:
    /// the session is remembered as having SFTP or not, for its next tab, and the status bar may say "Files
    /// ready". The dock itself does not move.
    fn sftp_changed(&mut self, view: &gpui::WeakEntity<TerminalView>, cx: &mut Context<Self>) {
        let answer = view.upgrade().and_then(|view| {
            self.tabs.iter().find_map(|t| match t {
                Tab::Terminal(t) => t.panes.iter().find(|p| p.view == view),
                _ => None,
            })
        });
        let learned = answer.and_then(|p| {
            let sftp = p.files.as_ref()?.read(cx).sftp();
            Some((p.session.clone()?, sftp))
        });
        if let Some((id, sftp)) = learned
            && !self.demo
            && self.entry_by_id(&id).is_some()
            && crate::files_auto::seen_after(&mut self.files_seen, &id, sftp)
        {
            self.save_settings();
        }
        cx.notify();
    }

    /// What the dock rule knows about the active tab.
    fn dock_tab(&self, s: usize) -> crate::files_auto::ActiveTab {
        use crate::files_auto::ActiveTab;
        match self.tabs.get(self.active_of(s)) {
            Some(Tab::Terminal(t)) => ActiveTab::Terminal {
                choice: t.pane().dock,
                decided: t.pane().auto_dock,
            },
            _ => ActiveTab::Other,
        }
    }

    /// SFTP came up on the active pane after its tab opened without the Files column: the status bar says so.
    fn files_ready(&self, s: usize, cx: &App) -> bool {
        let sftp = match self.tabs.get(self.active_of(s)) {
            Some(Tab::Terminal(t)) => t.pane().files.as_ref().map(|f| f.read(cx).sftp()),
            _ => None,
        };
        sftp.is_some_and(|sftp| {
            crate::files_auto::ready_hint(
                self.active_files_auto(s),
                self.files_hidden,
                self.dock_tab(s),
                sftp,
            )
        })
    }

    /// "Open Files automatically": once this SSH pane's shell is up, its Files panel connects in the background
    /// (never before the terminal's first frame). The dock then follows files_auto's rule; a server without SFTP
    /// stays quiet.
    fn auto_files(
        &mut self,
        view: &Entity<TerminalView>,
        link: Option<myxterm_sshterm::EngineLink>,
        auto: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !auto || !crate::files_auto::tries_sftp(view.read(cx).identity()) {
            return;
        }
        let weak = view.downgrade();
        match link {
            // Built-in engine: right after the shell opens; nothing if the tab closes or the sign-in fails first.
            // Not tied to a window (issue #342, Fable M-5): the pane may move, or its window close, meanwhile.
            Some(link) => cx
                .spawn(async move |ws, cx| {
                    if link.up().await
                        && let Some(view) = weak.upgrade()
                    {
                        let _ = ws.update(cx, |ws, cx| ws.ensure_files_for(&view, cx));
                    }
                })
                .detach(),
            // System ssh: after the first frame; the engine itself waits for the signed-in control master.
            None => {
                let ws = cx.weak_entity();
                window.on_next_frame(move |_, cx| {
                    if let Some(view) = weak.upgrade() {
                        let _ = ws.update(cx, |ws, cx| ws.ensure_files_for(&view, cx));
                    }
                });
            }
        }
    }

    /// Whether the Files dock is shown for the active tab (files_auto::dock_open). While Files as root is on in any of
    /// its panes it always is: the mark and End are in it (SFTP-101, R2 N3).
    fn dock_visible(&self, s: usize, cx: &App) -> bool {
        self.root_in_front(s, cx)
            || crate::files_auto::dock_open(
                self.active_files_auto(s),
                self.files_open,
                self.files_hidden,
                self.dock_tab(s),
            )
    }

    /// Whether pane `p` is PROD: its saved session's environment as it is now.
    fn pane_is_prod(&self, p: &Pane) -> bool {
        p.prod_cluster || self.session_is_prod(p.session.as_deref())
    }

    /// The environment of pane `p`: its saved session's, or PROD for a pod of a production cluster.
    fn pane_env(&self, p: &Pane) -> Option<String> {
        if p.prod_cluster {
            Some("prod".into())
        } else {
            self.session_env(p.session.as_deref())
        }
    }

    /// Whether pane `p` is an elevated local shell (issue #360): its own token says so, read when it started.
    fn pane_is_admin(&self, p: &Pane, cx: &App) -> bool {
        p.view.read(cx).admin()
    }

    /// Pane `p`'s multi-input class now: PROD or ADMIN panes are excluded until the user includes them (UI_SPEC §5,
    /// issue #360).
    fn pane_guard(&self, p: &Pane, cx: &App) -> Guard {
        Guard::of(self.pane_is_prod(p), self.pane_is_admin(p, cx))
    }

    /// Whether pane `p` of tab `t` receives multi-input now: the tab's multi-input is on, the pane is a member and it
    /// can take input. The strip's count, the rings and the plates ask this; delivery asks the same liveness again.
    fn pane_receives(&self, t: &TermTab, p: &Pane, cx: &App) -> bool {
        multi_input::receives(t.broadcast, p.member) && p.view.read(cx).can_take_input(cx)
    }

    /// The index of the terminal tab that holds `view`.
    fn tab_of_view(&self, view: &Entity<TerminalView>) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| matches!(t, Tab::Terminal(t) if t.panes.iter().any(|p| &p.view == view)))
    }

    /// Multi-input: applies `f` to every other member of the tab that holds `from` that can take input now (Fable
    /// M3: asked at the moment of use). A member that can't is taken out of the group, never sent to. The search
    /// stops at the tab holding the source, and the receiver lists are inline (no allocation for them; the event and
    /// each receiver's write still allocate).
    fn mirror(
        &mut self,
        from: &Entity<TerminalView>,
        cx: &mut Context<Self>,
        f: impl Fn(&mut TerminalView, &mut Context<TerminalView>),
    ) {
        let Some(ti) = self.tab_of_view(from) else {
            return;
        };
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        let Some(src) = t.panes.iter().position(|p| &p.view == from) else {
            return;
        };
        let mut targets: SmallVec<[Entity<TerminalView>; multi_input::MAX]> = SmallVec::new();
        let mut gone = false;
        for i in multi_input::receivers(t.broadcast, src, t.panes.iter().map(|p| p.member)) {
            let p = &t.panes[i];
            if p.view.read(cx).can_take_input(cx) {
                targets.push(p.view.clone());
            } else {
                gone = true;
            }
        }
        for v in targets {
            v.update(cx, |v, cx| f(v, cx));
        }
        if gone {
            self.refresh_members(ti, cx);
        }
    }

    /// Background events can only take panes out of multi-input (Fable M1): a member of tab `ti` whose class rose
    /// (it became PROD or ADMIN) or that can't take input now leaves the group with that reason. Nothing here ever
    /// takes a pane in. Also notes every pane's class, so the next rise is seen.
    fn refresh_members(&mut self, ti: usize, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        let next: SmallVec<[(Member, Guard); multi_input::MAX]> = t
            .panes
            .iter()
            .map(|p| {
                let now = self.pane_guard(p, cx);
                let live = p.view.read(cx).liveness(cx);
                (multi_input::demoted(p.member, p.guard, now, live), now)
            })
            .collect();
        let mut changed = false;
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            for (p, (m, g)) in t.panes.iter_mut().zip(next) {
                changed |= p.member != m;
                p.member = m;
                p.guard = g;
            }
        }
        // Liveness also changes what a pane's control says when its membership doesn't, and the Ready strip's count.
        self.sync_member_flags(ti, cx);
        let ready =
            matches!(self.tabs.get(ti), Some(Tab::Terminal(t)) if t.broadcast == Broadcast::Ready);
        if changed || ready {
            cx.notify();
        }
    }

    /// [`Self::refresh_members`] for every terminal tab (saved sessions or labels changed: a pane may be PROD now).
    fn refresh_all_members(&mut self, cx: &mut Context<Self>) {
        for ti in 0..self.tabs.len() {
            self.refresh_members(ti, cx);
        }
    }

    /// [`Self::refresh_members`] for the tab of `view` (its pane exited, a card came or went, its log failed).
    fn refresh_members_of(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        if let Some(ti) = self.tab_of_view(view) {
            self.refresh_members(ti, cx);
        }
    }

    /// Tells every pane of tab `ti` whether it is a multi-input member: the only multi-input state a view keeps
    /// (whether its own typing is reported for the others).
    /// It also gives each pane what its own control shows (PR A2): receiving or why not, and an arm for it.
    fn sync_member_flags(&mut self, ti: usize, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        type Flag = (Entity<TerminalView>, bool, Option<multi_input::Shown>);
        let flags: SmallVec<[Flag; multi_input::MAX]> = t
            .panes
            .iter()
            .map(|p| {
                let id = p.view.entity_id().as_u64();
                let armed = self.armed_for(t, multi_input::Target::Pane(id), cx);
                let shown = multi_input::shown(
                    t.broadcast,
                    p.member,
                    p.view.read(cx).liveness(cx),
                    self.pane_guard(p, cx),
                    armed,
                );
                (
                    p.view.clone(),
                    multi_input::receives(t.broadcast, p.member),
                    shown,
                )
            })
            .collect();
        for (v, on, shown) in flags {
            v.update(cx, |v, cx| {
                v.set_member(on, cx);
                v.set_multi_input(shown, cx);
            });
        }
    }

    /// [`Self::sync_member_flags`] for the active tab (an arm came or went: only the active tab can hold one). Issue
    /// #342: each window's active tab, since the arm may have been in any of them.
    fn sync_active_members(&mut self, cx: &mut Context<Self>) {
        for s in 0..self.strips.len() {
            self.sync_member_flags(self.active_of(s), cx);
        }
    }

    /// Enter or Space while a pane's own multi-input control has the keyboard: that control's press, which must not
    /// clear the arm it confirms.
    fn multi_input_key_claimed(&self, k: &gpui::Keystroke, window: &Window, cx: &App) -> bool {
        (k.key == "enter" || k.key == "space")
            && !k.modifiers.modified()
            && self
                .armed_pane()
                .is_some_and(|v| v.read(cx).multi_input_control_focused(window))
    }

    /// The pane an arm is for (`None` for "Include all" or no arm), in the active tab (issue #342: the armed tab,
    /// while its window shows it).
    fn armed_pane(&self) -> Option<Entity<TerminalView>> {
        let arm = self.armed.as_ref()?;
        let multi_input::Target::Pane(id) = arm.target else {
            return None;
        };
        let ti = self
            .tabs
            .iter()
            .position(|t| matches!(t, Tab::Terminal(t) if t.uid == arm.tab))
            .filter(|&ti| self.is_shown(ti))?;
        match self.tabs.get(ti) {
            Some(Tab::Terminal(t)) => t
                .panes
                .iter()
                .find(|p| p.view.entity_id().as_u64() == id)
                .map(|p| p.view.clone()),
            _ => None,
        }
    }

    /// The tab pill's multi-input sentence (`None` while off): for the active tab where the focused pane's typing
    /// goes, the strip's own sentence (A1 review M3); a background tab has no typing, only a group (A2 review M2).
    fn pill_multi_input(&self, t: &TermTab, active: bool, cx: &App) -> Option<String> {
        if t.broadcast != Broadcast::On {
            return None;
        }
        let r = t
            .panes
            .iter()
            .filter(|p| self.pane_receives(t, p, cx))
            .count();
        let n = t.panes.len();
        Some(if active {
            multi_input_sentence(self.pane_receives(t, t.pane(), cx), r, n)
        } else {
            trn!(
                safety,
                n = n,
                one = "Multi-input on: {receiving} of {n} pane is in the group",
                other = "Multi-input on: {receiving} of {n} panes are in the group",
                receiving = r
            )
        })
    }

    /// Whether a mouse press is on the armed target's own control (that pane's, or the strip's "Include all"),
    /// hit-tested in the frame on screen: a press on an overlay over it, another control, or with another button is
    /// "another press" (Fable A2 review S1).
    /// A two-step include is cleared by any mouse press other than on an include control (MULTI_HOST_SPLIT.md
    /// §2.4): a window-wide listener (only while armed), so a press on an overlay that occludes the workspace counts
    /// too (Fable A1 review S2), decided at once from where the controls were drawn. Issue #342: every window that
    /// draws the hub draws it, so a press in any of them clears the arm.
    fn arm_clear_layer(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        self.armed.as_ref()?;
        let ws = cx.weak_entity();
        Some(
            gpui::canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                        if phase == gpui::DispatchPhase::Capture {
                            let _ = ws.update(cx, |ws, cx| {
                                if !ws.press_on_include_control(ev, window, cx) {
                                    ws.disarm(cx);
                                }
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_0()
            .into_any_element(),
        )
    }

    fn press_on_include_control(&self, ev: &MouseDownEvent, window: &Window, cx: &App) -> bool {
        if ev.button != MouseButton::Left {
            return false;
        }
        match self.armed.as_ref().map(|a| a.target) {
            Some(multi_input::Target::AllGuarded) => self
                .mi_all_hitbox
                .borrow()
                .as_ref()
                .is_some_and(|h| h.is_hovered_at(ev.position, window)),
            Some(multi_input::Target::Pane(_)) => self
                .armed_pane()
                .is_some_and(|v| v.read(cx).multi_input_control_at(ev.position, window)),
            None => false,
        }
    }

    /// A press on pane `view`'s own multi-input control (PR A2): a member leaves with one press; another pane is
    /// included, with two presses when it is PROD or ADMIN. Only in the active tab, while multi-input is on.
    fn pane_multi_input_press(
        &mut self,
        view: &Entity<TerminalView>,
        press: multi_input::Press,
        cx: &mut Context<Self>,
    ) {
        // Issue #342: the tab its window shows.
        let Some(ti) = self.tab_of_view(view).filter(|&ti| self.is_shown(ti)) else {
            return;
        };
        let s = self.strip_of(ti);
        let id = view.entity_id().as_u64();
        let (member, moved) = {
            let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
                return;
            };
            if t.broadcast != Broadcast::On {
                return;
            }
            let Some(pi) = t.panes.iter().position(|p| p.view == *view) else {
                return;
            };
            let member = t.panes[pi].member.is_in();
            // The press is on this pane: it becomes the tab's focused pane (an arm is bound to the focused pane).
            let moved = !member && t.focused != pi;
            if moved {
                t.focused = pi;
            }
            (member, moved)
        };
        if member {
            if press.single() {
                self.exclude_pane(s, id, cx);
            }
            return;
        }
        if moved {
            self.disarm(cx);
        }
        self.include_press(
            s,
            multi_input::Target::Pane(id),
            press,
            std::time::Instant::now(),
            cx,
        );
    }

    /// The palette's "Multi-input: include this pane" (focused pane): one act for a plain pane; for a PROD or ADMIN
    /// one the keyboard goes to the pane's own control, where Enter, then Enter again after half a second, includes
    /// it (MULTI_HOST_SPLIT.md §2.4: never one keyboard act for a guarded host).
    fn palette_include_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.strip_in(window);
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) else {
            return;
        };
        let p = t.pane();
        if t.broadcast != Broadcast::On || p.member.is_in() {
            return;
        }
        let id = p.view.entity_id().as_u64();
        if self.pane_guard(p, cx).guarded() {
            let view = p.view.clone();
            view.update(cx, |v, cx| v.focus_multi_input_control(window, cx));
            self.info = Some(
                tr!(
                    safety,
                    "Press Enter on the pane's multi-input control, then again after half a second, to include it."
                )
                .to_string(),
            );
            cx.notify();
            return;
        }
        self.include_press(
            s,
            multi_input::Target::Pane(id),
            multi_input::Press {
                clicks: 1,
                repeat: false,
            },
            std::time::Instant::now(),
            cx,
        );
    }

    /// Tab `t`'s panes as the two-step include compares them: any change between the presses cancels the confirm.
    fn member_facts(
        &self,
        t: &TermTab,
        cx: &App,
    ) -> SmallVec<[multi_input::Fact; multi_input::MAX]> {
        t.panes
            .iter()
            .map(|p| multi_input::Fact {
                id: p.view.entity_id().as_u64(),
                member: p.member,
                guard: self.pane_guard(p, cx),
            })
            .collect()
    }

    /// Whether the include control for `target` in tab `t` shows its armed text: an arm for it that still stands.
    fn armed_for(&self, t: &TermTab, target: multi_input::Target, cx: &App) -> bool {
        self.armed.as_ref().is_some_and(|a| {
            a.target == target
                && multi_input::arm_stands(
                    a,
                    t.uid,
                    &self.member_facts(t, cx),
                    t.pane().view.entity_id().as_u64(),
                    std::time::Instant::now(),
                )
        })
    }

    /// Clears the first press of a two-step include (and its expiry timer).
    fn disarm(&mut self, cx: &mut Context<Self>) {
        self.arm_timer = None;
        if self.armed.take().is_some() {
            self.sync_active_members(cx);
            cx.notify();
        }
    }

    /// Arms a two-step include; it expires by itself after [`multi_input::ARM_MAX`] (a one-shot timer that exists
    /// only while armed).
    fn arm(&mut self, arm: multi_input::Arm, cx: &mut Context<Self>) {
        self.armed = Some(arm);
        self.arm_timer = Some(cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(multi_input::ARM_MAX).await;
            let _ = ws.update(cx, |ws, cx| ws.disarm(cx));
        }));
        self.sync_active_members(cx);
        cx.notify();
    }

    /// Splits the active terminal tab: the new pane opens the same destination. A built-in SSH pane opens a new shell
    /// on the source pane's connection (SESS-106); a system-ssh pane reuses OpenSSH's control socket where it has one.
    fn split(&mut self, layout: Layout, window: &mut Window, cx: &mut Context<Self>) {
        let ti = self.active_in(window);
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            // R1 S12: on a cold tab the reason is that it isn't connected, not that it isn't a terminal.
            self.banner = Some(if matches!(self.tabs.get(ti), Some(Tab::Cold(_))) {
                tr!("This tab is not connected: press Connect first, then split it.").to_owned()
            } else {
                tr!("Open a terminal tab first, then split it.").to_owned()
            });
            cx.notify();
            return;
        };
        if t.panes.len() >= MAX_PANES {
            self.banner = Some(tr!("A tab holds at most {max} panes.", max = MAX_PANES));
            cx.notify();
            return;
        }
        if self.is_tmux(ti, cx) {
            self.tmux_split(ti, layout == Layout::Rows, cx);
            return;
        }
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        let src = t.pane();
        let identity = src.view.read(cx).identity().clone();
        let session = src.session.clone();
        let made = match &identity {
            // SESS-106: a new shell on the source pane's connection when it is up (no new sign-in).
            Identity::Ssh(target) => {
                let shared = src.link.as_ref().and_then(|l| l.shared());
                self.ssh_pane_with(target.clone(), session, shared, window, cx)
            }
            Identity::Local { .. } => {
                let cmd = self.local_pane_command(session.as_deref());
                self.new_pane(cmd, identity, session, window, cx)
            }
            // Another mosh session to the same host.
            Identity::Mosh { launch, .. } => {
                let cmd = launch.clone();
                self.new_pane(cmd, identity, session, window, cx)
            }
            // By now another pod may have the name; only the list asks for its UID.
            Identity::Pod { .. } => Err(std::io::Error::other(tr!(
                "a pod is opened from the list of pods"
            ))),
            // A serial port can only be opened once.
            Identity::Serial { port, .. } => Err(std::io::Error::new(
                std::io::ErrorKind::ResourceBusy,
                tr!(
                    "{port} is already open in this tab; a serial port can't be shared",
                    port = port
                ),
            )),
            // Another telnet connection to the same host.
            Identity::Telnet { host, port, via } => {
                // The split's saved session, if any, says which terminal type to announce (TERM-126).
                let term = session
                    .as_deref()
                    .and_then(|id| self.entry_by_id(id))
                    .and_then(|e| e.term_type().ok())
                    .unwrap_or(myxterm_sessions::DEFAULT_TERM)
                    .to_string();
                let size = (100, 30);
                let spec = crate::backends::telnet_spec(host, *port, &term, size, via.clone());
                TerminalView::open_stream(spec, identity, cx)
                    .map(|view| self.wire_pane(view, session, window, cx))
            }
        };
        match made {
            Ok(pane) => {
                let focus = pane.view.focus_handle(cx);
                let at = match self.tabs.get(ti) {
                    Some(Tab::Terminal(t)) => t.focused + 1,
                    _ => 0,
                };
                self.insert_pane(ti, at, pane, Some(layout), cx);
                self.tabs_changed(cx);
                window.focus(&focus, cx);
                cx.notify();
            }
            Err(e) => {
                self.banner = Some(tr!("Couldn't split: {e}", e = e));
                cx.notify();
            }
        }
    }

    fn focus_pane(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.asks_in(window) {
            return;
        }
        let s = self.strip_in(window);
        let ti = self.active_of(s);
        self.tmux_unzoom(ti, cx);
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            let n = t.panes.len() as isize;
            t.focused = ((t.focused as isize + delta).rem_euclid(n)) as usize;
            let focus = t.pane().view.focus_handle(cx);
            window.focus(&focus, cx);
            self.settle_dock(s, cx);
            cx.notify();
        }
    }

    fn cycle_layout(&mut self, s: usize, cx: &mut Context<Self>) {
        let ti = self.active_of(s);
        if self.tmux_next_layout(ti, cx) {
            return;
        }
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            t.layout = match t.layout {
                Layout::Columns => Layout::Rows,
                Layout::Rows => Layout::Grid,
                Layout::Grid => Layout::Columns,
            };
            t.fit_splits();
            cx.notify();
        }
    }

    /// Opens a new tab to the destination of tab `ti`'s focused pane. A built-in SSH tab whose connection is up opens
    /// a new shell on that connection, with no new sign-in (SESS-106).
    fn duplicate_tab(&mut self, ti: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.duplicate_tab_with(ti, true, window, cx);
    }

    /// [`Workspace::duplicate_tab`]; `share: false` always signs in anew ("Duplicate, new sign-in").
    fn duplicate_tab_with(
        &mut self,
        ti: usize,
        share: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tmux_new_window(ti, cx) {
            return;
        }
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        let p = t.pane();
        let identity = p.view.read(cx).identity().clone();
        let session = p.session.clone();
        let cmd = match &identity {
            Identity::Ssh(target) => {
                let target = target.clone();
                let shared = share
                    .then(|| p.link.as_ref().and_then(|l| l.shared()))
                    .flatten();
                self.open_ssh_with(target, session, shared, window, cx);
                return;
            }
            // A plain local shell duplicates into the folder it is in, when that is known and still there; a saved
            // local session keeps its own command and folder.
            Identity::Local { .. }
                if session
                    .as_deref()
                    .and_then(|id| self.entry_by_id(id))
                    .is_none_or(|e| e.kind != Kind::Local) =>
            {
                local_command(crate::tab_menu::local_dir(
                    p.view.read(cx).local_folder().as_deref(),
                ))
            }
            Identity::Local { .. } => self.local_pane_command(session.as_deref()),
            Identity::Mosh { launch, .. } => launch.clone(),
            Identity::Pod { .. } => {
                self.banner = Some(tr!("Open the pod again from the list of pods.").to_owned());
                cx.notify();
                return;
            }
            Identity::Serial { .. } => {
                self.banner = Some(tr!("A serial port can only be open in one tab.").to_owned());
                cx.notify();
                return;
            }
            Identity::Telnet { .. } => {
                // Stream sessions reopen through their saved entry (a new TCP connection).
                match session
                    .as_deref()
                    .and_then(|id| self.entry_by_id(id))
                    .cloned()
                {
                    Some(e) => self.open_entry(&e, true, window, cx),
                    None => {
                        self.banner =
                            Some(tr!("Save this Telnet session to duplicate it.").to_owned());
                        cx.notify();
                    }
                }
                return;
            }
        };
        self.open_terminal(cmd, identity, session, window, cx);
    }

    /// What the close sheet says about one live pane: its remote target (none for a local shell) and its own
    /// session's environment (APP_REVIEW_R1 #14).
    fn closing_pane(&self, p: &Pane, cx: &App) -> crate::close_sheet::LivePane {
        use crate::close_sheet::{LivePane, Remote};
        let saved = p
            .session
            .as_deref()
            .and_then(|id| self.entry_by_id(id))
            .map(|e| e.name.clone());
        let remote = match p.view.read(cx).identity() {
            Identity::Local { .. } => None,
            Identity::Ssh(t) => Some(Remote {
                name: saved.unwrap_or_else(|| t.host.clone()),
                address: t.place(),
                jump: t.jump.clone(),
            }),
            Identity::Mosh { label, .. } => Some(Remote {
                name: saved.unwrap_or_else(|| label.clone()),
                address: format!("{label} (mosh)"),
                jump: None,
            }),
            Identity::Pod { place } => Some(Remote {
                name: connect::container_words(place),
                address: format!("{} (kubectl)", place.name),
                jump: None,
            }),
            Identity::Telnet { host, port, via } => Some(Remote {
                name: saved.unwrap_or_else(|| host.clone()),
                address: if *port == myxterm_sessions::TELNET_PORT {
                    format!("{host} (Telnet)")
                } else {
                    format!("{host}:{port} (Telnet)")
                },
                jump: via.as_ref().map(|v| v.name.clone()),
            }),
            Identity::Serial { port, settings, .. } => Some(Remote {
                name: saved.unwrap_or_else(|| port.clone()),
                address: format!("{port} {settings}"),
                jump: None,
            }),
        };
        LivePane {
            remote,
            env: self.pane_env(p),
            admin: self.pane_is_admin(p, cx),
        }
    }

    /// Every live session in `tabs`, as the close, quit and restart sheets name them.
    pub(super) fn live_in(&self, tabs: &[usize], cx: &App) -> Vec<crate::close_sheet::LivePane> {
        let panes = |i: &usize| match self.tabs.get(*i) {
            Some(Tab::Terminal(t)) => t.panes.iter(),
            _ => [].iter(),
        };
        tabs.iter()
            .flat_map(panes)
            .filter(|p| !p.view.read(cx).exited())
            .map(|p| self.closing_pane(p, cx))
            .chain(tabs.iter().filter_map(|i| match self.tabs.get(*i) {
                // An RDP tab is one live remote session (lab finding 2026-11-29: it counted as none).
                Some(Tab::Rdp(v)) if v.read(cx).is_live() => {
                    let r = v.read(cx);
                    Some(crate::close_sheet::LivePane {
                        remote: Some(crate::close_sheet::Remote {
                            name: r.title(),
                            address: r.close_label(),
                            jump: None,
                        }),
                        env: r.environment(),
                        admin: false,
                    })
                }
                Some(Tab::Vnc(v)) if v.read(cx).is_live() => {
                    let r = v.read(cx);
                    Some(crate::close_sheet::LivePane {
                        remote: Some(crate::close_sheet::Remote {
                            name: r.title(),
                            address: r.close_label(),
                            jump: None,
                        }),
                        env: r.environment(),
                        admin: false,
                    })
                }
                // A loaded PROD web page confirms with its host (tab review W13); others close at once.
                Some(Tab::Web(v)) if v.read(cx).is_live() && v.read(cx).is_prod() => {
                    let r = v.read(cx);
                    Some(crate::close_sheet::LivePane {
                        remote: Some(crate::close_sheet::Remote {
                            name: r.title(),
                            address: r.host_label(),
                            jump: None,
                        }),
                        env: r.environment(),
                        admin: false,
                    })
                }
                Some(Tab::Commander(v)) if v.read(cx).asks_on_close(cx) => {
                    let r = v.read(cx);
                    Some(crate::close_sheet::LivePane {
                        remote: Some(crate::close_sheet::Remote {
                            name: r.title(),
                            address: r.label().to_string(),
                            jump: None,
                        }),
                        env: r.environment(),
                        admin: false,
                    })
                }
                _ => None,
            }))
            .collect()
    }

    /// The running "Run on hosts" jobs in `tabs`.
    pub(super) fn runs_in(&self, tabs: &[usize], cx: &App) -> usize {
        tabs.iter()
            .filter(
                |i| matches!(self.tabs.get(**i), Some(Tab::RunOn(v)) if v.read(cx).is_running()),
            )
            .count()
    }

    /// The close sheet's words for the pending close: every live pane it ends (APP_REVIEW_R1 #14).
    fn close_sheet_text(&self, tabs: &[usize], cx: &App) -> crate::close_sheet::Sheet {
        use crate::close_sheet::Scope;
        if self.pending_disconnect
            && let Some(&i) = tabs.first()
        {
            return self.disconnect_sheet_text(i, cx);
        }
        if let Some(sheet) = self.tmux_sheet(tabs, cx) {
            return sheet;
        }
        let panes = |i: &usize| match self.tabs.get(*i) {
            Some(Tab::Terminal(t)) => t.panes.as_slice(),
            _ => &[],
        };
        let (scope, live): (Scope, Vec<_>) = match &self.pending_pane {
            Some(v) => (
                Scope::Pane,
                (0..self.tabs.len())
                    .flat_map(|i| panes(&i).iter())
                    .filter(|p| &p.view == v)
                    .map(|p| self.closing_pane(p, cx))
                    .collect(),
            ),
            None => (
                if self.pending_quit {
                    Scope::Quit
                } else if tabs.len() == 1 {
                    Scope::Tab(
                        self.tabs
                            .get(tabs[0])
                            .map(|t| self.tab_title(t, cx))
                            .unwrap_or_default(),
                    )
                } else {
                    Scope::Tabs(tabs.len())
                },
                self.live_in(tabs, cx),
            ),
        };
        // A running "Run on hosts" counts as live for the guard: the sheet says it is cancelled (TAB_MENU_R1 S2).
        let runs = if self.pending_pane.is_some() {
            0
        } else {
            self.runs_in(tabs, cx)
        };
        let (names, left) = if self.pending_pane.is_some() {
            Default::default()
        } else {
            self.files_left_by(tabs, cx)
        };
        if self.pending_quit {
            let sheet = crate::close_sheet::quit_sheet(&live, runs, &self.quit_work(cx));
            return crate::close_sheet::with_leftovers(sheet, names, left);
        }
        // Each kind once: `close_work` counts what rides on terminal tabs, `files_work_of` a files-only tab's own connection.
        let files = if self.pending_pane.is_some() {
            0
        } else {
            self.files_work_of(tabs, cx)
        };
        let sheet = crate::close_sheet::sheet_with_runs(&scope, &live, runs);
        let sheet = crate::close_sheet::with_files_work(
            crate::close_sheet::also(sheet, &self.close_work(tabs, cx)),
            files,
        );
        crate::close_sheet::with_leftovers(sheet, names, left)
    }

    /// "Close anyway?" for tabs that still hold live sessions. PROD: no keyboard default, a click is required.
    /// Remote closes name every host they disconnect (UI_SPEC §5, APP_REVIEW_R1 #14); Cancel is selected first.
    fn close_box(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let tabs = self.pending_tabs()?;
        // Review M7: an unreviewed translation shows with its English original under it.
        let sheet = crate::close_sheet::shown(|| self.close_sheet_text(&tabs, cx));
        let prod = sheet.prod;
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::scrim())
                .occlude()
                .debug_selector(|| "close-sheet".into())
                .child(
                    div()
                        .track_focus(&self.close_focus)
                        // Tab / Shift+Tab are bound to FocusNextControl / FocusPrevControl for the whole workspace,
                        // which moved focus out of the sheet before its key handler saw them (RC1 S7.04: Tab never
                        // reached Close). The sheet takes the actions itself and moves between its two buttons.
                        .on_action(cx.listener(|ws, _: &FocusNextControl, _, cx| {
                            ws.close_sheet_step(false);
                            cx.notify();
                        }))
                        .on_action(cx.listener(|ws, _: &FocusPrevControl, _, cx| {
                            ws.close_sheet_step(true);
                            cx.notify();
                        }))
                        .on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                            // Keyboard path (UI review R2 B2/B3): Cancel is selected first; Tab / arrows move between
                            // the two buttons; Enter or Space presses the selected one. Enter alone never disconnects.
                            match ev.keystroke.key.as_str() {
                                "escape" => {
                                    ws.pending_close = None;
                                    ws.pending_disconnect = false;
                                    ws.pending_tmux_kill = false;
                                    ws.pending_quit = false;
                                    ws.pending_pane = None;
                                    ws.pending_window = None;
                                    ws.activate(ws.active_in(window), window, cx);
                                }
                                "tab" | "left" | "right" => {
                                    let back = ev.keystroke.key == "left"
                                        || (ev.keystroke.key == "tab"
                                            && ev.keystroke.modifiers.shift);
                                    ws.close_sheet_step(back);
                                    cx.notify();
                                }
                                "enter" | "space" => {
                                    if ws.close_on_move {
                                        ws.close_sheet_move(window, cx);
                                    } else if ws.close_on_confirm {
                                        ws.confirm_pending(window, cx);
                                    } else {
                                        ws.pending_close = None;
                                        ws.pending_disconnect = false;
                                        ws.pending_tmux_kill = false;
                                        ws.pending_quit = false;
                                        ws.pending_pane = None;
                                        ws.pending_window = None;
                                        ws.activate(ws.active_in(window), window, cx);
                                    }
                                }
                                _ => return,
                            }
                            cx.stop_propagation();
                        }))
                        // Width follows the content but never exceeds the window (resize bug: the confirm button ran
                        // past the box when hint + both buttons didn't fit one row).
                        .w(px(480.0))
                        .max_w(gpui::relative(0.92))
                        .p_4()
                        .bg(c(color::SURFACE))
                        .border_1()
                        .border_color(c(if prod {
                            color::PROD
                        } else {
                            color::SEPARATOR_STRONG
                        }))
                        .rounded(px(size::R_XL))
                        .shadow(theme::elevation(3))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::TEXT))
                                .when(prod, |d| d.child(env_plate("prod", true)))
                                // Issue #360: the ADMIN tag on every confirmation that ends an ADMIN shell.
                                .when(sheet.admin > 0, |d| {
                                    d.child(admin_plate().debug_selector(|| "close-admin".into()))
                                })
                                .child(sheet.title.clone()),
                        )
                        .child(
                            div()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(sheet.body.clone()),
                        )
                        // One line per remote target: its own environment plate, then the hop chain to `user@host`.
                        .when(!sheet.hosts.is_empty(), |d| {
                            // Every PROD host is listed (never "and N more"), so the list scrolls when long.
                            let mut list = div()
                                .id("close-hosts")
                                .max_h(px(220.0))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap_1();
                            for h in &sheet.hosts {
                                list = list.child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .w(px(44.0))
                                                .flex_none()
                                                .when_some(h.env.as_deref(), |d, e| {
                                                    d.child(env_plate(e, true))
                                                }),
                                        )
                                        .child(hop_chain(&h.address, h.jump.as_deref()))
                                        .when(h.panes > 1, |d| {
                                            d.child(
                                                div()
                                                    .flex_none()
                                                    .text_size(px(size::UI_SECONDARY))
                                                    .text_color(c(color::TEXT_TERTIARY))
                                                    .child(crate::close_sheet::panes_label(
                                                        h.panes,
                                                    )),
                                            )
                                        }),
                                );
                            }
                            if sheet.more > 0 {
                                list = list.child(
                                    div()
                                        .pl(px(52.0))
                                        .text_size(px(size::UI_SECONDARY))
                                        .text_color(c(color::TEXT_TERTIARY))
                                        .child(crate::close_sheet::more_label(sheet.more)),
                                );
                            }
                            d.child(crate::page_scroll::block(
                                "close-hosts-bar",
                                div().w_full().min_h_0().flex().flex_col(),
                                list,
                            ))
                        })
                        .when(!sheet.tail.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(sheet.tail.clone()),
                            )
                        })
                        .when_some(sheet.original.clone(), |d, o| {
                            d.child(crate::page_scroll::block(
                                "close-original-bar",
                                div().w_full().min_h_0().flex().flex_col(),
                                div()
                                    .id("close-original")
                                    .max_h(px(160.0))
                                    .overflow_y_scroll()
                                    .child(crate::lang::original_block(
                                        Some(o.title),
                                        vec![o.body, o.tail],
                                    )),
                            ))
                        })
                        .child(
                            div()
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(crate::close_sheet::keys_hint(prod)),
                        )
                        // Issue #227: where the question can be turned off (never for PROD, a quit or a Disconnect,
                        // which keep asking whatever the setting says).
                        .when(
                            !prod && !self.pending_quit && !self.pending_disconnect,
                            |d| {
                                d.child(
                                    div()
                                        .text_size(px(size::CAPTION))
                                        .text_color(c(color::TEXT_TERTIARY))
                                        .child(close_setting_hint()),
                                )
                            },
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .justify_end()
                                .items_center()
                                .gap_3()
                                .child(
                                    Self::button(
                                        "close-cancel",
                                        "close",
                                        crate::close_sheet::cancel_button(),
                                        false,
                                    )
                                    .when(!self.close_on_confirm && !self.close_on_move, |d| {
                                        d.shadow(theme::focus_ring())
                                    })
                                    .on_click(cx.listener(
                                        |ws, _, window, cx| {
                                            ws.pending_close = None;
                                            ws.pending_disconnect = false;
                                            ws.pending_tmux_kill = false;
                                            ws.pending_quit = false;
                                            ws.pending_pane = None;
                                            ws.pending_window = None;
                                            ws.activate(ws.active_in(window), window, cx);
                                        },
                                    )),
                                )
                                // Issue #342: closing a detached window can also keep its sessions in the main window.
                                .when(self.pending_window.is_some(), |d| {
                                    d.child(
                                        Self::button(
                                            "close-move",
                                            "desktop",
                                            crate::close_sheet::move_to_main_button(),
                                            false,
                                        )
                                        .debug_selector(|| "close-move".into())
                                        .when(self.close_on_move, |d| d.shadow(theme::focus_ring()))
                                        .on_click(
                                            cx.listener(|ws, _, window, cx| {
                                                ws.close_sheet_move(window, cx)
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    Self::button_kind(
                                        "close-confirm",
                                        "close",
                                        gpui::SharedString::new_static(
                                            crate::close_sheet::confirm_button(
                                                self.pending_disconnect,
                                                self.pending_quit && sheet.hosts.is_empty(),
                                            ),
                                        ),
                                        ButtonKind::Danger,
                                    )
                                    // Destructive confirm: filled red when a PROD session is in it (DES-007 §5.9).
                                    .when(prod, |d| {
                                        d.bg(c(color::PROD)).text_color(c(color::ON_FILL))
                                    })
                                    .when(self.close_on_confirm, |d| d.shadow(theme::focus_ring()))
                                    .on_click(cx.listener(
                                        |ws, _, window, cx| ws.confirm_pending(window, cx),
                                    )),
                                ),
                        ),
                ),
        )
    }

    /// ⌘⌥I / Ctrl+Shift+I, the command bar, the palette and the strip's Stop: Start when the active tab's multi-input
    /// is off (or ready), Stop when it is on.
    /// "Not now" on the Ready strip: multi-input goes Off (nothing was mirrored; the toggle starts it later).
    fn dismiss_ready(&mut self, ti: usize, cx: &mut Context<Self>) {
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti)
            && t.broadcast == Broadcast::Ready
        {
            t.broadcast = Broadcast::Off;
            cx.notify();
        }
    }

    fn toggle_broadcast(&mut self, s: usize, cx: &mut Context<Self>) {
        let ti = self.active_of(s);
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        if t.broadcast == Broadcast::On {
            self.stop_multi_input(ti, cx);
        } else {
            self.start_multi_input(ti, cx);
        }
    }

    /// Writer 1 of 3, Start (MULTI_HOST_SPLIT.md §2.2): tab `ti`'s multi-input goes on, and every pane that is
    /// unguarded and can take input at this instant is a member. PROD and ADMIN panes, and panes that are signing in,
    /// ended or locked, are out with that reason until included one by one. Needs two or more panes.
    fn start_multi_input(&mut self, ti: usize, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        if t.panes.len() < 2 {
            self.banner =
                Some(tr!("Multi-input needs two or more panes: split the tab first.").to_owned());
            cx.notify();
            return;
        }
        let members: SmallVec<[(Member, Guard); multi_input::MAX]> = t
            .panes
            .iter()
            .map(|p| {
                let guard = self.pane_guard(p, cx);
                let v = p.view.read(cx);
                let member = multi_input::at_start(guard, v.liveness(cx));
                // A pane in a container joins only when the user includes it: its host may be in the group, and the
                // line meant for the host would run in both (CONTAINERS_R1 M4).
                let member = match v.identity().container() {
                    Some(_) if member.is_in() => Member::out(Why::Container),
                    _ => member,
                };
                (member, guard)
            })
            .collect();
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            t.broadcast = Broadcast::On;
            for (p, (m, g)) in t.panes.iter_mut().zip(members) {
                p.member = m;
                p.guard = g;
            }
        }
        self.disarm(cx);
        self.sync_member_flags(ti, cx);
        cx.notify();
    }

    /// Stop: tab `ti`'s multi-input goes off and every membership with it (a later Start decides afresh).
    fn stop_multi_input(&mut self, ti: usize, cx: &mut Context<Self>) {
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            t.broadcast = Broadcast::Off;
            for p in &mut t.panes {
                p.member = Member::IDLE;
            }
        }
        self.disarm(cx);
        self.sync_member_flags(ti, cx);
        cx.notify();
    }

    /// A press on a multi-input include control of the active tab (MULTI_HOST_SPLIT.md §2.4, Fable M4). An
    /// unguarded pane is included by one press. Anything that would add a PROD or ADMIN pane takes two: the first
    /// arms (for this tab and this target only), the second includes only with the tab's panes, memberships, guards
    /// and focus unchanged, 500 ms to 10 s after the first, and never from a multi-click or a held key. Any other key
    /// or mouse press, a tab switch or the 10 s timer clears the arm.
    fn include_press(
        &mut self,
        s: usize,
        target: multi_input::Target,
        press: multi_input::Press,
        now: std::time::Instant,
        cx: &mut Context<Self>,
    ) {
        use multi_input::{Confirm, Target};
        let ti = self.active_of(s);
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        if t.broadcast != Broadcast::On {
            return;
        }
        let two_step = match target {
            Target::AllGuarded => true,
            Target::Pane(id) => {
                let Some(p) = t.panes.iter().find(|p| p.view.entity_id().as_u64() == id) else {
                    return;
                };
                self.pane_guard(p, cx).guarded()
            }
        };
        if !two_step {
            // Not a confirm: any arm (for another target) ends here too.
            self.disarm(cx);
            if press.single()
                && let Target::Pane(id) = target
            {
                self.include_pane(ti, id, cx);
            }
            return;
        }
        let facts = self.member_facts(t, cx);
        let focused = t.pane().view.entity_id().as_u64();
        let uid = t.uid;
        if let Some(arm) = &self.armed {
            match multi_input::confirm(arm, uid, target, &facts, focused, now, press) {
                Confirm::Accept => {
                    self.disarm(cx);
                    match target {
                        Target::Pane(id) => self.include_pane(ti, id, cx),
                        Target::AllGuarded => self.include_all(ti, cx),
                    }
                    return;
                }
                Confirm::Ignore => return,
                Confirm::Cancel => self.disarm(cx),
            }
        }
        if press.single() {
            self.arm(
                multi_input::Arm {
                    tab: uid,
                    target,
                    facts,
                    focused,
                    at: now,
                },
                cx,
            );
        }
    }

    /// Writer 2 of 3, Include on one pane: the pane of tab `ti` whose view id is `id` becomes a member if it can take
    /// input now. A PROD or ADMIN pane comes here only from a confirmed two-step press.
    fn include_pane(&mut self, ti: usize, id: u64, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        if t.broadcast != Broadcast::On {
            return;
        }
        let Some(pi) = t
            .panes
            .iter()
            .position(|p| p.view.entity_id().as_u64() == id)
        else {
            return;
        };
        let guard = self.pane_guard(&t.panes[pi], cx);
        let member =
            multi_input::included(t.panes[pi].member, t.panes[pi].view.read(cx).liveness(cx));
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            t.panes[pi].member = member;
            t.panes[pi].guard = guard;
        }
        if !member.is_in() {
            self.banner = Some(cant_take_input().into());
        }
        self.sync_member_flags(ti, cx);
        cx.notify();
    }

    /// Writer 3 of 3, the confirmed "Include all PROD/ADMIN": every pane of tab `ti` that is out because it is PROD
    /// or ADMIN, and can take input now. Never a pane the user excluded, one that was added or joined, or one that
    /// is signing in.
    fn include_all(&mut self, ti: usize, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        if t.broadcast != Broadcast::On {
            return;
        }
        let next: SmallVec<[(Member, Guard); multi_input::MAX]> = t
            .panes
            .iter()
            .map(|p| {
                let live = p.view.read(cx).liveness(cx);
                (
                    multi_input::included_all(p.member, live),
                    self.pane_guard(p, cx),
                )
            })
            .collect();
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            for (p, (m, g)) in t.panes.iter_mut().zip(next) {
                p.member = m;
                p.guard = g;
            }
        }
        self.sync_member_flags(ti, cx);
        cx.notify();
    }

    /// Exclude one pane of the active tab: one act, never asked; it stays out until included again.
    fn exclude_pane(&mut self, s: usize, id: u64, cx: &mut Context<Self>) {
        let ti = self.active_of(s);
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti)
            && let Some(p) = t
                .panes
                .iter_mut()
                .find(|p| p.view.entity_id().as_u64() == id)
        {
            p.member = Member::out(Why::You);
        }
        self.disarm(cx);
        self.sync_member_flags(ti, cx);
        cx.notify();
    }

    /// "PROD included · exclude": every member of the active tab that is PROD or ADMIN goes out for its class (so
    /// "Include all" can bring it back with two presses).
    fn exclude_guarded(&mut self, s: usize, cx: &mut Context<Self>) {
        let ti = self.active_of(s);
        let Some(Tab::Terminal(t)) = self.tabs.get(ti) else {
            return;
        };
        let guards: SmallVec<[Guard; multi_input::MAX]> =
            t.panes.iter().map(|p| self.pane_guard(p, cx)).collect();
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            for (p, g) in t.panes.iter_mut().zip(guards) {
                if p.member.is_in()
                    && let Some(out) = multi_input::excluded_for(g)
                {
                    p.member = out;
                }
            }
        }
        self.disarm(cx);
        self.sync_member_flags(ti, cx);
        cx.notify();
    }

    /// Closes the pane holding `view` (the tab when it is the last pane).
    /// Output in a background tab's pane (issue #322): the tab's pill shows it until the tab is shown.
    fn mark_output(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let Some(ti) = self.tabs.iter().position(
            |t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| &p.view == view)),
        ) else {
            return;
        };
        if !self.is_shown(ti) && self.new_output.insert(self.tabs[ti].key()) {
            cx.notify();
        }
    }

    /// Keeps the "new output" watch in step with which tab is shown (issue #322), whatever changed it (a click, a
    /// close, a new tab, a drag): the shown tab's panes don't watch and its mark goes; every other terminal tab's panes
    /// watch. Writes only what changed, so a frame with nothing new costs a read per pane.
    fn sync_output_watch(&mut self, cx: &mut Context<Self>) {
        self.sync_alerts(cx.active_window().is_some(), cx);
        for s in 0..self.strips.len() {
            if self.strip_hidden(s) {
                continue;
            }
            if let Some(k) = self.tabs.get(self.active_of(s)).map(Tab::key) {
                self.new_output.remove(&k);
            }
        }
        if !self.new_output.is_empty() {
            // Closed tabs lose their mark (no allocation: a few marks, each checked against the open tabs).
            let tabs = &self.tabs;
            self.new_output
                .retain(|k| tabs.iter().any(|t| t.key() == *k));
        }
        for (i, tab) in self.tabs.iter().enumerate() {
            let Tab::Terminal(t) = tab else {
                continue;
            };
            let watch = !self.is_shown(i);
            for p in &t.panes {
                // Arming only from Off: a fired pane stays fired until shown (one event per background stay).
                if p.view.read(cx).output_watch_off() == watch {
                    p.view.update(cx, |v, _| v.set_output_watch(watch));
                }
            }
        }
    }

    fn close_pane_of(
        &mut self,
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ti) = self.tabs.iter().position(
            |t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| &p.view == view)),
        ) else {
            return;
        };
        // A pane of a tmux split ends there, and goes when tmux says so (TERM-113).
        if matches!(self.tabs.get(ti), Some(Tab::Terminal(t)) if t.panes.len() > 1)
            && self.tmux_kill_pane(view, cx)
        {
            self.activate(self.active_in(window), window, cx);
            return;
        }
        if let Some(Tab::Terminal(t)) = self.tabs.get(ti)
            && t.panes.len() > 1
        {
            if let Some(pi) = t.panes.iter().position(|p| &p.view == view) {
                // Dropping the pane ends its session (issue #342: a move takes the same path and keeps it).
                drop(self.remove_pane(ti, pi, cx));
            }
            if self.is_shown(ti) {
                self.activate(ti, window, cx);
            }
            // The closed pane may have been the one keeping its tab's place in the bulk-connect queue: no pane event
            // says so, so the queue looks now (BUG-079).
            self.queue_event(window, cx);
            cx.notify();
            return;
        }
        self.close(ti, window, cx);
    }

    /// Gives keyboard focus back to the active tab's focused pane (or the tab's own view) without other side effects.
    /// Applies a theme choice now, remembers it, and (for System) follows the OS appearance.
    fn set_theme_choice(
        &mut self,
        choice: crate::app_settings::ThemeChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_choice = choice;
        apply_theme(choice, window);
        self.save_settings();
        window.refresh();
        cx.notify();
    }

    /// Settings › Interface size (issue #347): saves the step and applies it to every window at once.
    pub(crate) fn set_ui_scale(&mut self, percent: u16, cx: &mut Context<Self>) {
        self.ui_scale = myxterm_ui_scale::step_of(percent);
        self.save_settings();
        crate::interface_size::apply(self.ui_scale, cx);
        cx.notify();
    }

    fn refocus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.keep_sheet(false, window, cx) {
            return;
        }
        match self.tabs.get(self.active_in(window)) {
            Some(Tab::Terminal(t)) => window.focus(&t.pane().view.focus_handle(cx), cx),
            Some(Tab::Home) => window.focus(&self.home_focus, cx),
            Some(Tab::Credentials(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::Tunnels(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::NetTools(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::Help(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::Keys(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::RunOn(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::Commander(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::Preview(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::Rdp(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::Vnc(v)) => window.focus(&v.focus_handle(cx), cx),
            #[cfg(feature = "agents")]
            Some(Tab::Agent(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::Web(v)) => window.focus(&v.focus_handle(cx), cx),
            Some(Tab::Cold(t)) => t.take_keyboard(window, cx),
            Some(Tab::Workspaces) => window.focus(&self.wsp.page_focus, cx),
            _ => window.focus(&self.root_focus(window), cx),
        }
    }

    /// Where `window`'s keyboard rests when no tab content has it: the main window's root, or a detached window's.
    fn root_focus(&self, window: &Window) -> FocusHandle {
        let s = self.strip_in(window);
        match &self.strips[s].focus {
            Some(f) if s != MAIN_STRIP => f.clone(),
            _ => self.focus.clone(),
        }
    }

    fn activate(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        // Issue #342: a tab shown by another window is activated in that window, which comes forward when the user
        // acted in this one (the window in front). A window still opening shows it when it opens.
        let s = self.strip_of(i);
        let here = self.strip_of_handle(window.window_handle());
        if here.is_some_and(|h| h != s) || (here.is_none() && s != MAIN_STRIP) {
            let raise = window.is_window_active();
            // TERM-101: the user asked for a tab of the hidden drop-down terminal.
            let hidden = self.strip_hidden(s);
            if self.strips[s].handle.is_none() {
                self.set_active(s, i);
                if hidden && raise {
                    self.drop_show(cx);
                }
                return;
            }
            let key = self.tabs[i].key();
            self.in_strip(self.strips[s].win, cx, move |ws, window, cx| {
                if let Some(i) = ws.tab_index(key) {
                    ws.activate(i, window, cx);
                    if raise && hidden {
                        ws.drop_show(cx);
                    } else if raise {
                        window.activate_window();
                    }
                }
            });
            return;
        }
        // Switching tabs dismisses floating UI: otherwise the palette could stay on screen with keyboard focus
        // already on the new tab, so Esc no longer reached it (found in the phase A pass). Only this window's: a
        // palette or menu open in another window keeps that window's keyboard (issue #342, Fable M-2).
        let here = self.strips[s].win;
        if self.palette.as_ref().is_some_and(|p| p.win == here) {
            self.palette = None;
        }
        if self.menu.as_ref().is_some_and(|m| m.win == here) {
            self.menu = None;
        }
        // The Add grant sheet belongs to the AI agents page: leaving the page closes it, so nothing typed can reach a
        // tab behind its scrim (step-3d-2 review S5). The page lives in the main window only (issue #342): a tab
        // switch in a detached window leaves it as it is.
        #[cfg(feature = "agents")]
        if s == MAIN_STRIP && !matches!(self.tabs[i], Tab::AgentsPage) {
            self.agents.page.draft = None;
        }
        // A two-step include armed in one tab never confirms in another (MULTI_HOST_SPLIT.md §2.4).
        let moved = self.active_of(s) != i;
        if moved {
            self.disarm(cx);
        }
        self.set_active(s, i);
        // A session edited to PROD since this cold tab was restored: the card starts on its body, not Connect.
        self.refresh_cold_gate(i);
        let key = self.tabs[i].key();
        self.tab_mru.retain(|k| *k != key);
        self.tab_mru.insert(0, key);
        self.tab_mru.truncate(256);
        // Focus set by activation is automatic, not keyboard navigation (R3 C5).
        self.tab_nav = false;
        // Coming to a tab is when the Files dock follows what SFTP answered meanwhile (BUG-075).
        self.settle_dock(s, cx);
        if self.dock_visible(s, cx) {
            self.ensure_files(s, cx);
        }
        match &self.tabs[i] {
            Tab::Terminal(t) => window.focus(&t.pane().view.focus_handle(cx), cx),
            Tab::About(_) => window.focus(&self.focus, cx),
            Tab::Help(v) => window.focus(&v.focus_handle(cx), cx),
            Tab::Credentials(v) => window.focus(&v.focus_handle(cx), cx),
            Tab::Tunnels(v) => window.focus(&v.focus_handle(cx), cx),
            Tab::NetTools(v) => {
                window.focus(&v.focus_handle(cx), cx);
                v.update(cx, |v, cx| v.came_up(cx));
            }
            Tab::Keys(v) => window.focus(&v.focus_handle(cx), cx),
            Tab::RunOn(v) => window.focus(&v.focus_handle(cx), cx),
            Tab::Settings => match &self.settings_search {
                Some(s) => window.focus(&s.focus_handle(cx), cx),
                None => window.focus(&self.focus, cx),
            },
            Tab::Commander(v) => window.focus(&v.focus_handle(cx), cx),
            Tab::Preview(v) => window.focus(&v.focus_handle(cx), cx),
            Tab::Rdp(v) => window.focus(&v.focus_handle(cx), cx),
            Tab::Vnc(v) => window.focus(&v.focus_handle(cx), cx),
            #[cfg(feature = "agents")]
            Tab::Agent(v) => window.focus(&v.focus_handle(cx), cx),
            #[cfg(feature = "agents")]
            Tab::AgentsPage => window.focus(&self.focus, cx),
            Tab::Web(v) => {
                // The page shown is the most recent (W14).
                self.web_live.touch(v.entity_id().as_u64());
                window.focus(&v.focus_handle(cx), cx)
            }
            Tab::Updates => window.focus(&self.focus, cx),
            Tab::Workspaces => window.focus(&self.wsp.page_focus, cx),
            Tab::Cold(t) => t.take_keyboard(window, cx),
            Tab::Home => window.focus(&self.home_focus, cx),
        }
        self.keep_sheet(moved, window, cx);
        // Hidden RDP tabs draw nothing and ask their server to stop sending (RDP_EMBED_R1 Q4, P-10). Only this
        // window's: another window shows its own active tab.
        let range = self.strip_range(s);
        let rdp: Vec<(usize, Entity<crate::rdp_view::RdpView>)> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(j, _)| range.contains(j))
            .filter_map(|(j, t)| match t {
                Tab::Rdp(v) => Some((j, v.clone())),
                _ => None,
            })
            .collect();
        for (j, v) in rdp {
            v.update(cx, |v, cx| v.set_visible(j == i, window, cx));
        }
        // VNC the same way; a non-PROD VNC tab dials when it is first shown (VNC-UI-R4 M1).
        let vnc: Vec<(usize, Entity<crate::vnc_view::VncView>)> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(j, _)| range.contains(j))
            .filter_map(|(j, t)| match t {
                Tab::Vnc(v) => Some((j, v.clone())),
                _ => None,
            })
            .collect();
        for (j, v) in vnc {
            v.update(cx, |v, cx| v.set_visible(j == i, window, cx));
        }
        // R1 N4: a cold tab of local shells only starts when it is looked at (no network, no credentials).
        if matches!(&self.tabs[i], Tab::Cold(t) if t.starts_at_a_look()) {
            self.connect_cold(i, workspaces_view::Why::Looked, window, cx);
        }
        self.tabs_changed(cx);
        cx.notify();
    }

    /// Creates the active SSH tab's Files panel on first use (bound to that tab's host for its lifetime).
    fn ensure_files(&mut self, s: usize, cx: &mut Context<Self>) {
        if let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) {
            let view = t.pane().view.clone();
            self.ensure_files_for(&view, cx);
        }
    }

    /// The file connection of the pane showing `view` (any tab), made on first use: on the pane's own connection, with
    /// the environment of the pane's own session.
    fn file_conn_of(
        &mut self,
        view: &Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) -> Option<Entity<FileConn>> {
        let at = |t: &Tab| match t {
            Tab::Terminal(t) => t.panes.iter().position(|p| &p.view == view),
            _ => None,
        };
        let (ti, pi) = (self.tabs.iter().enumerate()).find_map(|(i, t)| Some((i, at(t)?)))?;
        let env = match &self.tabs[ti] {
            Tab::Terminal(t) => self.session_env(t.panes[pi].session.as_deref()),
            _ => None,
        };
        let Identity::Ssh(target) = view.read(cx).identity().clone() else {
            return None;
        };
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
            return None;
        };
        // The panes of a tmux window have one between them.
        let has = |t: &TermTab| t.panes.iter().position(|p| p.conn.is_some());
        let pi = t.tmux.as_ref().and_then(|_| has(t)).unwrap_or(pi);
        let pane = &mut t.panes[pi];
        if pane.conn.is_none() {
            let link = pane.link.clone();
            pane.conn = Some(cx.new(|cx| FileConn::new(&target, link, env, cx)));
        }
        pane.conn.clone()
    }

    /// Creates the Files panel of the pane showing `view` (any tab) if it has none yet. Built-in-engine panes open
    /// SFTP on their own connection (link), system ssh panes through the control master.
    fn ensure_files_for(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let Some(ti) = self
            .tabs
            .iter()
            .position(|t| matches!(t, Tab::Terminal(t) if t.panes.iter().any(|p| &p.view == view)))
        else {
            return; // the tab closed meanwhile
        };
        if self.tmux_files_to_front(ti, cx) {
            return;
        }
        // The environment of *this pane's* session, looked up before the tab is borrowed mutably. Never the tab's
        // (the most severe across its panes): in a LAB + PROD split, Files opened from the LAB pane must not say PROD,
        // nor the PROD pane's say LAB (APP_REVIEW_R1 #1).
        let env = match &self.tabs[ti] {
            Tab::Terminal(t) => t
                .panes
                .iter()
                .find(|p| &p.view == view)
                .and_then(|p| self.session_env(p.session.as_deref())),
            _ => None,
        };
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
            return;
        };
        let Some(pane) = t.panes.iter_mut().find(|p| &p.view == view) else {
            return;
        };
        if pane.files.is_some() {
            return;
        }
        let Identity::Ssh(target) = view.read(cx).identity().clone() else {
            return;
        };
        let link = pane.link.clone();
        let cwd = view.read(cx).cwd().cloned();
        let fc = match &pane.conn {
            Some(fc) => fc.clone(),
            None => {
                let fc = cx.new(|cx| FileConn::new(&target, link, env, cx));
                pane.conn = Some(fc.clone());
                fc
            }
        };
        let panel = cx.new(|cx| {
            let mut panel = FilesPanel::new(fc, &target, cx);
            if let Some(wd) = cwd {
                panel.set_terminal_cwd(wd, cx);
            }
            panel
        });
        pane.files = Some(panel.clone());
        self.wire_files(view, &panel, cx);
        self.tmux_files_to_front(ti, cx);
        cx.notify();
    }

    /// The Files panel hears its own pane's OSC 7 reports (SFTP-003; the panel checks the host) and asks for
    /// "Open terminal here" (SFTP-105).
    fn wire_files(
        &mut self,
        view: &Entity<TerminalView>,
        panel: &Entity<FilesPanel>,
        cx: &mut Context<Self>,
    ) {
        let weak = panel.downgrade();
        self._subs
            .push(cx.subscribe(view, move |_, view, ev: &TerminalEvent, cx| {
                if view.read(cx).tmux().is_some() {
                    return; // tmux_files_hear
                }
                if matches!(ev, TerminalEvent::CwdChanged)
                    && let Some(wd) = view.read(cx).cwd().cloned()
                {
                    let _ = weak.update(cx, |p, cx| p.set_terminal_cwd(wd, cx));
                }
                if matches!(ev, TerminalEvent::Submitted) {
                    let _ = weak.update(cx, |p, cx| p.terminal_submitted(cx));
                }
            }));
        let first = view.downgrade();
        let mut root_seen = None;
        let sub = self.hub_subscribe(panel, cx, move |ws, panel, ev: &FilesEvent, window, cx| {
            // In a tmux tab it goes from pane to pane.
            let source = ws.view_with_files(panel).unwrap_or_else(|| first.clone());
            match ev {
                FilesEvent::OpenTerminalHere(dir) => {
                    if let Some(view) = source.upgrade() {
                        ws.open_terminal_here(&view, dir, window, cx);
                    }
                }
                // Nothing moves: not the dock (files_auto, BUG-075), not the keyboard.
                FilesEvent::SftpChanged => ws.sftp_changed(&source, cx),
                FilesEvent::OpenCommander => {
                    if let Some(view) = source.upgrade() {
                        ws.open_commander_for(&view, window, cx);
                    }
                }
                FilesEvent::Preview(path) => {
                    if let Some(view) = source.upgrade() {
                        ws.open_preview(&view, path, window, cx);
                    }
                }
                FilesEvent::Menu { at, keyboard } => {
                    let shown = FilesPanel::shown(panel, cx);
                    ws.open_files_menu(&shown, *at, *keyboard, window, cx)
                }
                FilesEvent::RootChanged => ws.root_changed(&source, panel, &mut root_seen, cx),
                FilesEvent::RootOver => {}
            }
        });
        self._subs.push(sub);
    }

    /// F3 in Files (SFTP-004): `path` in a tab of its own, read over the connection of the pane showing `view`. A tab
    /// that already shows it comes to the front.
    fn open_preview(
        &mut self,
        view: &Entity<TerminalView>,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ti) = (self.tabs.iter())
            .position(|t| matches!(t, Tab::Terminal(t) if t.panes.iter().any(|p| &p.view == view)))
        else {
            return;
        };
        let Some(fc) = (match &self.tabs[ti] {
            Tab::Terminal(t) => (t.panes.iter()).find(|p| &p.view == view),
            _ => None,
        })
        .and_then(|p| p.conn.clone()) else {
            return;
        };
        let open = (self.tabs.iter())
            .position(|t| matches!(t, Tab::Preview(v) if v.read(cx).is_for(&fc, path)));
        let at = match open {
            Some(i) => i,
            None => {
                let v = cx.new(|cx| crate::preview_view::PreviewView::new(&fc, path.into(), cx));
                // Like Commander: beside its SSH tab, or in the main window for a detached one.
                match self.strip_of(ti) {
                    MAIN_STRIP => self.insert_tab(MAIN_STRIP, ti + 1, Tab::Preview(v)),
                    _ => self.push_tab(MAIN_STRIP, Tab::Preview(v)),
                }
            }
        };
        self.activate(at, window, cx);
    }

    /// "Open in Commander" (SFTP-005): a Commander tab over the SFTP connection of the SSH pane showing `view`, bound
    /// to that pane's host and identity (no second sign-in; FTP_COMMANDER_R1 M4: only from an SSH tab). An open
    /// Commander for the same connection is reused.
    fn open_commander_for(
        &mut self,
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        let Some(ti) = self
            .tabs
            .iter()
            .position(|t| matches!(t, Tab::Terminal(t) if t.panes.iter().any(|p| &p.view == view)))
        else {
            return;
        };
        let env = self.tab_env(&self.tabs[ti], cx);
        let Identity::Ssh(target) = view.read(cx).identity().clone() else {
            self.banner = Some(
                tr!("The Commander opens from an SSH tab: it uses that tab's connection.")
                    .to_owned(),
            );
            cx.notify();
            return;
        };
        let title = view.read(cx).title().to_string();
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
            return;
        };
        let Some(pane) = t.panes.iter_mut().find(|p| &p.view == view) else {
            return;
        };
        let fc = match &pane.conn {
            Some(fc) => fc.clone(),
            None => {
                let link = pane.link.clone();
                let fc = cx.new(|cx| FileConn::new(&target, link, env, cx));
                pane.conn = Some(fc.clone());
                fc
            }
        };
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| matches!(t, Tab::Commander(v) if v.read(cx).connection() == &fc))
        {
            self.activate(i, window, cx);
            return;
        }
        let weak = view.downgrade();
        let commander = cx.new(|cx| CommanderView::new(fc, weak, title, cx));
        // Right after its SSH tab, so the pair stays together in the tab bar. A detached window holds terminal tabs
        // only (issue #342 step 2b): from there Commander opens at the end of the main window's tabs.
        let s = self.strip_of(ti);
        let at = if s == MAIN_STRIP {
            self.insert_tab(s, ti + 1, Tab::Commander(commander))
        } else {
            self.push_tab(MAIN_STRIP, Tab::Commander(commander))
        };
        self.activate(at, window, cx);
    }

    /// The palette / menu command: the active tab's focused SSH pane.
    fn open_commander(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.tabs.get(self.active_in(window)) {
            Some(Tab::Terminal(t)) => {
                let view = t.pane().view.clone();
                self.open_commander_for(&view, window, cx);
            }
            Some(Tab::Commander(_)) => {}
            _ => {
                self.banner = Some(
                    tr!(
                        "Open the Commander from an SSH tab: it uses that tab's connection, so there is no second sign-in."
                    )
                    .to_owned(),
                );
                cx.notify();
            }
        }
    }

    /// Opens a pane next to `source` on the same host (same control master: no second sign-in) that starts in `dir`.
    fn open_terminal_here(
        &mut self,
        source: &Entity<TerminalView>,
        dir: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut identity = source.read(cx).identity().clone();
        let Identity::Ssh(target) = &mut identity else {
            return;
        };
        // The folder is the host's, so the new pane is on the host, not in the container the tab is in.
        if target.container.take().is_some() {
            target.options.remote_command = None;
        }
        let Some(pos) = self.tabs.iter().position(
            |t| matches!(t, Tab::Terminal(t) if t.panes.iter().any(|p| &p.view == source)),
        ) else {
            return;
        };
        // Beside the windows of tmux, not among their panes (TERM-113).
        let tmux = self.is_tmux(pos, cx);
        if tmux {
            target.options.remote_command = None;
        }
        let Some(cmd) = target.command_in_dir(dir) else {
            self.banner = Some(tr!("That folder name can't be passed to a shell.").to_owned());
            cx.notify();
            return;
        };
        let session = match &self.tabs[pos] {
            Tab::Terminal(t) if t.panes.len() >= MAX_PANES => {
                self.banner = Some(tr!("A tab holds at most {max} panes.", max = MAX_PANES));
                cx.notify();
                return;
            }
            Tab::Terminal(t) => t
                .panes
                .iter()
                .find(|p| &p.view == source)
                .and_then(|p| p.session.clone()),
            _ => None,
        };
        match self.new_pane(cmd, identity.clone(), session, window, cx) {
            Ok(pane) if tmux => {
                let tab = Tab::Terminal(TermTab::single(pane, cx));
                let at = self.insert_tab(self.strip_of(pos), pos + 1, tab);
                self.activate(at, window, cx);
                self.tabs_changed(cx);
            }
            Ok(pane) => {
                let focus = pane.view.focus_handle(cx);
                let at = match self.tabs.get(pos) {
                    Some(Tab::Terminal(t)) => t
                        .panes
                        .iter()
                        .position(|p| &p.view == source)
                        .map_or(t.panes.len(), |i| i + 1),
                    _ => 0,
                };
                self.insert_pane(pos, at, pane, None, cx);
                window.focus(&focus, cx);
                cx.notify();
            }
            Err(e) => {
                self.banner = Some(tr!("Couldn't open a terminal here: {e}", e = e));
                cx.notify();
            }
        }
    }

    fn files_dock(&self, s: usize, cx: &App) -> gpui::AnyElement {
        if let Some(files) = self.dock_pane(s, cx).and_then(|p| p.files.clone()) {
            return files.into_any_element();
        }
        let local = matches!(self.tabs.get(self.active_of(s)), Some(Tab::Terminal(t)) if matches!(t.pane().view.read(cx).identity(), Identity::Local { .. }));
        div()
                    .size_full()
                    .p_3()
                    .bg(c(color::SURFACE))
                    .text_size(px(size::UI_TEXT))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(div().text_size(px(size::CAPTION)).font_weight(FontWeight::SEMIBOLD).pb_2().child(tr!(ctx = "files placeholder heading", "FILES")))
                    .child(if local {
                        tr!(
                            "Files are shown for SSH sessions. This tab is a local shell: use {manager} for local files.",
                            manager = crate::platform::file_manager()
                        )
                    } else {
                        tr!("Open an SSH session to browse its files.").to_string()
                    })
                    .into_any_element()
    }

    /// Live (not exited) terminal panes in tab `i`, and whether any of them is a PROD session.
    fn live_panes(&self, i: usize, cx: &App) -> (usize, bool) {
        match self.tabs.get(i) {
            Some(Tab::Terminal(t)) => {
                let live: Vec<&Pane> = t
                    .panes
                    .iter()
                    .filter(|p| !p.view.read(cx).exited())
                    .collect();
                let prod = live.iter().any(|p| self.pane_is_prod(p));
                (live.len(), prod)
            }
            Some(Tab::Rdp(v)) => {
                let v = v.read(cx);
                (usize::from(v.is_live()), v.is_live() && v.is_prod())
            }
            Some(Tab::Vnc(v)) => {
                let v = v.read(cx);
                (usize::from(v.is_live()), v.is_live() && v.is_prod())
            }
            // Only a loaded PROD page asks (W13).
            Some(Tab::Web(v)) => {
                let v = v.read(cx);
                let ask = v.is_live() && v.is_prod();
                (usize::from(ask), ask)
            }
            // A files-only session's own connection: its transfers and file operations end with the tab.
            Some(Tab::Commander(v)) => {
                let v = v.read(cx);
                let ask = v.asks_on_close(cx);
                (usize::from(ask), ask && v.is_prod())
            }
            // A run in progress asks once before closing; closing then behaves as Cancel (AUTO-002 B8).
            Some(Tab::RunOn(v)) => (usize::from(v.read(cx).is_running()), false),
            // A device in the middle of its firmware (SRV-001).
            Some(Tab::NetTools(v)) => (usize::from(v.read(cx).handing_out(cx) > 0), false),
            _ => (0, false),
        }
    }

    /// Whether closing `tabs` needs the close guard: a live remote session, a running Run on hosts, or a local shell
    /// that isn't idle at its prompt (S3.01). Asked once per close request, never while drawing; the local shells are
    /// checked together (one `ps` on macOS) and only when nothing else already decided it.
    fn close_asks(&self, tabs: &[usize], cx: &App) -> bool {
        // The window of a tmux tab goes on without it (TERM-113).
        let asks = |i: &usize| !self.tmux_closes_quietly(*i, cx);
        let tabs = &tabs.iter().copied().filter(asks).collect::<Vec<_>>();
        if !self.confirm_close {
            // "Confirm closing live sessions" off (issue #227): only a live PROD session, a running Run on hosts or
            // a files-only tab with transfers in progress still asks (UI_SPEC §5); other live sessions close at once.
            return tabs.iter().any(|&i| {
                let (live, prod) = self.live_panes(i, cx);
                live > 0
                    && (prod
                        || matches!(
                            self.tabs.get(i),
                            Some(Tab::RunOn(_) | Tab::Commander(_) | Tab::NetTools(_))
                        ))
            });
        }
        let mut shells = Vec::new();
        for &i in tabs {
            let (live, _) = self.live_panes(i, cx);
            if live == 0 {
                continue;
            }
            let Some(Tab::Terminal(t)) = self.tabs.get(i) else {
                return true; // a live RDP tab or a running Run on hosts
            };
            for p in &t.panes {
                let v = p.view.read(cx);
                if v.exited() {
                    continue;
                }
                match v.local_shell_pid() {
                    Some(pid) => shells.push(pid),
                    None => return true,
                }
            }
        }
        if shells.is_empty() {
            return false;
        }
        let idle = crate::shell_idle::idle_of(&shells);
        shells.iter().any(|pid| !idle.contains(pid))
    }

    /// Closes tabs, asking first when any of them still has a live session (TERM-105 close guard).
    fn request_close(&mut self, mut tabs: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        tabs.retain(|&i| i < self.tabs.len() && !matches!(self.tabs[i], Tab::Home));
        if tabs.is_empty() {
            return;
        }
        let keys = self.keys_of(&tabs);
        if self.edits_guard(edit_guard::GuardThen::Close(keys), window, cx) {
            return;
        }
        if !self.close_asks(&tabs, cx) {
            self.close_now(tabs, window, cx);
        } else if !self.sheet_taken_elsewhere(window, cx) {
            self.claim_sheet(window);
            self.menu = None;
            self.pending_disconnect = false;
            self.pending_close = Some(self.keys_of(&tabs));
            self.close_on_confirm = false;
            window.focus(&self.close_focus, cx);
            cx.notify();
        }
    }

    /// The keys (`Tab::key`) of the tabs at `idx`.
    fn keys_of(&self, idx: &[usize]) -> Vec<u64> {
        idx.iter()
            .filter_map(|&i| self.tabs.get(i).map(Tab::key))
            .collect()
    }

    /// Where the tabs with `keys` are now; a tab that is gone is skipped.
    fn indices_of(&self, keys: &[u64]) -> Vec<usize> {
        let now: Vec<u64> = self.tabs.iter().map(Tab::key).collect();
        crate::tab_menu::resolve(keys, &now)
    }

    fn tab_index(&self, key: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.key() == key)
    }

    /// The tabs the open close sheet is about, as they are now (BUG-091). A close or a Disconnect finds its tabs by
    /// key: one that went away meanwhile is skipped, a moved one is found where it is now, and a tab opened meanwhile
    /// is never added. A quit is about every tab open now, so its sheet counts what quitting really ends. A pane's
    /// close is about that pane (the list is empty; the sheet reads `pending_pane`). `None`: no sheet, or nothing it
    /// was about is left, so there is nothing to ask and nothing to close.
    fn pending_tabs(&self) -> Option<Vec<usize>> {
        let keys = self.pending_close.as_ref()?;
        if self.pending_quit {
            return Some(
                (0..self.tabs.len())
                    .filter(|&i| !matches!(self.tabs[i], Tab::Home))
                    .collect(),
            );
        }
        if let Some(v) = &self.pending_pane {
            let open = self
                .tabs
                .iter()
                .any(|t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| &p.view == v)));
            return open.then(Vec::new);
        }
        let tabs = self.indices_of(keys);
        (!tabs.is_empty()).then_some(tabs)
    }

    /// The close sheet goes away without closing anything, and the keyboard goes back to the active tab once it is
    /// drawn (`close_refocus`).
    fn drop_pending_close(&mut self) {
        if self.pending_close.take().is_some() {
            self.close_refocus = true;
        }
        self.pending_disconnect = false;
        self.pending_tmux_kill = false;
        self.reconnect_after = None;
        self.pending_quit = false;
        self.pending_pane = None;
        self.pending_window = None;
    }

    fn close_now(&mut self, mut tabs: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.pending_pane.take() {
            self.close_pane_of(&view, window, cx);
            return;
        }
        if std::mem::take(&mut self.pending_quit) {
            self.backups.restart.go();
            quit_app(cx);
            return;
        }
        tabs.sort_unstable();
        tabs.dedup();
        // The window the close was asked in shows its next tab (a close covers one window's tabs).
        let shown = self.strip_in(window);
        for &i in tabs.iter().rev() {
            if i < self.tabs.len() {
                self.remember_closed_tab(i, cx);
                let s = self.strip_of(i);
                let gone = self.remove_tab(i);
                self.forget_tab(gone.key());
                #[cfg(feature = "agents")]
                self.agents_tab_closed(&gone, cx);
                let pos = self.active_pos(s);
                if pos > i - self.strip_start(s) {
                    self.set_active_pos(s, pos - 1);
                }
            }
        }
        if self.tabs.is_empty() {
            quit_app(cx);
            return;
        }
        let next = self.active_of(shown);
        self.activate(next, window, cx);
        // A closed tab may have held a place in the bulk-connect queue.
        self.queue_event(window, cx);
        // The tab list changed (a detached window left without tabs closes after this change).
        cx.notify();
    }

    /// A closed tab's custom title, pill position, rename and menu go with it.
    fn forget_tab(&mut self, key: u64) {
        // A tab that goes while the close sheet is open (its shell exited, a queue replaced it) leaves the sheet; a
        // sheet with nothing left to close goes away and closes nothing (BUG-091). A quit stays a quit.
        if !self.pending_quit
            && let Some(keys) = self.pending_close.as_mut()
        {
            keys.retain(|k| *k != key);
            if self.pending_tabs().is_none() {
                self.drop_pending_close();
            }
        }
        self.wsp.queue.remove(key);
        // A web tab's key is its view's entity id: it no longer counts against the live-page cap (review S3).
        self.web_live.remove(key);
        self.web_ids.retain(|id, _| id.as_u64() != key);
        self.files_ids.retain(|id, _| id.as_u64() != key);
        self.tab_names.remove(&key);
        self.tab_bounds.borrow_mut().remove(&key);
        if self.renaming.as_ref().is_some_and(|r| r.key == key) {
            self.renaming = None;
        }
        if matches!(self.menu.as_ref().map(|m| &m.target), Some(MenuTarget::Tab(k)) if *k == key) {
            self.menu = None;
        }
    }

    fn close(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        self.remember_closed_tab(i, cx);
        let s = self.strip_of(i);
        let gone = self.remove_tab(i);
        self.forget_tab(gone.key());
        #[cfg(feature = "agents")]
        self.agents_tab_closed(&gone, cx);
        if self.tabs.is_empty() {
            quit_app(cx); // last tab closed: quit, like closing the last window
            return;
        }
        let next = self.active_of(s);
        self.activate(next, window, cx);
        // A closed tab may have held a place in the bulk-connect queue.
        self.queue_event(window, cx);
        // The tab list changed (a detached window left without tabs closes after this change).
        cx.notify();
    }

    /// credential id → number of saved sessions using it (shown in the Credentials tab).
    /// Saved sessions per credential id. Also published for the sign-in cards' "used by N sessions"
    /// ([`crate::vault_io::sessions_using`]).
    fn credential_usage(&self) -> std::collections::HashMap<String, usize> {
        let m = credential_usage_of(self.store.iter().flat_map(|s| s.entries()));
        crate::vault_io::set_usage(m.clone());
        m
    }

    /// BUG-089: the "used by N sessions" counts follow the sessions file. They were taken only when the Credentials
    /// tab was opened from the menu, so a session saved (or deleted, duplicated, imported) while the tab stayed open
    /// left its rows, Forget's warning and the sign-in cards' count behind ("used by 0 sessions" with a Telnet
    /// session using the credential). Cheap unless the sessions file changed: one integer compared per call.
    fn sync_credential_usage(&mut self, cx: &mut Context<Self>) {
        let rev = self.store.as_ref().map(|s| s.revision());
        if self.usage_seen == rev {
            return;
        }
        self.usage_seen = rev;
        let usage = self.credential_usage();
        for t in &self.tabs {
            if let Tab::Credentials(v) = t {
                v.update(cx, |v, cx| v.set_usage(usage.clone(), cx));
            }
        }
    }

    fn open_credentials(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let usage = self.credential_usage();
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| matches!(t, Tab::Credentials(_)))
        {
            if let Some(Tab::Credentials(v)) = self.tabs.get(i) {
                v.update(cx, |v, cx| v.set_usage(usage, cx));
            }
            self.activate(i, window, cx);
            return;
        }
        let view = cx.new(|cx| CredentialsView::new(usage, cx));
        let i = self.push_tab(MAIN_STRIP, Tab::Credentials(view));
        self.activate(i, window, cx);
    }

    fn session_snapshot(&self) -> Vec<Entry> {
        self.store
            .iter()
            .flat_map(|s| s.entries())
            .chain(self.imported.iter())
            .cloned()
            .collect()
    }

    fn open_tunnels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let sessions = self.session_snapshot();
        let view = match &self.tunnels {
            Some(v) => {
                v.update(cx, |v, cx| v.set_sessions(sessions, cx));
                v.clone()
            }
            None => {
                let v = cx.new(|cx| TunnelsView::new(sessions, cx));
                // TUN-004: "Remember this password" on a tunnel's sign-in card assigns the credential to its session.
                let sub =
                    cx.subscribe(
                        &v,
                        |ws, _, ev: &crate::tunnels_view::TunnelsEvent, cx| match ev {
                            crate::tunnels_view::TunnelsEvent::AssignCredential {
                                session,
                                credential,
                                label,
                            } => {
                                ws.assign_remembered(session, credential, label, cx);
                                // The page signs in from its own copy of the sessions: give it the updated one.
                                let sessions = ws.session_snapshot();
                                if let Some(t) = ws.tunnels.clone() {
                                    t.update(cx, |t, cx| t.set_sessions(sessions, cx));
                                }
                            }
                            crate::tunnels_view::TunnelsEvent::WhoHolds(port) => {
                                let port = *port;
                                ws.in_main(cx, move |ws, window, cx| {
                                    ws.open_nettools(window, cx);
                                    let page = ws.tabs.iter().find_map(|t| match t {
                                        Tab::NetTools(v) => Some(v.clone()),
                                        _ => None,
                                    });
                                    if let Some(v) = page {
                                        v.update(cx, |v, cx| v.who_holds(port, cx));
                                    }
                                });
                            }
                        },
                    );
                self._subs.push(sub);
                self.tunnels = Some(v.clone());
                v
            }
        };
        if let Some(i) = self.tabs.iter().position(|t| matches!(t, Tab::Tunnels(_))) {
            self.activate(i, window, cx);
            return;
        }
        let i = self.push_tab(MAIN_STRIP, Tab::Tunnels(view));
        self.activate(i, window, cx);
    }

    /// The sessions the sidebar selection stands for: selected sessions, then every session in selected folders
    /// (sub-folders included, collapsed or not), else the single selected session. Each id once, in that order.
    fn run_on_selection(&self) -> Vec<String> {
        let (mut ids, folders) = self.selection_payload();
        if let Some(store) = &self.store {
            for f in &folders {
                ids.extend(store.in_folder(f));
            }
        }
        if ids.is_empty()
            && let Some(id) = self.selected.as_deref().filter(|id| *id != "local")
        {
            ids.push(id.to_string());
        }
        let mut seen = std::collections::HashSet::new();
        ids.retain(|id| seen.insert(id.clone()));
        ids
    }

    /// Run command on hosts (AUTO-002): one tab, prefilled with the sidebar selection. Opening it never runs anything.
    fn open_run_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.run_on_selection();
        self.open_run_on_ids(ids, window, cx);
    }

    /// Run command on hosts with these saved sessions (the multi-input strip's "Run as a command…": the receivers).
    fn open_run_on_ids(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(i) = self.tabs.iter().position(|t| matches!(t, Tab::RunOn(_))) {
            if let Some(Tab::RunOn(v)) = self.tabs.get(i) {
                v.update(cx, |v, cx| v.set_selection(ids, cx));
            }
            self.activate(i, window, cx);
            return;
        }
        let ws = cx.weak_entity();
        let sessions: crate::run_on_view::SessionSource = std::rc::Rc::new(move |cx: &App| {
            ws.upgrade()
                .map(|w| w.read(cx).session_snapshot())
                .unwrap_or_default()
        });
        let ws = cx.weak_entity();
        let log_root: crate::run_on_view::LogRoot = std::rc::Rc::new(move |cx: &App| {
            ws.upgrade()
                .ok_or_else(|| tr!("the window is closing").to_owned())
                .and_then(|w| w.read(cx).log_settings.root())
        });
        let view = cx.new(|cx| RunOnView::new(ids, sessions, log_root, cx));
        let i = self.push_tab(MAIN_STRIP, Tab::RunOn(view));
        self.activate(i, window, cx);
    }

    /// Network tools (TOOL-001): one tab; its target is prefilled with the active SSH tab's host, else the selected
    /// session's host. Opening it never runs anything.
    fn open_nettools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let host = match self.tabs.get(self.active_in(window)) {
            Some(Tab::Terminal(t)) => match t.pane().view.read(cx).identity() {
                Identity::Ssh(s) => Some(s.host.clone()),
                Identity::Telnet { host, .. } => Some(host.clone()),
                _ => None,
            },
            _ => None,
        }
        .or_else(|| {
            let id = self.selected.as_deref()?;
            self.entry_by_id(id).map(|e| e.host.clone())
        })
        .filter(|h| !h.is_empty());
        if let Some(i) = self.tabs.iter().position(|t| matches!(t, Tab::NetTools(_))) {
            if let Some(Tab::NetTools(v)) = self.tabs.get(i) {
                v.update(cx, |v, cx| v.suggest(host, cx));
            }
            self.activate(i, window, cx);
            return;
        }
        let targets = Self::ssh_hosts(cx);
        let view = cx.new(|cx| NettoolsView::new(host, targets, cx));
        let sub = self.hub_subscribe(
            &view,
            cx,
            |ws, _, ev: &NettoolsEvent, window, cx| match ev {
                // The mark in the status bar.
                NettoolsEvent::Serving => cx.notify(),
                NettoolsEvent::Open(found) => ws.open_found(*found, window, cx),
            },
        );
        self._subs.push(sub);
        let i = self.push_tab(MAIN_STRIP, Tab::NetTools(view));
        self.activate(i, window, cx);
    }

    fn nettools_page(&self) -> Option<Entity<NettoolsView>> {
        self.tabs.iter().find_map(|t| match t {
            Tab::NetTools(v) => Some(v.clone()),
            _ => None,
        })
    }

    /// "Open as" on a port the network scan found (TOOL-101): as if its address was typed. Nothing the host said about
    /// itself comes along, and nothing is saved.
    fn open_found(
        &mut self,
        f: crate::nettools_scan::ScanOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::nettools_scan::OpenAs;
        let at = format!("{}:{}", f.ip, f.port);
        // l10n: not-ui addresses
        match f.how {
            OpenAs::Ssh => {
                if let Ok(target) = connect::parse(&at) {
                    self.open_quick(target, false, window, cx);
                }
            }
            OpenAs::Rdp | OpenAs::Vnc => {
                if let Some(e) = f.desktop() {
                    self.open_entry(&e, false, window, cx);
                }
            }
            OpenAs::Telnet => {
                let host = f.ip.to_string();
                let term = myxterm_sessions::DEFAULT_TERM;
                let spec = crate::backends::telnet_spec(&host, f.port, term, (100, 30), None);
                let identity = Identity::Telnet {
                    host,
                    port: f.port,
                    via: None,
                };
                self.open_stream(spec, identity, None, window, cx);
            }
            OpenAs::Http | OpenAs::Https => {
                let scheme = if f.how == OpenAs::Http {
                    "http"
                } else {
                    "https"
                };
                let mut e = myxterm_sessions::entry(&at, "", None, None);
                e.kind = Kind::Web;
                e.web.url = format!("{scheme}://{at}/");
                // Web tabs are told apart by their session; this one is none that is saved.
                e.id = format!("found:{scheme}:{at}");
                self.open_web(&e, window, cx);
                self.web_ids.retain(|_, id| *id != e.id);
            }
        }
    }

    /// Where Network tools hands out files at the moment (SRV-001).
    pub(crate) fn serving(&self, cx: &App) -> Option<String> {
        self.nettools_page()?.read(cx).serving(cx)
    }

    /// From the mark to the page that can stop it, which is in the main window.
    fn show_servers(&mut self, cx: &mut Context<Self>) {
        self.in_main(cx, |ws, window, cx| {
            let Some(page) = ws.nettools_page() else {
                return;
            };
            ws.open_nettools(window, cx);
            page.update(cx, |v, cx| v.show_servers(window, cx));
        });
    }

    /// SSH keys, agent and known hosts (SSH-014): one tab. Opening it reads ~/.ssh and known_hosts off the UI thread and
    /// never contacts the agent.
    fn open_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(i) = self.tabs.iter().position(|t| matches!(t, Tab::Keys(_))) {
            self.activate(i, window, cx);
            return;
        }
        let targets = Self::ssh_hosts(cx);
        let view = cx.new(|cx| KeysView::new(targets, cx));
        let i = self.push_tab(MAIN_STRIP, Tab::Keys(view));
        self.activate(i, window, cx);
    }

    /// [`Self::deploy_targets`] for a page that asks for them later. Never while this window is being changed.
    fn ssh_hosts(cx: &mut Context<Self>) -> crate::keys_view::TargetSource {
        let ws = cx.weak_entity();
        std::rc::Rc::new(move |cx: &App| {
            ws.upgrade()
                .map(|w| w.read(cx).deploy_targets(cx))
                .unwrap_or_default()
        })
    }

    /// Open SSH panes on the built-in engine that are signed in: where a public key can be deployed over the pane's own
    /// connection (SSH-111). System-OpenSSH panes have no engine link and are not offered.
    fn deploy_targets(&self, cx: &App) -> Vec<crate::keys_view::DeployTarget> {
        let mut out = Vec::new();
        for tab in &self.tabs {
            let Tab::Terminal(t) = tab else { continue };
            for p in &t.panes {
                let Some(link) = p.link.as_ref().filter(|l| l.is_up()) else {
                    continue;
                };
                let view = p.view.read(cx);
                let Identity::Ssh(target) = view.identity() else {
                    continue;
                };
                if target.container.is_some() {
                    continue;
                }
                let env = self.session_env(p.session.as_deref());
                out.push(crate::keys_view::DeployTarget {
                    label: format!("{} \u{2014} {}", target.label(), view.title()),
                    prod: crate::close_sheet::is_prod(env.as_deref()),
                    link: link.clone(),
                });
            }
        }
        out
    }

    /// The help tab, at one of its parts.
    pub(crate) fn open_help(&mut self, at: HelpAt, window: &mut Window, cx: &mut Context<Self>) {
        let open = (self.tabs.iter()).position(|t| matches!(t, Tab::Help(_)));
        let i = open.unwrap_or_else(|| {
            let view = cx.new(crate::help_view::HelpView::new);
            self.push_tab(MAIN_STRIP, Tab::Help(view))
        });
        if let Some(Tab::Help(v)) = self.tabs.get(i) {
            v.update(cx, |v, cx| match at {
                HelpAt::Pages => {}
                HelpAt::Licences => v.show_licences(cx),
                HelpAt::Data => v.show_data(cx),
            });
        }
        self.activate(i, window, cx);
    }

    fn open_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = cx.weak_entity();
        if let Some(i) = self.tabs.iter().position(|t| matches!(t, Tab::About(_))) {
            self.activate(i, window, cx);
            return;
        }
        let view = cx.new(|_| AboutView::new(ws));
        let i = self.push_tab(MAIN_STRIP, Tab::About(view));
        self.activate(i, window, cx);
    }

    fn duplicate_session(&mut self, id: &str, cx: &mut Context<Self>) {
        // TEAM-001: the copy is the person's own and asks nothing, so there is none before the question was answered.
        let done = match self.entry_by_id(id).map(connect::team_settled) {
            Some(Err(why)) => Err(why),
            _ => (self.store.as_mut())
                .map_or(Ok(None), |s| s.duplicate(id).map_err(|e| e.to_string())),
        };
        match done {
            Ok(Some(new)) => self.selected = Some(new),
            Ok(None) => {}
            Err(e) => self.banner = Some(tr!("Couldn't duplicate: {e}", e = e)),
        }
        cx.notify();
    }

    fn save_target(&mut self, t: &SshTarget) -> Result<String, String> {
        let store = self
            .store
            .as_mut()
            .ok_or_else(|| tr!("saved sessions are unavailable").to_owned())?;
        let mut e = myxterm_sessions::entry(&t.label(), &t.host, t.user.as_deref(), t.port);
        e.jump = t.jump.clone();
        e.identity_file = t.identity_file.clone();
        store.add(e).map_err(|e| e.to_string())
    }

    fn open_selected(&mut self, force_new: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        if id == "local" {
            self.open_local(window, cx);
            return;
        }
        if let Some(e) = self.entry_by_id(&id).cloned() {
            self.open_entry(&e, force_new, window, cx);
        }
    }

    /// A double-click on the selected sidebar row ([`Self::open_by_double_click`]); "Local" opens a local shell.
    pub(crate) fn double_click_selected(
        &mut self,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self
            .selected
            .as_deref()
            .and_then(|id| self.entry_by_id(id))
            .cloned()
        {
            Some(e) => self.open_by_double_click(&e, shift, window, cx),
            None => self.open_selected(shift, window, cx),
        }
    }

    /// A middle-click on a saved session (a sidebar row, a Hosts card or list row) opens it in a new tab, as a
    /// middle-click opens a link in a browser (SESS-104, issue #259): always a new tab, also when the session is
    /// already open, like Shift+double-click; the new tab takes focus. Never on a single left click (owner decision
    /// D2: a stray click must not open a production session); the middle button is a deliberate act.
    pub(crate) fn middle_open(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(id.to_string());
        self.open_selected(true, window, cx);
        cx.notify();
    }

    /// The one place the host filter changes: both search fields follow, and the selection stays on a match.
    pub(crate) fn set_filter(&mut self, text: String, cx: &mut Context<Self>) {
        if text == self.filter {
            return;
        }
        self.filter = text;
        for input in [self.side_filter.clone(), self.home_filter.clone()] {
            if input.read(cx).text() != self.filter {
                let f = self.filter.clone();
                input.update(cx, |i, cx| i.set_text(&f, cx));
            }
        }
        if !self.filter.is_empty() && !self.cursor_visible() {
            let first = self.first_match();
            self.set_cursor(first);
        }
        cx.notify();
    }

    /// Keys the search fields don't edit with: walk the results, open one, clear or leave. Everything else goes
    /// to the field itself (typing, selection, paste, IME).
    fn filter_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
            return;
        }
        match k.key.as_str() {
            "escape" => {
                if self.filter.is_empty() {
                    self.activate(self.active_in(window), window, cx);
                } else {
                    self.set_filter(String::new(), cx);
                }
            }
            "enter" => self.open_selected(k.modifiers.shift, window, cx),
            // Down hands the keyboard to the tree (R1 §1.8): Left/Right stay with the caret here.
            "down" => self.enter_tree(window, cx),
            // The search box keeps the keyboard on the Hosts page, so it pages the cards or the list (BUG-080);
            // Home / End stay the caret's.
            "pagedown" | "pageup" => self.page_hosts(k.key == "pagedown"),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Whether the Hosts page shows the list (chosen, or automatic above [`HOME_CARDS_MAX`] hosts) or the cards.
    fn home_list_mode(&self) -> bool {
        let total = self.store.as_ref().map_or(0, |s| s.entries().len()) + self.imported.len();
        self.home_list.unwrap_or(total > HOME_CARDS_MAX)
    }

    /// PageDown / PageUp on the Hosts page: the cards or the list move by a page.
    fn page_hosts(&mut self, down: bool) {
        let handle = if self.home_list_mode() {
            self.home_list_scroll.0.borrow().base_handle.clone()
        } else {
            self.home_scroll.clone()
        };
        let (offset, max, page) = (
            handle.offset(),
            handle.max_offset(),
            handle.bounds().size.height,
        );
        let y = paged_offset(f32::from(offset.y), f32::from(max.y), f32::from(page), down);
        handle.set_offset(gpui::point(offset.x, px(y)));
    }

    /// Whether session `id` has a tab that isn't waiting to be connected: opening it shows that tab, or reconnects it to
    /// where it was.
    fn is_open_live(&self, id: &str, cx: &App) -> bool {
        let open = self.sync_open_tabs();
        open.iter().any(|(view, of)| {
            of == id
                && !self.tabs.iter().any(
                    |t| matches!(t, Tab::Web(v) if v.entity_id() == *view && !v.read(cx).is_live()),
                )
        })
    }

    fn is_open(&self, id: &str) -> bool {
        self.tabs.iter().any(|t| match t {
            Tab::Terminal(tt) => tt.panes.iter().any(|p| p.session.as_deref() == Some(id)),
            Tab::Rdp(v) => self.rdp_session_is(v, id),
            Tab::Vnc(v) => self.vnc_ids.get(&v.entity_id()).is_some_and(|s| s == id),
            Tab::Web(v) => self.web_ids.get(&v.entity_id()).is_some_and(|s| s == id),
            Tab::Commander(v) => self.files_ids.get(&v.entity_id()).is_some_and(|s| s == id),
            Tab::Cold(t) => t.has_session(id),
            _ => false,
        })
    }

    /// Where saved session `id` is open, for Open all: a live tab wins over one whose panes of it have ended, which
    /// wins over a tab that waits for Connect. A terminal tab is live while any pane of the session is running or
    /// connecting; once all of them ended (refused, sign-in cancelled or failed, disconnected) Open all connects
    /// them again in that tab (BUG-085: it said "already open" and left the failed tab as it was).
    fn already_open(&self, id: &str, cx: &App) -> crate::cold::AlreadyOpen {
        use crate::cold::AlreadyOpen;
        let (mut ended, mut cold) = (None, None);
        for t in &self.tabs {
            match t {
                Tab::Terminal(tt) => {
                    let mut mine = tt.panes.iter().filter(|p| p.is_session(id, cx)).peekable();
                    if mine.peek().is_none() {
                        continue;
                    }
                    if mine.any(|p| !p.view.read(cx).link().is_down()) {
                        return AlreadyOpen::Live;
                    }
                    ended.get_or_insert(tt.uid);
                }
                Tab::Rdp(v) if self.rdp_session_is(v, id) => return AlreadyOpen::Live,
                Tab::Vnc(v) if self.vnc_ids.get(&v.entity_id()).is_some_and(|s| s == id) => {
                    return AlreadyOpen::Live;
                }
                Tab::Web(v) if self.web_ids.get(&v.entity_id()).is_some_and(|s| s == id) => {
                    return AlreadyOpen::Live;
                }
                Tab::Commander(v)
                    if self.files_ids.get(&v.entity_id()).is_some_and(|s| s == id) =>
                {
                    return AlreadyOpen::Live;
                }
                Tab::Cold(c) if cold.is_none() && c.has_session(id) => cold = Some(c.uid),
                _ => {}
            }
        }
        match (ended, cold) {
            (Some(k), _) => AlreadyOpen::Ended(k),
            (None, Some(k)) => AlreadyOpen::Cold(k),
            (None, None) => AlreadyOpen::No,
        }
    }

    /// Open all: the ended panes of session `id` in tab `key` that connect again in place, as their reconnect bar's
    /// Reconnect would (BUG-085), when the queue comes to the tab. Never a PROD pane: Open all never connects PROD by
    /// itself (R1 S3, S7.06); nor one with a startup command. Those are counted and their bars stay.
    fn ended_panes(&self, key: u64, id: &str, cx: &App) -> Dropped {
        let mut found = Dropped::default();
        if let Some(Tab::Terminal(t)) = self.tab_index(key).and_then(|i| self.tabs.get(i)) {
            for p in &t.panes {
                if p.is_session(id, cx) && p.view.read(cx).link().is_down() {
                    self.sort_dropped(p, &mut found, cx);
                }
            }
        }
        found
    }

    /// Connects one ended pane again, as its bar's Reconnect would. The caller leaves PROD out. One that couldn't start
    /// (the saved session is gone or points elsewhere) says why on its bar.
    fn reconnect_one(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        // The user opened it: automatic mode ends for the pane first (Fable code review S19), so a timer of its
        // never fires into the session they just started.
        if view.read(cx).auto().token().is_some() {
            self.auto.scheduler.stop(view.entity_id().as_u64());
            view.update(cx, |v, cx| v.set_auto(crate::auto_reconnect::Auto::Off, cx));
        }
        if let Some(req) = view.update(cx, |v, cx| v.begin_reconnect(cx)) {
            self.reconnect_pane(view, &req, cx);
        }
    }

    /// "Remember this password" saved `credential` (already in the OS store): the saved session `session` now signs
    /// in with it. One update of the sessions file (an id, never a secret). A failure is a banner, never a retry.
    /// A credential was added, changed or removed outside the Credentials tab: an open one re-reads the index.
    fn credentials_changed(&mut self, cx: &mut Context<Self>) {
        let usage = self.credential_usage();
        for t in &self.tabs {
            if let Tab::Credentials(v) = t {
                v.update(cx, |v, cx| v.reload(usage.clone(), cx));
            }
        }
        cx.notify();
    }

    fn assign_remembered(
        &mut self,
        session: &str,
        credential: &str,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        let s3 = (self.entry_by_id(session)).is_some_and(|e| e.kind == myxterm_sessions::Kind::S3);
        let result = match self.store.as_mut() {
            Some(store) => crate::rdp_view::assign_credential(store, session, credential),
            None => Err(tr!("saved sessions are unavailable").to_owned()),
        };
        match result {
            Ok(()) => {
                let store = crate::credentials_view::store_name();
                self.info = Some(if s3 {
                    tr!(
                        "Key remembered as \u{201c}{label}\u{201d} in the {store}.",
                        label = label,
                        store = store
                    )
                } else {
                    tr!(
                        "Password remembered as \u{201c}{label}\u{201d} in the {store}.",
                        label = label,
                        store = store
                    )
                });
                // An open Credentials tab shows the new row and its usage count.
                let usage = self.credential_usage();
                for t in &self.tabs {
                    if let Tab::Credentials(v) = t {
                        v.update(cx, |v, cx| v.reload(usage.clone(), cx));
                    }
                }
            }
            Err(e) if s3 => {
                self.banner = Some(tr!(
                    "The key was saved as \u{201c}{label}\u{201d}, but the session couldn't be updated: {e}. Pick the credential in the session editor.",
                    label = label,
                    e = e
                ));
            }
            Err(e) => {
                self.banner = Some(tr!(
                    "The password was saved as \u{201c}{label}\u{201d}, but the session couldn't be updated: {e}. Pick the credential in the session editor.",
                    label = label,
                    e = e
                ));
            }
        }
        cx.notify();
    }

    /// Saved SSH sessions that may be one of the hops of a `jump` chain (their own credentials sign in to those jump
    /// hosts; `ssh_tab` matches host, port and user exactly). Empty without a jump chain, so 10k sessions cost nothing
    /// on a direct connection. No secret is in them.
    fn jump_sessions(&self, jump: Option<&str>) -> Vec<Entry> {
        let Some(jump) = jump.map(str::to_ascii_lowercase) else {
            return Vec::new();
        };
        self.store
            .as_ref()
            .map(|s| {
                s.entries()
                    .iter()
                    .filter(|e| {
                        e.kind == Kind::Ssh
                            && !e.host.trim().is_empty()
                            && jump.contains(&e.host.trim().to_ascii_lowercase())
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The saved session a VNC entry tunnels through, if any and if it still exists.
    fn vnc_via(&self, entry: &Entry) -> Option<&Entry> {
        entry
            .desktop
            .tunnel_via
            .as_deref()
            .and_then(|id| self.entry_by_id(id))
    }

    /// The SSH session a Telnet session goes through (TUN-101); an error when it names one that can't be used.
    pub(crate) fn telnet_via(
        &self,
        e: &Entry,
    ) -> Result<Option<Box<crate::telnet_via::Through>>, String> {
        crate::telnet_via::of(e, &self.via_session_of(e))
    }

    /// The saved session `e` names as its way in, and those of its jump hosts (for their key files).
    fn via_session_of(&self, e: &Entry) -> Vec<Entry> {
        let Some(v) = (e.desktop.tunnel_via.as_deref()).and_then(|id| self.entry_by_id(id)) else {
            return Vec::new();
        };
        let mut all = vec![v.clone()];
        all.extend(self.jump_sessions_of(v));
        all
    }

    /// The saved SSH sessions at the addresses of `v`'s jump hosts.
    fn jump_sessions_of(&self, v: &Entry) -> Vec<Entry> {
        let Some(jump) = v.jump.as_deref().filter(|j| !j.trim().is_empty()) else {
            return Vec::new();
        };
        let hosts: Vec<&str> = (jump.split(','))
            .map(|h| h.rsplit_once('@').map_or(h, |(_, h)| h).trim())
            .collect();
        let at = |e: &Entry| {
            let host = e.host.trim();
            !host.is_empty()
                && hosts.iter().any(|h| {
                    h.strip_prefix('[')
                        .unwrap_or(h)
                        .get(..host.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(host))
                })
        };
        (self.store.iter().flat_map(|s| s.entries()))
            .chain(&self.imported)
            .filter(|e| e.kind == Kind::Ssh && e.id != v.id && at(e))
            .cloned()
            .collect()
    }

    fn entry_by_id(&self, id: &str) -> Option<&Entry> {
        self.store
            .as_ref()
            .and_then(|s| s.entries().iter().find(|e| e.id == id))
            .or_else(|| self.imported.iter().find(|e| e.id == id))
            .or_else(|| self.detached.iter().find(|e| e.id == id))
    }

    /// Issues #330, #442: the saved session's own terminal colours (none for unsaved panes).
    fn session_colours(&self, session: Option<&str>) -> crate::env_tint::SessionColours {
        session
            .and_then(|id| self.entry_by_id(id))
            .map(|e| crate::env_tint::SessionColours::of(&e.look))
            .unwrap_or_default()
    }

    /// The saved session's own terminal options (all as in Settings for unsaved panes).
    fn session_options(
        &self,
        session: Option<&str>,
    ) -> myxterm_sessions::terminal::TerminalOptions {
        session
            .and_then(|id| self.entry_by_id(id))
            .map(|e| e.terminal.clone())
            .unwrap_or_default()
    }

    /// The environment of a saved session id (none for local panes and unsaved tabs).
    fn session_env(&self, session: Option<&str>) -> Option<String> {
        session
            .and_then(|id| self.entry_by_id(id))
            .and_then(|e| self.guarded(e).environment.clone())
    }

    /// The tab's environment: the most severe one across all its panes, so a split with an unfocused PROD pane still
    /// carries PROD in the tab bar (PREMIUM_R3 T2). The status bar keeps the focused pane's (where keys go).
    fn tab_env(&self, tab: &Tab, cx: &App) -> Option<String> {
        match tab {
            Tab::Terminal(t) => most_severe_env(t.panes.iter().map(|p| self.pane_env(p))),
            Tab::Commander(v) => v.read(cx).environment(),
            Tab::Preview(v) => v.read(cx).environment(),
            Tab::Rdp(v) => v.read(cx).environment(),
            Tab::Vnc(v) => v.read(cx).environment(),
            Tab::Web(v) => v.read(cx).environment(),
            Tab::Cold(t) => self.cold_env(t),
            _ => None,
        }
    }

    /// A pane's stable title (design review R3 T6): local = the last component of its OSC 7 directory, else the shell;
    /// remote = the saved session's name, else what it was opened with (`user@host`). Never the remote-set title,
    /// which changes with every prompt.
    fn pane_title(&self, p: &Pane, cx: &App) -> String {
        let v = p.view.read(cx);
        let saved = p.session.as_deref().and_then(|id| self.entry_by_id(id));
        // A saved session is found by the name it was saved under, a local one too; any other local shell is its folder.
        if let (Identity::Local { shell }, None) = (v.identity(), saved) {
            return match v.cwd() {
                Some(d) if !d.path.is_empty() => {
                    let home =
                        crate::platform::home_dir().map(|h| h.to_string_lossy().into_owned());
                    dir_label(&d.path, home.as_deref())
                }
                _ => shell.clone(),
            };
        }
        match (saved, v.identity().container()) {
            (Some(e), Some(p)) => crate::connect::container_title(&e.name, p),
            (Some(e), None) => e.name.clone(),
            (None, _) => v.identity().default_title(),
        }
    }

    /// Who and where an SSH or mosh pane is; `None` for any other.
    fn pane_place<'a>(p: &Pane, cx: &'a App) -> Option<tab_menu::Place<'a>> {
        match p.view.read(cx).identity() {
            Identity::Ssh(t) => Some(tab_menu::Place {
                user: t.user.as_deref(),
                host: &t.host,
                port: t.port.unwrap_or(22),
            }),
            Identity::Mosh { label, .. } => Some(tab_menu::Place::of_label(label)),
            _ => None,
        }
    }

    /// Whether an open pane, in any tab, is on `me`'s host as another user (TAB_LOOK_R1 M3).
    pub(crate) fn other_user_open(&self, me: &tab_menu::Place<'_>, cx: &App) -> bool {
        use myxterm_sessions::workspaces::PaneKind;
        self.tabs.iter().any(|t| match t {
            Tab::Terminal(t) => (t.panes.iter())
                .filter_map(|p| Self::pane_place(p, cx))
                .any(|o| me.other_user_of(&o)),
            Tab::Cold(t) => t.saved.panes.iter().any(|p| match p.kind {
                PaneKind::Ssh => p
                    .address
                    .as_deref()
                    .is_some_and(|a| me.other_user_of(&tab_menu::Place::of_label(a))),
                PaneKind::Session => p
                    .session
                    .as_deref()
                    .and_then(|id| self.entry_by_id(id))
                    .filter(|e| matches!(e.kind, Kind::Ssh | Kind::Mosh))
                    .is_some_and(|e| {
                        me.other_user_of(&tab_menu::Place {
                            user: e.user.as_deref(),
                            host: &e.host,
                            port: e.port.unwrap_or(22),
                        })
                    }),
                PaneKind::Local => false,
            }),
            _ => false,
        })
    }

    /// A pane's part of its tab's title: as [`Self::pane_title`], but an unsaved SSH session is its host alone (the
    /// strip under the tab says who and where whole), unless the host is open as another user too.
    fn short_title(&self, p: &Pane, cx: &App) -> String {
        let unsaved = (p.session.as_deref())
            .and_then(|id| self.entry_by_id(id))
            .is_none();
        match Self::pane_place(p, cx).filter(|_| unsaved) {
            Some(me) => tab_menu::unsaved_title(
                &p.view.read(cx).identity().default_title(),
                self.other_user_open(&me, cx),
            ),
            None => self.pane_title(p, cx),
        }
    }

    /// The tooltip of a tab with one pane: its title, and for SSH always the whole `user@host`.
    fn one_pane_tooltip(&self, tab: &Tab, t: &TermTab, cx: &App) -> String {
        let title = self.tab_title(tab, cx);
        let p = &t.panes[0];
        let whole = p.view.read(cx).identity().default_title();
        let real = if Self::pane_place(p, cx).is_none() || title.contains(&whole) {
            title
        } else {
            format!("{title} \u{2014} {whole}") // l10n: not-ui two names
        };
        // TERM-110: the program's title whole, and below it what the tab really is.
        match self.shown_title(tab, cx) {
            shown if shown != self.tab_title(tab, cx) => format!("{shown}\n{real}"),
            _ => real,
        }
    }

    /// Which of the open tabs on the same host this one is (1: the oldest, or the only one), so that two tabs of one
    /// session don't look the same (usability review 2026-12-25, finding 10). A renamed tab isn't counted: its name
    /// already tells it apart. A local shell that isn't a saved session has its folder as title and gets no number.
    fn twin_number(&self, t: &TermTab, cx: &App) -> usize {
        let place = |t: &TermTab| {
            (t.panes.len() == 1)
                .then(|| t.panes[0].session.clone())
                .flatten()
        };
        let host = |t: &TermTab| match t.panes[0].view.read(cx).identity() {
            Identity::Ssh(target) => Some(target.label()),
            _ => None,
        };
        let inside = |t: &TermTab| t.panes[0].view.read(cx).identity().container().cloned();
        let mine = (place(t), host(t));
        let local = matches!(t.panes[0].view.read(cx).identity(), Identity::Local { .. })
            && (t.panes[0].session.as_deref()).is_none_or(|id| self.entry_by_id(id).is_none());
        if t.panes.len() != 1 || local || mine == (None, None) {
            return 1;
        }
        let older = |o: &TermTab| {
            o.opened < t.opened
                && o.panes.len() == 1
                && !self.tab_names.contains_key(&o.uid)
                && inside(o) == inside(t)
                && match &mine.0 {
                    Some(id) => o.panes[0].session.as_ref() == Some(id),
                    None => o.panes[0].session.is_none() && host(o) == mine.1,
                }
        };
        1 + (self.tabs.iter())
            .filter(|o| matches!(o, Tab::Terminal(o) if older(o)))
            .count()
    }

    /// What the tab is: a split is its first pane, so the title doesn't follow focus around the tab. Never from the
    /// other side; what the pill shows is [`Self::shown_title`].
    fn tab_title(&self, tab: &Tab, cx: &App) -> String {
        self.title_as(tab, myxterm_sessions::terminal::TabTitle::Session, cx)
    }

    /// What the tab is called without a name of its own (TERM-110).
    fn shown_title(&self, tab: &Tab, cx: &App) -> String {
        self.title_as(tab, self.title_from, cx)
    }

    fn title_as(&self, tab: &Tab, from: myxterm_sessions::terminal::TabTitle, cx: &App) -> String {
        match tab {
            // A split of several places: the first and how many others ("db-1 +3", MULTI_HOST_SPLIT.md §2.6).
            Tab::Terminal(t) => {
                if let Some(title) = self.tmux_title(t, cx) {
                    return title;
                }
                let mut places: SmallVec<[String; MAX_PANES]> = SmallVec::new();
                for p in &t.panes {
                    let identity = p.view.read(cx).identity();
                    let place = match (&p.session, identity.container()) {
                        (Some(id), None) => id.clone(),
                        _ => identity.default_title(),
                    };
                    if !places.contains(&place) {
                        places.push(place);
                    }
                }
                let first = &t.panes[0];
                let name = from.of(
                    self.short_title(first, cx),
                    first.view.read(cx).program_title(),
                );
                let mut title = crate::open_split::title(&name, places.len());
                // A tab that shows a tmux session says which one (SSH-108).
                if let [p] = t.panes.as_slice()
                    && let Identity::Ssh(target) = p.view.read(cx).identity()
                    && let Some(note) = tmux_view::tab_note(target)
                {
                    title = format!("{title} \u{00B7} {note}");
                }
                twin_title(title, self.twin_number(t, cx))
            }
            Tab::Cold(t) => self.cold_title(t, cx),
            // Two RDP tabs on one host at different ports: each title names its port.
            Tab::Rdp(v) => {
                let me = v.read(cx);
                let others = self.tabs.iter().filter_map(|t| match t {
                    Tab::Rdp(o) if o.entity_id() != v.entity_id() => Some(o.read(cx).endpoint()),
                    _ => None,
                });
                crate::rdp_view::tab_title(&me.title(), me.endpoint(), others)
            }
            _ => tab.tool_title(cx),
        }
    }

    /// What a tab is connected to, for the palette's search (every pane of a split).
    fn tab_host(&self, tab: &Tab, cx: &App) -> String {
        // A renamed tab is still found by its real name (TAB_MENU_R1 M7).
        let real = self
            .tab_names
            .contains_key(&tab.key())
            .then(|| self.tab_title(tab, cx));
        let host = self.tab_host_only(tab, cx);
        match real {
            Some(r) => format!("{r} {host}"),
            None => host,
        }
    }

    fn tab_host_only(&self, tab: &Tab, cx: &App) -> String {
        match tab {
            Tab::Terminal(t) => t
                .panes
                .iter()
                .map(|p| p.view.read(cx).identity().default_title())
                .collect::<Vec<_>>()
                .join(" "),
            Tab::Cold(t) => self.cold_hosts(t),
            _ => String::new(),
        }
    }

    /// A split tab's tooltip: every pane with its environment, the focused one marked.
    fn tab_tooltip(&self, t: &TermTab, cx: &App) -> String {
        let prod: SmallVec<[bool; MAX_PANES]> =
            t.panes.iter().map(|p| self.pane_is_prod(p)).collect();
        // PROD panes first (§2.6, Fable MI-B S8); each keeps its pane number.
        prod_first(&prod)
            .into_iter()
            .map(|i| {
                let p = &t.panes[i];
                let env = self
                    .pane_env(p)
                    .map(|e| format!(" · {}", e.to_uppercase()))
                    .unwrap_or_default();
                let what = p.view.read(cx).identity().default_title();
                let (n, title) = (i + 1, self.pane_title(p, cx));
                if i == t.focused {
                    tr!(
                        "{n}. {title} — {what}{env}  (focused)",
                        n = n,
                        title = title,
                        what = what,
                        env = env
                    )
                } else {
                    tr!(
                        "{n}. {title} — {what}{env}",
                        n = n,
                        title = title,
                        what = what,
                        env = env
                    )
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Open tabs for the palette: all but the current one and Hosts, with their recency.
    fn palette_tabs(&self, s: usize, cx: &App) -> Vec<crate::palette::TabRow> {
        self.tabs
            .iter()
            .enumerate()
            .filter(|(i, t)| *i != self.active_of(s) && !matches!(t, Tab::Home))
            .map(|(i, t)| crate::palette::TabRow {
                index: i,
                title: self.tab_label(t, cx),
                host: self.tab_host(t, cx),
                env: self.tab_env(t, cx),
                recency: self
                    .tab_mru
                    .iter()
                    .position(|k| *k == t.key())
                    .unwrap_or(usize::MAX),
            })
            .collect()
    }

    fn sidebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let filter_focused = self.filter_focus.is_focused(window);
        let total = self.store.as_ref().map_or(0, |s| s.entries().len()) + self.imported.len();
        let list = self.tree_list(cx);
        let has_filter = !self.filter.is_empty();
        div()
            .w(px(self.sidebar_w(window)))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            .map(|d| {
                if self.sidebar_right {
                    d.border_l_1()
                } else {
                    d.border_r_1()
                }
            })
            .border_color(c(color::SEPARATOR))
            .text_size(px(size::UI_TEXT))
            .child(
                // Title row: same plane and height as the tab bar so the traffic lights sit on one strip.
                div()
                    .h(px(size::TAB_BAR))
                    .flex_none()
                    .pl(px(if self.sidebar_right {
                        14.0
                    } else {
                        self.top_inset().max(14.0)
                    }))
                    .pr_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(c(color::APP))
                    .border_b_1()
                    .border_color(c(color::SEPARATOR))
                    .bg(c(color::SURFACE))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(size::UI_TEXT))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(color::TEXT))
                                    .child(tr!(ctx = "sidebar title", "Sessions")),
                            )
                            .child(
                                div()
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(total.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when(self.tree.locked, |d| {
                                d.child(
                                    div()
                                        .id("sidebar-locked")
                                        .size(px(24.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(size::R_SM))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(c(color::HOVER)))
                                        .tooltip(crate::files_panel::tip(
                                            tr!("Session tree locked: click to unlock"),
                                            &[],
                                        ))
                                        .on_click(
                                            cx.listener(|ws, _, _, cx| ws.toggle_tree_lock(cx)),
                                        )
                                        .child(icon("lock", 14.0, color::TEXT_SECONDARY)),
                                )
                            })
                            .child(
                                div()
                                    .id("sidebar-new-folder")
                                    .size(px(24.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(color::HOVER)))
                                    .tooltip(crate::files_panel::tip(
                                        tr!("New folder"),
                                        crate::keybinds::caps("tree-new-folder"),
                                    ))
                                    .on_click(cx.listener(|ws, _, window, cx| {
                                        ws.start_new_folder(None, window, cx)
                                    }))
                                    .child(icon("folder-plus", 16.0, color::TEXT_SECONDARY)),
                            )
                            .child(
                                div()
                                    .id("sidebar-new")
                                    .size(px(24.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(color::HOVER)))
                                    .on_click(cx.listener(|ws, _, window, cx| {
                                        ws.open_editor(None, Vec::new(), window, cx)
                                    }))
                                    .child(icon("plus", 16.0, color::TEXT_SECONDARY)),
                            ),
                    ),
            )
            .child(
                div().px_3().pt_3().flex_none().child(
                    div()
                        .id("session-filter")
                        .on_key_down(cx.listener(Self::filter_key))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|ws, _: &MouseDownEvent, window, cx| {
                                window.focus(&ws.filter_focus, cx);
                                cx.notify();
                            }),
                        )
                        .h(px(ROW_H))
                        .pl(px(8.0))
                        .pr(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .rounded(px(size::R_SM))
                        .bg(c(color::APP))
                        .border_1()
                        .border_color(c(if filter_focused {
                            color::ACCENT
                        } else {
                            color::SEPARATOR_STRONG
                        }))
                        .child(
                            div()
                                .id("filter-hint")
                                .flex_none()
                                .tooltip(crate::files_panel::tip(
                                    tr!("Words, or env:prod, kind:rdp, folder:lab, -word. More in Help: Find sessions."),
                                    &[],
                                ))
                                .child(icon("search", 16.0, color::TEXT_TERTIARY)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .child(self.side_filter.clone()),
                        )
                        .children(self.save_search_button(cx))
                        .when(has_filter, |d| {
                            d.child(
                                div()
                                    .id("filter-clear")
                                    .size(px(20.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(color::HOVER)))
                                    .on_click(cx.listener(|ws, _, _, cx| {
                                        ws.set_filter(String::new(), cx);
                                    }))
                                    .child(icon("close", 12.0, color::TEXT_TERTIARY)),
                            )
                        }),
                ),
            )
            .children(self.saved_search_chips(cx))
            .child(list)
            .children(self.tree_shift_bar(window, cx))
            .children(self.history_panel(window, cx))
            .map(|d| self.history_drag_area(d, cx))
    }

    fn tab_bar(&self, s: usize, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        // DES-007 §5.3: inset pills, 4 px apart, no accent line. R3 T5: a 1 × 14 divider in the gap between two
        // inactive, unhovered tabs, so fixed-width inactive tabs still read as separate targets.
        let front = window.is_window_active();
        // This window's tabs (issue #342): indices below are into `tabs`; `parts` and `mins` count from `base`.
        let range = self.strip_range(s);
        let base = range.start;
        let n_tabs = range.len();
        let active_tab = self.active_of(s);
        // Refilled by the drawn pills' prepaint: a tab that moved into the overflow list has no position. Only this
        // window's pills: another window's are drawn by its own frame.
        {
            let strip: Vec<u64> = self.tabs[range.clone()].iter().map(Tab::key).collect();
            self.tab_bounds
                .borrow_mut()
                .retain(|k, _| !strip.contains(k));
        }
        let mut bar = div()
            .relative() // for "New window" over its end (tab_drag_out.rs)
            .h(px(size::TAB_BAR))
            .flex_none()
            .flex()
            .items_center()
            .px(px(4.0))
            .bg(c(color::APP))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .pl(px(self.tab_bar_lead()));
        // APP_REVIEW_R1 #6: when the tabs don't fit at their minimum width, draw the ones that do (always the active
        // tab and Hosts) and a trailing "N open" button that lists them all.
        let size = crate::tab_overflow::tab_size(self.tab_width);
        // What each pill shows besides its title, and so the least it is drawn in (BUG-146): its badges whole, the
        // title ellipsized. The Hosts tab has its own fixed width.
        let parts: Vec<Option<crate::tab_fit::Parts>> = self.tabs[range.clone()]
            .iter()
            .map(|tab| {
                // Multi-input on: the pill's glyph and how many panes receive (findable from other tabs).
                let multi = match tab {
                    Tab::Terminal(t) if t.broadcast == Broadcast::On => Some(
                        t.panes
                            .iter()
                            .filter(|p| self.pane_receives(t, p, cx))
                            .count(),
                    ),
                    _ => None,
                };
                let (panes, exited, waiting, admin) = match tab {
                    Tab::Home => return None,
                    Tab::Terminal(t) => (
                        t.panes.len(),
                        t.panes.iter().all(|p| p.view.read(cx).exited()),
                        // A sign-in card waits in this tab: badge it; the card never takes focus from the active tab.
                        t.panes.iter().any(|p| p.view.read(cx).needs_attention(cx)),
                        // Issue #360: an elevated local shell in any pane; the tag is text, shown at every tab width.
                        t.panes.iter().any(|p| self.pane_is_admin(p, cx)),
                    ),
                    Tab::Cold(t) => (t.saved.panes.len(), false, false, false),
                    // MCP-001: an agent tab with requests waiting carries the WAITING plate.
                    #[cfg(feature = "agents")]
                    Tab::Agent(v) => (1, false, v.read(cx).waiting() > 0, false),
                    _ => (1, false, false, false),
                };
                let env = self.tab_env(tab, cx);
                let prod = env_style(env.as_deref()).is_some_and(|(col, _)| col == color::PROD);
                let root = matches!(tab, Tab::Terminal(t) if t.panes.iter().any(|p| {
                    p.files.as_ref().is_some_and(|f| f.read(cx).root_is_on(cx))
                }));
                let locked = matches!(tab, Tab::Terminal(t)
                    if t.panes.iter().any(|p| p.view.read(cx).watch_only()));
                Some(crate::tab_fit::Parts {
                    root,
                    locked,
                    panes,
                    prod: match (prod, size.dot) {
                        (false, _) => crate::tab_fit::Prod::No,
                        (true, false) => crate::tab_fit::Prod::Plate,
                        (true, true) => crate::tab_fit::Prod::Dot,
                    },
                    admin,
                    exited,
                    cold: matches!(tab, Tab::Cold(_)),
                    waiting,
                    multi,
                })
            })
            .collect();
        let mins: Vec<f32> = {
            let mut m = crate::strip_fit::Shaper { window };
            parts
                .iter()
                .map(|p| {
                    p.as_ref().map_or(crate::tab_overflow::HOME_W, |p| {
                        crate::tab_fit::min_width(&mut m, size.min, p)
                    })
                })
                .collect()
        };
        let order: Vec<usize> = {
            use crate::tab_overflow as ov;
            let side = if self.sidebar_open {
                self.sidebar_w(window)
            } else {
                0.0
            };
            let avail = f32::from(window.viewport_size().width) - side;
            let lead = self.tab_bar_lead();
            let home = self.tabs[range.clone()]
                .iter()
                .position(|t| matches!(t, Tab::Home));
            let fixed = lead
                + home.map_or(0.0, |_| ov::HOME_W + ov::TAB_GAP)
                + ov::NEW_TAB_W
                + if self.plus_has_arrow() {
                    ov::PLUS_MENU_W
                } else {
                    0.0
                }
                + self.tab_bar_tail_w(window);
            ov::plan(&mins, home, active_tab.saturating_sub(base), avail, fixed)
                .unwrap_or_else(|| (0..n_tabs).collect())
                .into_iter()
                .map(|l| l + base)
                .collect()
        };
        let open_tabs = self.tabs[range.clone()]
            .iter()
            .filter(|t| !matches!(t, Tab::Home))
            .count();
        let shown_tabs = order
            .iter()
            .filter(|i| !matches!(self.tabs.get(**i), Some(Tab::Home)))
            .count();
        let overflow = shown_tabs < open_tabs;
        for (k, &i) in order.iter().enumerate() {
            let Some(tab) = self.tabs.get(i) else {
                continue;
            };
            let next = order.get(k + 1).copied();
            let active = i == active_tab;
            let part = parts.get(i - base).copied().flatten();
            let exited = part.is_some_and(|p| p.exited);
            let home = matches!(tab, Tab::Home);
            let waiting = part.is_some_and(|p| p.waiting);
            let group: gpui::SharedString = format!("tab-{i}").into();
            let env = self.tab_env(tab, cx);
            let prod = part.is_some_and(|p| p.prod != crate::tab_fit::Prod::No);
            let admin = part.is_some_and(|p| p.admin);
            let root = part.is_some_and(|p| p.root);
            let locked = part.is_some_and(|p| p.locked);
            let multi = part.and_then(|p| p.multi);
            let min_w = mins.get(i - base).copied().unwrap_or(size.min);
            let key = tab.key();
            // Output since this background tab was last shown (issue #322): a brighter title in medium weight and an
            // accent dot on its icon; neither changes the pill's width, so no tab moves when output arrives.
            let fresh = !active && self.new_output.contains(&key);
            // TERM-145: a long command that ended or a program that waits has a mark of its own, in the dot's place.
            let alert = self.tab_alert(tab).filter(|_| !active);
            let fresh = fresh || alert.is_some();
            let look = crate::tab_look::pill(theme::theme(), active, fresh, exited, front);
            let custom = self.tab_names.get(&key).cloned();
            let cold = matches!(tab, Tab::Cold(_));
            // MCP-001 design 1.6: the agent tab's WAITING plate with the count, instead of the sign-in key.
            #[cfg(feature = "agents")]
            let agent_waiting = match tab {
                Tab::Agent(v) => Some(v.read(cx).waiting()),
                _ => None,
            };
            #[cfg(not(feature = "agents"))]
            let agent_waiting: Option<usize> = None;
            let (panes, tooltip) = match tab {
                // A cold tab says it isn't connected in words and glyph, not only in colour (R1 Q9).
                Tab::Cold(t) => (t.saved.panes.len(), Some(self.cold_tooltip(t))),
                Tab::Terminal(t) if t.panes.len() > 1 => {
                    (t.panes.len(), Some(self.tab_tooltip(t, cx)))
                }
                // A renamed tab's tooltip keeps the real name (TAB_MENU_R1 M7).
                Tab::Terminal(t) if custom.is_some() => (1, Some(self.tab_tooltip(t, cx))),
                // TAB_LOOK_R1 M3: the title may be the host alone; here is always who too.
                Tab::Terminal(t) => (1, Some(self.one_pane_tooltip(tab, t, cx))),
                // The full name of a tab too narrow for it (issue #358).
                _ => (1, Some(self.tab_title(tab, cx))),
            };
            // Compact tabs show PROD as a dot: the tooltip says it in words (issue #358).
            let tooltip = tooltip.map(|t| {
                if size.dot && prod {
                    format!("{t}\n{}", env_label(env.as_deref().unwrap_or_default()))
                } else {
                    t
                }
            });
            // The mark in words too, not only in colour (issue #322).
            let tooltip = tooltip.map(|t| {
                if alert.is_some() {
                    format!("{t}\n{}", self.tab_alert_lines(tab).join("\n"))
                } else if fresh {
                    format!("{t}\n{}", new_output_label())
                } else {
                    t
                }
            });
            // Multi-input in words: the glyph and count say it in the pill (MULTI_HOST_SPLIT.md §3b).
            // The active tab says where the focused pane's typing goes (the strip's own sentence, A1 review M3); a
            // background tab has no typing, only a group (Fable A2 review M2).
            let tooltip = tooltip.map(|t| match tab {
                Tab::Terminal(term) => match self.pill_multi_input(term, active, cx) {
                    Some(line) => format!("{t}\n{line}"),
                    None => t,
                },
                _ => t,
            });
            // The menu is about this tab (it may not be the active one): show it (TAB_MENU_R1 M8).
            // (The strip menu is about no tab, so nothing is marked for it.)
            let targeted = matches!(self.menu.as_ref().map(|m| &m.target), Some(MenuTarget::Tab(k)) if *k == key);
            let renaming = self
                .renaming
                .as_ref()
                .filter(|r| r.key == key)
                .map(|r| r.input.clone());
            let bounds = self.tab_bounds.clone();
            let is_renaming = renaming.is_some();
            let shown = custom.unwrap_or_else(|| self.shown_title(tab, cx));
            let custom_title_for_drag = shown.clone();
            let mut t = focusable_flat(div().id(("tab", i)))
                .debug_selector(move || format!("tab-pill-{i}"))
                .group(group.clone())
                .relative()
                .h(px(28.0))
                .flex()
                .items_center()
                .rounded(px(size::R_MD))
                .overflow_hidden()
                .cursor_pointer()
                .text_size(px(size::UI_TEXT))
                // TAB_LOOK_R1 §1 (`tab_look`): fill, border, mark and weight tell the active tab; no shadow in any theme.
                .text_color(c(look.title))
                .when_some(look.fill, |d, role| d.bg(c(role)))
                .when_some(look.border, |d, role| d.border_1().border_color(c(role)))
                .when_some(look.mark, |d, (role, h)| {
                    d.child(
                        div()
                            .debug_selector(move || format!("tab-mark-{i}"))
                            .absolute()
                            .bottom_0()
                            .left(px(if home {
                                crate::tab_look::MARK_LEFT_HOME
                            } else {
                                crate::tab_look::MARK_LEFT
                            }))
                            .right(px(crate::tab_look::MARK_RIGHT))
                            .h(px(h))
                            .rounded(px(1.0))
                            .bg(c(role)),
                    )
                })
                .when(!active, |d| {
                    d.hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                })
                .when(targeted, |d| {
                    d.bg(c(color::HOVER))
                        .text_color(c(color::TEXT))
                        .shadow(theme::focus_ring())
                })
                // Where the pill is, for a menu opened from the keyboard (drawn tabs only).
                .child(
                    gpui::canvas(
                        move |b, _, _| {
                            bounds.borrow_mut().insert(key, b);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .on_click(cx.listener(move |ws, _, window, cx| ws.activate(i, window, cx)))
                // Right-click: the tab's menu, without activating the tab (TAB_MENU_R1); on Hosts, the strip's.
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                        let target = if home {
                            MenuTarget::Strip
                        } else {
                            MenuTarget::Tab(key)
                        };
                        ws.open_tab_menu(target, ev.position, false, window, cx);
                        cx.stop_propagation();
                    }),
                )
                // Shift+F10 (bound to "actions") and the Menu key on a focused tab open the same menu (UI_SPEC §6).
                .on_action(cx.listener(move |ws, _: &SessionActions, window, cx| {
                    ws.open_tab_menu_by_key(key, window, cx);
                }))
                .on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                    let k = &ev.keystroke;
                    if k.modifiers.modified() {
                        return;
                    }
                    match k.key.as_str() {
                        "menu" | "contextmenu" | "apps" => ws.open_tab_menu_by_key(key, window, cx),
                        "f2" if !home => ws.start_tab_rename(key, window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                // Drag along the strip to reorder (owner request 2026-12-01). The marker is an accent edge on the side the
                // tab will land; a drop outside the strip does nothing. Hosts neither moves nor takes a drop.
                .when(!home && !is_renaming, |d| {
                    let title: gpui::SharedString = custom_title_for_drag.clone().into();
                    let this = cx.weak_entity();
                    d.on_drag(
                        tab_menu_view::DraggedTab {
                            key,
                            from: i,
                            title,
                        },
                        move |v, _, _, cx| {
                            let _ = this.update(cx, |ws, cx| ws.tab_drag_started(key, cx));
                            cx.new(|_| tab_menu_view::TabChip(v.title.clone()))
                        },
                    )
                })
                .when(!home, |d| {
                    d.on_drag_move(cx.listener(
                        move |ws, ev: &gpui::DragMoveEvent<tab_menu_view::DraggedTab>, _, cx| {
                            let inside = ev.bounds.contains(&ev.event.position);
                            ws.tab_drag_on_pill(key, inside, cx);
                        },
                    ))
                    .drag_over::<tab_menu_view::DraggedTab>(move |style, dragged, _, _| {
                        if dragged.key == key {
                            style
                        } else if dragged.from < i {
                            style.border_r_2().border_color(c(color::ACCENT))
                        } else {
                            style.border_l_2().border_color(c(color::ACCENT))
                        }
                    })
                    .on_drop(cx.listener(
                        move |ws, d: &tab_menu_view::DraggedTab, _, cx| {
                            ws.drop_tab(d, i, cx);
                        },
                    ))
                })
                .when(!home, |d| {
                    // Middle-click closes, through the same close guard as every close.
                    d.on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |ws, _, window, cx| {
                            if let Some(i) = ws.tab_index(key) {
                                ws.request_close(vec![i], window, cx);
                            }
                            cx.stop_propagation();
                        }),
                    )
                });
            if home {
                // Pinned Hosts tab: icon only, never closes (DES-004 §3.2).
                t = t.w(px(32.0)).flex_none().justify_center().child(icon(
                    "home",
                    16.0,
                    if active {
                        color::TEXT
                    } else {
                        color::TEXT_TERTIARY
                    },
                ));
            } else {
                let close = div()
                    .id(("tab-close", i))
                    .size(px(18.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .rounded(px(size::R_SM))
                    .hover(|s| s.bg(c(color::HOVER)))
                    .when(!look.close, |d| {
                        d.invisible().group_hover(group.clone(), |s| s.visible())
                    })
                    // A background tab's title has the button's place too, until the pointer is on the tab.
                    .when(
                        !look.close && !targeted && part.is_some_and(|p| p.plain()),
                        |d| d.absolute().right(px(6.0)).top(px(5.0)).bg(c(color::HOVER)),
                    )
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        cx.stop_propagation();
                        ws.request_close(vec![i], window, cx);
                    }))
                    .child(icon("close", 12.0, color::TEXT_TERTIARY));
                t = t
                    .w(px(size.max))
                    // BUG-146: never narrower than the badges and the close button need; the title is what gives way.
                    .min_w(px(min_w))
                    .flex_shrink(1.0)
                    .when(is_renaming, |d| d.min_w(px(180.0)).flex_none())
                    .pl(px(12.0))
                    .pr(px(6.0))
                    .gap(px(6.0))
                    .children(
                        band(env.as_deref(), true)
                            .or_else(|| admin.then(|| admin_band(true)))
                            .map(|b| {
                                div()
                                    .absolute()
                                    .left(px(4.0))
                                    .top(px(6.0))
                                    .bottom(px(6.0))
                                    .rounded(px(2.0))
                                    .overflow_hidden()
                                    .child(b)
                            }),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .child(icon(tab.icon(cx), 16.0, look.glyph))
                            .children(alert.map(|a| pane_alerts::mark(i, a)))
                            .when(fresh && alert.is_none(), |d| d.child(new_output_dot(i))),
                    )
                    .child(match renaming {
                        // Inline rename: the field fills the title's place; Enter commits, Esc cancels.
                        Some(input) => div()
                            .flex_1()
                            .min_w(px(120.0))
                            .h(px(22.0))
                            .px_1()
                            .rounded(px(size::R_SM))
                            .border_1()
                            .border_color(c(color::ACCENT))
                            .bg(c(crate::text_input::field_fill(theme::theme())))
                            .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                                match ev.keystroke.key.as_str() {
                                    "enter" => ws.end_tab_rename(true, true, window, cx),
                                    "escape" => ws.end_tab_rename(false, true, window, cx),
                                    _ => return,
                                }
                                cx.stop_propagation();
                            }))
                            .child(input)
                            .into_any_element(),
                        None => div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_weight(look.weight)
                            // Ended: quiet also under the pointer.
                            .when(exited, |d| d.text_color(c(look.title)))
                            .child(shown)
                            .into_any_element(),
                    })
                    // R3 T6: the pane count is a quiet chip, not "+1" in the title (that read as unread count).
                    .when(panes > 1, |d| d.child(count_chip(panes)))
                    .when(prod && !size.dot, |d| {
                        d.child(plate("PROD".into(), color::PROD, false))
                    })
                    // Tab width Compact (issue #358): the label is a dot; the band and the identity strip stay.
                    .when(prod && size.dot, |d| {
                        d.child(
                            div()
                                .debug_selector(move || format!("tab-prod-dot-{i}"))
                                .size(px(8.0))
                                .flex_none()
                                .rounded_full()
                                .bg(c(color::PROD)),
                        )
                    })
                    .when(admin, |d| {
                        d.child(admin_plate().debug_selector(move || format!("tab-admin-{i}")))
                    })
                    .when(locked, |d| {
                        d.child(
                            plate(crate::terminal_view::LOCKED_TAG.into(), color::WARN, false)
                                .debug_selector(move || format!("tab-locked-{i}")),
                        )
                    })
                    .when(root, |d| {
                        use crate::files_panel::as_root::{TAB_TAG, root_plate};
                        d.child(
                            root_plate(TAB_TAG.into())
                                .debug_selector(move || format!("tab-root-{i}")),
                        )
                    })
                    .when(exited, |d| {
                        d.child(icon("disconnected", 14.0, color::TEXT_TERTIARY))
                    })
                    .when(cold, |d| d.child(icon("plug", 12.0, color::TEXT_SECONDARY)))
                    .when(waiting && agent_waiting.is_none(), |d| {
                        d.child(icon("key", 12.0, color::WARN))
                    })
                    .when_some(agent_waiting.filter(|n| *n > 0), |d, n| {
                        d.child(
                            // l10n: not-ui plate
                            plate(format!("WAITING {n}"), color::WARN, true)
                                .debug_selector(move || format!("tab-agent-waiting-{i}")),
                        )
                    })
                    .when_some(multi, |d, r| {
                        d.child(
                            div()
                                .debug_selector(move || format!("tab-mi-{i}"))
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(crate::tab_fit::MULTI_GAP))
                                .text_size(px(size::TAG))
                                .font_family(theme::MONO_FONT)
                                .text_color(c(color::BROADCAST))
                                .child(icon("multi-input", 12.0, color::BROADCAST))
                                .child(r.to_string()),
                        )
                    })
                    .child(close)
                    .when_some(tooltip, |d, text| {
                        d.tooltip(crate::files_panel::tip(text, &[]))
                    });
            }
            bar = bar.child(t);
            // The 4 px gap after this tab; between two tabs it carries the divider, which hides while either tab is
            // active or hovered (each level of the slot hides on one neighbour's hover).
            let next_active = next == Some(active_tab);
            let divider = next.is_some() && !active && !next_active;
            bar = bar.child(
                div()
                    .w(px(4.0))
                    .h(px(14.0))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .when(divider, |d| {
                        d.group_hover(group.clone(), |s| s.opacity(0.0)).child(
                            div()
                                .w(px(1.0))
                                .h_full()
                                .bg(c(color::SEPARATOR))
                                .group_hover(format!("tab-{}", next.unwrap_or(i + 1)), |s| {
                                    s.opacity(0.0)
                                }),
                        )
                    }),
            );
        }
        if overflow {
            let listing = self.palette.as_ref().is_some_and(|p| p.tabs_only);
            bar = bar.child(
                focusable_flat(div().id("tab-overflow"))
                    .flex_none()
                    .h(px(28.0))
                    .px(px(8.0))
                    .mr(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .rounded(px(size::R_MD))
                    .cursor_pointer()
                    .text_size(px(size::UI_SECONDARY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(color::TEXT_SECONDARY))
                    .when(listing, |d| d.bg(c(color::SELECTED)))
                    .when(!listing, |d| {
                        d.hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                    })
                    .tooltip(crate::files_panel::tip(
                        crate::tab_overflow::tooltip(open_tabs, shown_tabs),
                        &[],
                    ))
                    .on_click(cx.listener(|ws, _, window, cx| ws.open_tab_list(window, cx)))
                    .child(crate::tab_overflow::label(open_tabs))
                    .child(icon("chevron-down", 12.0, color::TEXT_TERTIARY)),
            );
        }
        let (plus_tip, plus_keys) = self.plus_tooltip();
        bar.child(
            focusable_flat(div().id("new-tab").debug_selector(|| "new-tab".into()))
                .flex_none()
                .size(px(crate::tab_overflow::NEW_TAB_W))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(|ws, ev, window, cx| ws.plus_click(ev, window, cx)))
                // Issue #356: the right click offers every way to open a tab, as the arrow does.
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|ws, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        ws.open_plus_menu(ev.position, false, window, cx);
                    }),
                )
                // Says what it opens (the setting), never a guess.
                .tooltip(crate::files_panel::tip(plus_tip, plus_keys))
                .child(icon("plus", 16.0, color::TEXT_SECONDARY)),
        )
        .children(self.plus_has_arrow().then(|| {
            focusable_flat(
                div()
                    .id("new-tab-menu")
                    .debug_selector(|| "new-tab-menu".into()),
            )
            .flex_none()
            .w(px(crate::tab_overflow::PLUS_MENU_W))
            .h(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .hover(|s| s.bg(c(color::HOVER)))
            .on_click(cx.listener(|ws, ev, window, cx| ws.plus_menu_click(ev, window, cx)))
            .tooltip(crate::files_panel::tip(
                tr!("Open a terminal, a new session, or a recent saved session"),
                &[],
            ))
            .child(icon("chevron-down", 12.0, color::TEXT_TERTIARY))
        }))
        .child(self.tab_bar_tail(window, cx))
        .children(self.new_window_target(s, cx))
    }

    /// What the agents plate says now. Until the agent service runs in the app, nothing is allowed for this run.
    #[cfg(feature = "agents")]
    pub(crate) fn agents_plate_state(&self) -> crate::agents_ui::PlateState {
        crate::agents_ui::PlateState::of(&self.agents_facts())
    }

    #[cfg(feature = "agents")]
    fn agents_plate(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.agents_plate_state();
        let (col, filled) = state.style();
        div()
            .id("agents-plate")
            .debug_selector(|| "agents-plate".into())
            .cursor_pointer()
            .tooltip(crate::files_panel::tip(state.tooltip(), &[]))
            .on_click(cx.listener(|ws, _, window, cx| ws.agents_plate_clicked(window, cx)))
            .child(plate(state.text(), col, filled))
    }

    fn status_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        // DES-002 §5.2: right side, leftmost of the application segments; nothing when there is no update.
        let update = self.updates_indicator(cx);
        // B45: at 200 % interface size the host is cut with an ellipsis; the plates before it stay whole.
        let mut left = div()
            .debug_selector(|| "status-left".into())
            .flex()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .gap_2()
            .when(self.demo, |d| {
                d.child(
                    div()
                        .id("demo-plate")
                        .tooltip(crate::files_panel::tip(
                            tr!("Demo mode: invented hosts on documentation networks. Your saved sessions are not loaded."),
                            &[],
                        ))
                        .child(plate("DEMO".into(), color::LOCAL, false)),
                )
            })
            // Issue #360 M6: MyXterm itself runs as administrator: always said, in words, wherever the app is.
            .when(myxterm_elevation::app_elevated(), |d| {
                d.child(
                    div()
                        .id("app-admin-plate")
                        .debug_selector(|| "app-admin-plate".into())
                        .tooltip(crate::files_panel::tip(crate::admin::app_mark_tip(), &[]))
                        .child(plate(crate::admin::APP_MARK.to_uppercase(), color::TEXT, false)),
                )
            })
            // Before the plates that only tell: the last ones are cut in the smallest window.
            .when(crate::offline::on(), |d| {
                d.child(
                    div()
                        .id("offline-plate")
                        .debug_selector(|| "offline-plate".into())
                        .flex_none()
                        .tooltip(crate::files_panel::tip(crate::offline::plate_tip(), &[]))
                        // l10n: not-ui plates stay English in every language
                        .child(plate("OFFLINE".into(), color::LOCAL, false)),
                )
            })
            // SRV-001: whoever looks at any window sees that this computer hands out files, and where.
            .when_some(self.serving(cx), |d, at| {
                d.child(
                    div()
                        .id("serving-plate")
                        .debug_selector(|| "serving-plate".into())
                        .flex_none()
                        .cursor_pointer()
                        .tooltip(crate::files_panel::tip(
                            tr!("This computer hands out files to the network: {address}. Click for the page that stops it.", address = at),
                            &[],
                        ))
                        .on_click(cx.listener(|ws, _, _, cx| ws.show_servers(cx)))
                        // l10n: not-ui plates stay English in every language
                        .child(plate("SERVING".into(), color::WARN, false)),
                )
            })
            // APP-101: portable mode is always visible; hover says where the data is. Never takes focus.
            .when(myxterm_paths::is_portable(), |d| {
                let read_only = myxterm_paths::layout().read_only().is_some();
                d.child(
                    div()
                        .id("portable-plate")
                        .tooltip(crate::files_panel::tip(crate::about::portable_tooltip(), &[]))
                        .child(plate(
                            // l10n: not-ui plates stay English in every language
                            if read_only { "PORTABLE · READ-ONLY" } else { "PORTABLE" }.into(),
                            if read_only { color::WARN } else { color::LOCAL },
                            false,
                        )),
                )
            });
        // MCP-001: the agents plate, whenever the master switch is on; it can't be hidden (design 7.1). It sits before
        // the host text, which is the part cut at large interface sizes.
        #[cfg(feature = "agents")]
        if self.agents_enabled {
            left = left.child(self.agents_plate(cx));
        }
        let mut figures = false;
        let mut door = None;
        match self.tabs.get(self.active_in(window)) {
            Some(Tab::Terminal(t)) => {
                let v = t.pane().view.read(cx);
                // The monitor knows the main window's tabs only.
                if matches!(v.identity(), Identity::Ssh(_)) && self.strip_in(window) == MAIN_STRIP {
                    door = Some(t.pane().view.entity_id());
                }
                let (cols, rows) = v.grid_size();
                let focused_env = self.pane_env(t.pane());
                match v.identity() {
                    Identity::Local { shell } => {
                        // ENV_COLOUR_R1 §5.2: no LOCAL plate here; the identity strip already says it. ADMIN is
                        // said here too (issue #360): it is where keys go.
                        if v.admin() {
                            left =
                                left.child(admin_plate().debug_selector(|| "status-admin".into()));
                        }
                        left = left.child(mono_cut(shell.clone()));
                    }
                    Identity::Ssh(t) => {
                        if let Some(env) = focused_env.clone() {
                            left = left.child(env_plate(&env, true));
                        }
                        // TAB_LOOK_R1 S4: SSH is the usual case and needs no word.
                        left = left.child(mono_cut(t.place()));
                    }
                    Identity::Serial { port, settings, .. } => {
                        if let Some(env) = focused_env.clone() {
                            left = left.child(env_plate(&env, true));
                        }
                        left = left
                            .child(mono_cut(port.clone()))
                            .child(mono_cut(settings.clone()))
                            .child("SERIAL"); // l10n: not-ui protocol name
                    }
                    Identity::Telnet { host, port, .. } => {
                        if let Some(env) = focused_env.clone() {
                            left = left.child(env_plate(&env, true));
                        }
                        left = left.child(mono_cut(format!("{host}:{port}"))).child(
                            div()
                                .text_color(c(color::WARN))
                                .child(tr!("TELNET · unencrypted")),
                        );
                    }
                    Identity::Mosh { label, .. } => {
                        if let Some(env) = focused_env.clone() {
                            left = left.child(env_plate(&env, true));
                        }
                        left = left.child(mono_cut(label.clone())).child("MOSH"); // l10n: not-ui protocol name
                    }
                    Identity::Pod { place } => {
                        if let Some(env) = focused_env.clone() {
                            left = left.child(env_plate(&env, true));
                        }
                        left = left
                            .child(mono_cut(connect::container_words(place)))
                            .child(place.plate());
                    }
                }
                left = left.child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .debug_selector(|| "status-size".into())
                        .child(format!("{cols}×{rows}")),
                );
            }
            // DES-007 R2 D17: tool pages don't repeat the tab's name down here.
            Some(
                Tab::About(_)
                | Tab::Help(_)
                | Tab::Credentials(_)
                | Tab::Tunnels(_)
                | Tab::NetTools(_)
                | Tab::Keys(_)
                | Tab::RunOn(_)
                | Tab::Settings
                | Tab::Updates
                | Tab::Workspaces
                | Tab::Commander(_)
                | Tab::Preview(_)
                | Tab::Rdp(_)
                | Tab::Vnc(_)
                | Tab::Web(_),
            ) => {}
            #[cfg(feature = "agents")]
            Some(Tab::Agent(_) | Tab::AgentsPage) => {}
            Some(Tab::Cold(t)) => {
                if let Some(env) = self.cold_env(t) {
                    left = left.child(env_plate(&env, true));
                }
                // A tab Open all queued says so, not "Not connected" (B15: QA read a queued tab as stuck).
                let state = match self.wsp.queue.position(t.uid) {
                    Some((n, of)) => tr!("Queued: {n} of {of}", n = n, of = of),
                    None => tr!(ctx = "tab title", "Not connected").into(),
                };
                left = left.child(mono_cut(self.cold_hosts(t))).child(state);
            }
            Some(Tab::Home) => {
                // DES-007 R2 S1: the selected host's identity, drawn like an identity strip.
                match self
                    .selected
                    .as_deref()
                    .filter(|id| *id != "local")
                    .and_then(|id| self.entry_by_id(id))
                {
                    Some(e) => {
                        if let Some(env) = &e.environment {
                            left = left.child(env_plate(env, true));
                        }
                        left = left
                            .child(div().text_color(c(color::TEXT)).child(e.name.clone()))
                            .child(hop_chain(&e.label(), e.jump.as_deref()));
                    }
                    None => {
                        let total = self.store.as_ref().map_or(0, |s| s.entries().len())
                            + self.imported.len();
                        left = left.child(trn!(
                            n = total,
                            one = "{n} session",
                            other = "{n} sessions"
                        ));
                    }
                }
            }
            None => {}
        }
        if let Some(pane) = door {
            figures = self.monitor.bar.update(cx, |b, _| b.beside(pane));
            left = left
                .when(figures, |d| d.flex_1())
                .child(self.monitor.bar.clone());
        }
        div()
            .h(px(size::STATUS_BAR))
            .flex_none()
            .px_2()
            .flex()
            .items_center()
            .justify_between()
            .bg(c(color::APP))
            .border_t_1()
            .border_color(c(color::SEPARATOR))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_TERTIARY))
            .gap_3()
            .child(left)
            // Figures take what is left over themselves.
            .when(!figures, |d| d.child(div().flex_1()))
            .children(self.sync_indicator(cx))
            .children(self.teams_indicator(cx))
            .children(update)
            .children(self.notices_button(cx))
            .when(self.main_width(window, cx) >= 760.0, |d| {
                // A selected host on Hosts: the keys for it, with "Connect to PROD" said out loud (R2 S1).
                let sel = matches!(self.tabs.get(self.active_in(window)), Some(Tab::Home))
                    .then(|| {
                        self.selected
                            .as_deref()
                            .filter(|id| *id != "local")
                            .and_then(|id| self.entry_by_id(id))
                    })
                    .flatten();
                if let Some(e) = sel {
                    let prod = env_style(e.environment.as_deref())
                        .is_some_and(|(col, _)| col == color::PROD);
                    return d.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_4()
                            .child(if prod {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(keycap("↩"))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c(color::PROD_TEXT))
                                            .child(tr!("Connect to PROD")),
                                    )
                            } else {
                                hint(&["↩"], tr!(ctx = "status bar hint", "Connect"))
                            })
                            .child(hint(&["⇧", "↩"], tr!(ctx = "status bar hint", "New tab")))
                            .child(hint(
                                crate::keybinds::short_caps("a-edit"),
                                tr!(ctx = "status bar hint", "Edit"),
                            )),
                    );
                }
                d.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_4()
                        .child(hint(
                            crate::keybinds::short_caps("a-sidebar"),
                            tr!(ctx = "status bar hint", "Sessions"),
                        ))
                        .child(hint(
                            crate::keybinds::short_caps("a-files"),
                            // SFTP came up after this tab opened without the Files column: said here, in a row
                            // that never changes size; the dock itself waits for the user (BUG-075).
                            if self.files_ready(self.strip_in(window), cx) {
                                tr!("Files ready")
                            } else {
                                tr!(ctx = "status bar hint", "Files")
                            },
                        )),
                )
            })
    }

    /// Width of the main column (window minus the sidebar and the Files dock).
    fn main_width(&self, window: &Window, cx: &App) -> f32 {
        let vw = f32::from(window.viewport_size().width);
        let side = if self.sidebar_open {
            self.sidebar_w(window)
        } else {
            0.0
        };
        vw - side - crate::files_auto::dock_width(vw, self.dock_visible(self.strip_in(window), cx))
    }
}

impl Workspace {
    /// Every workspace action, bound on a window's root (issue #342: the main window's and each detached window's).
    /// Each handler acts on the strip of the window it runs in.
    fn bind_actions(root: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        // The first listener: a key repeat it holds back reaches nothing below (BUG-241).
        Self::follow_tab_drag(crate::held_key::guard(root), cx)
            // Escape cancels a tree drag wherever focus is; nothing changes (R1 §2.2).
            .capture_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                // Any key press clears a two-step multi-input include, including keys a terminal takes and stops
                // (they never reach keystroke observers), except Enter / Space on a pane's own control.
                if ws.armed.is_some() && !ws.multi_input_key_claimed(&ev.keystroke, window, cx) {
                    ws.disarm(cx);
                }
                if ev.keystroke.key == "escape" && ws.cancel_tree_drag(window, cx) {
                    cx.stop_propagation();
                }
            }))
            // Tab in a text field whose page has no order of its own (Settings, a filter): the app's Tab binding leaves
            // text fields to their page, and Tab stopped there (BUG-224).
            .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                let m = ev.keystroke.modifiers;
                let field = window.focused(cx).is_some_and(|h| h.tab_stop)
                    && window
                        .context_stack()
                        .last()
                        .is_some_and(|k| k.contains("TextInput") || k.contains("SecureInput"));
                if ev.keystroke.key != "tab" || m.control || m.alt || m.platform || !field {
                    return;
                }
                ws.tab_nav = true;
                if m.shift {
                    window.focus_prev(cx)
                } else {
                    window.focus_next(cx)
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|ws, _: &NewTab, window, cx| ws.open_local(window, cx)))
            .on_action(
                cx.listener(|ws, _: &AboutEdition, window, cx| ws.open_edition(None, window, cx)),
            )
            .on_action(cx.listener(|ws, _: &CloseTab, window, cx| {
                // Split tab: close the focused pane; otherwise the tab.
                let ti = ws.active_in(window);
                match ws.tabs.get(ti) {
                    Some(Tab::Terminal(t)) => {
                        let view = t.pane().view.clone();
                        ws.request_close_pane(view, window, cx)
                    }
                    _ => ws.request_close(vec![ti], window, cx),
                }
            }))
            .on_action(
                cx.listener(|ws, _: &SplitRight, window, cx| ws.split(Layout::Columns, window, cx)),
            )
            .on_action(
                cx.listener(|ws, _: &SplitDown, window, cx| ws.split(Layout::Rows, window, cx)),
            )
            // Issue #342: the active tab's focused pane out into a tab of its own (also in the tab menu).
            .on_action(cx.listener(|ws, _: &MovePaneToTab, window, cx| {
                ws.pane_to_new_tab(ws.active_in(window), window, cx)
            }))
            // Issue #213: the tabs the active one can be joined with.
            .on_action(
                cx.listener(|ws, _: &SplitWithTab, window, cx| ws.open_join_menu(window, cx)),
            )
            // Issue #342 step 2b: the active tab into a window of its own, and back.
            .on_action(cx.listener(|ws, _: &MoveTabToNewWindow, window, cx| {
                ws.move_tab_to_new_window(ws.active_in(window), window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ToggleDropTerminal, _, cx| ws.drop_toggle(cx)))
            .on_action(cx.listener(|ws, _: &MoveTabToMainWindow, window, cx| {
                ws.move_tab_to_main(ws.active_in(window), window, cx)
            }))
            .on_action(cx.listener(|ws, _: &NextPane, window, cx| ws.focus_pane(1, window, cx)))
            .on_action(cx.listener(|ws, _: &PrevPane, window, cx| ws.focus_pane(-1, window, cx)))
            .on_action(cx.listener(|ws, _: &CycleLayout, window, cx| {
                ws.cycle_layout(ws.strip_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &ResizePaneLeft, window, cx| {
                ws.nudge_split(ws.strip_in(window), crate::splits::Dir::Left, cx)
            }))
            .on_action(cx.listener(|ws, _: &ResizePaneRight, window, cx| {
                ws.nudge_split(ws.strip_in(window), crate::splits::Dir::Right, cx)
            }))
            .on_action(cx.listener(|ws, _: &ResizePaneUp, window, cx| {
                ws.nudge_split(ws.strip_in(window), crate::splits::Dir::Up, cx)
            }))
            .on_action(cx.listener(|ws, _: &ResizePaneDown, window, cx| {
                ws.nudge_split(ws.strip_in(window), crate::splits::Dir::Down, cx)
            }))
            .on_action(cx.listener(|ws, _: &EqualPaneSizes, window, cx| {
                ws.equal_splits(ws.strip_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &ToggleMultiInput, window, cx| {
                ws.toggle_broadcast(ws.strip_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &OpenSelectionSplit, window, cx| {
                ws.open_tree_selection_split(false, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &OpenSelectionShared, window, cx| {
                ws.open_tree_selection_split(true, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &MultiInputIncludePane, window, cx| {
                ws.palette_include_pane(window, cx)
            }))
            .on_action(cx.listener(|ws, _: &MultiInputNotNow, window, cx| {
                ws.dismiss_ready(ws.active_in(window), cx);
                ws.refocus_active(window, cx);
            }))
            .on_action(cx.listener(|ws, _: &MultiInputExcludePane, window, cx| {
                if let Some(Tab::Terminal(t)) = ws.tabs.get(ws.active_in(window))
                    && t.broadcast == Broadcast::On
                    && t.pane().member.is_in()
                {
                    let id = t.pane().view.entity_id().as_u64();
                    ws.exclude_pane(ws.strip_in(window), id, cx);
                }
            }))
            .on_action(cx.listener(|ws, _: &ToggleLogging, window, cx| {
                ws.toggle_logging(ws.strip_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &SaveOutput, window, cx| {
                let s = ws.strip_in(window);
                ws.save_output(
                    s,
                    myxterm_terminal::export::Scope::Scrollback,
                    myxterm_terminal::export::Format::Text,
                    cx,
                )
            }))
            .on_action(cx.listener(|ws, _: &SaveOutputHtml, window, cx| {
                let s = ws.strip_in(window);
                ws.save_output(
                    s,
                    myxterm_terminal::export::Scope::Scrollback,
                    myxterm_terminal::export::Format::Html,
                    cx,
                )
            }))
            .on_action(cx.listener(|ws, _: &SaveScreen, window, cx| {
                let s = ws.strip_in(window);
                ws.save_output(
                    s,
                    myxterm_terminal::export::Scope::Screen,
                    myxterm_terminal::export::Format::Text,
                    cx,
                )
            }))
            .on_action(cx.listener(|ws, _: &SaveOutputAnsi, window, cx| {
                let s = ws.strip_in(window);
                ws.save_output(
                    s,
                    myxterm_terminal::export::Scope::Scrollback,
                    myxterm_terminal::export::Format::Ansi,
                    cx,
                )
            }))
            .on_action(cx.listener(|ws, _: &SaveSelection, window, cx| {
                let s = ws.strip_in(window);
                ws.save_output(
                    s,
                    myxterm_terminal::export::Scope::Selection,
                    myxterm_terminal::export::Format::Text,
                    cx,
                )
            }))
            .on_action(cx.listener(|ws, _: &ReconnectDropped, window, cx| {
                // On PROD the first press asks and the second connects: never one press held (BUG-241).
                if crate::held_key::shortcut_repeats(cx) {
                    return;
                }
                ws.reconnect_dropped(ws.strip_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &ReconnectAllDropped, window, cx| {
                ws.reconnect_all_dropped(window, cx)
            }))
            .on_action(
                cx.listener(|ws, _: &OpenCredentials, window, cx| ws.open_credentials(window, cx)),
            )
            .on_action(cx.listener(|ws, _: &OpenPalette, window, cx| ws.open_palette(window, cx)))
            .on_action(cx.listener(|_ws, _: &OpenAgentsPage, _window, _cx| {
                #[cfg(feature = "agents")]
                _ws.open_agents_page(_window, _cx);
            }))
            .on_action(cx.listener(|_ws, _: &StopAllAgents, _window, _cx| {
                #[cfg(feature = "agents")]
                _ws.agents_stop_all(_window, _cx);
            }))
            .on_action(cx.listener(|ws, _: &ShowOpenTabs, window, cx| ws.open_tab_list(window, cx)))
            .on_action(cx.listener(|ws, _: &MoveTabLeft, window, cx| {
                ws.move_tab_step(ws.active_in(window), true, cx)
            }))
            .on_action(cx.listener(|ws, _: &MoveTabRight, window, cx| {
                ws.move_tab_step(ws.active_in(window), false, cx)
            }))
            .on_action(cx.listener(|ws, _: &RenameTab, window, cx| {
                if let Some(key) = ws.tabs.get(ws.active_in(window)).map(Tab::key) {
                    ws.start_tab_rename(key, window, cx);
                }
            }))
            .on_action(cx.listener(|ws, _: &ToggleTitleLock, window, cx| {
                ws.toggle_title_lock(ws.active_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &TabActions, window, cx| {
                if let Some(key) = ws.tabs.get(ws.active_in(window)).map(Tab::key) {
                    ws.open_tab_menu_by_key(key, window, cx);
                }
            }))
            .on_action(cx.listener(|ws, _: &FocusNextControl, window, cx| {
                ws.tab_nav = true;
                window.focus_next(cx)
            }))
            .on_action(cx.listener(|ws, _: &ThemeSystem, window, cx| {
                ws.set_theme_choice(crate::app_settings::ThemeChoice::System, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ThemeDark, window, cx| {
                ws.set_theme_choice(crate::app_settings::ThemeChoice::Dark, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ThemeLight, window, cx| {
                ws.set_theme_choice(crate::app_settings::ThemeChoice::Light, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ThemeHighContrast, window, cx| {
                ws.set_theme_choice(crate::app_settings::ThemeChoice::HighContrast, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &FocusPrevControl, window, cx| {
                ws.tab_nav = true;
                window.focus_prev(cx)
            }))
            .on_action(cx.listener(|ws, _: &OpenTunnels, window, cx| ws.open_tunnels(window, cx)))
            .on_action(cx.listener(|ws, _: &SaveWorkspace, window, cx| {
                ws.open_name_sheet(workspaces_view::NameMode::SaveWorkspace, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &SaveTemplate, window, cx| {
                ws.open_name_sheet(workspaces_view::NameMode::SaveTemplate, window, cx)
            }))
            .on_action(
                cx.listener(|ws, _: &OpenWorkspaces, window, cx| {
                    ws.open_workspaces_page(window, cx)
                }),
            )
            .on_action(
                cx.listener(|ws, _: &CommandHistory, window, cx| ws.open_history(window, cx)),
            )
            .on_action(cx.listener(|ws, _: &ConnectColdTabs, window, cx| {
                ws.connect_all_eligible(window, cx)
            }))
            .on_action(cx.listener(|ws, _: &EditInLocalEditor, window, cx| {
                ws.edit_in_local_editor(ws.strip_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &crate::PreviewFile, window, cx| {
                ws.preview_file(ws.strip_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &crate::PauseTransfers, window, cx| {
                ws.pause_transfers(ws.strip_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &Quit, window, cx| {
                if ws.request_quit(window, cx) {
                    quit_app(cx);
                }
            }))
            .on_action(cx.listener(|ws, _: &ToggleCommandBar, window, cx| {
                ws.bar_pinned = !ws.bar_pinned;
                ws.bar_peek = false;
                ws.save_settings();
                ws.refocus_active(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|ws, _: &ToggleCommandBarLabels, _, cx| {
                ws.bar_labels = !ws.bar_labels;
                ws.save_settings();
                cx.notify();
            }))
            .on_action(cx.listener(|ws, _: &ShowCommandBar, _, cx| {
                if !ws.bar_pinned {
                    ws.bar_peek = !ws.bar_peek;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|ws, _: &OpenNetTools, window, cx| ws.open_nettools(window, cx)))
            .on_action(cx.listener(|ws, _: &OpenSshKeys, window, cx| ws.open_keys(window, cx)))
            .on_action(cx.listener(|ws, _: &RunOnHosts, window, cx| ws.open_run_on(window, cx)))
            .on_action(cx.listener(|ws, _: &OpenSettings, window, cx| ws.open_settings(window, cx)))
            .on_action(cx.listener(|ws, _: &OpenUpdates, window, cx| ws.open_updates(window, cx)))
            .on_action(cx.listener(|ws, _: &CheckForUpdates, window, cx| {
                ws.open_updates(window, cx);
                ws.updates_run(myxterm_update::schedule::Trigger::Manual, cx)
            }))
            .on_action(
                cx.listener(|ws, _: &OpenCommander, window, cx| ws.open_commander(window, cx)),
            )
            .on_action(cx.listener(|ws, _: &DuplicateTab, window, cx| {
                ws.duplicate_tab_with(ws.active_in(window), true, window, cx)
            }))
            .on_action(
                cx.listener(|ws, _: &TmuxSessions, window, cx| ws.open_tmux_picker(window, cx)),
            )
            .on_action(cx.listener(|ws, _: &TmuxZoom, window, cx| ws.tmux_zoom(window, cx)))
            .on_action(
                cx.listener(|ws, _: &TmuxEndWindow, window, cx| ws.request_tmux_kill(window, cx)),
            )
            .on_action(
                cx.listener(|ws, _: &SerialLines, window, cx| ws.open_port_lines(window, cx)),
            )
            .on_action(
                cx.listener(|ws, _: &PasteHistory, window, cx| ws.open_paste_history(window, cx)),
            )
            .on_action(cx.listener(|ws, _: &ComposeText, window, cx| ws.open_compose(window, cx)))
            .on_action(
                cx.listener(|ws, _: &ConnectionDetails, window, cx| {
                    ws.open_conn_details(window, cx)
                }),
            )
            .on_action(
                cx.listener(|ws, _: &HostContainers, window, cx| ws.open_containers(window, cx)),
            )
            .on_action(cx.listener(|ws, _: &KubePods, window, cx| ws.open_kube(window, cx)))
            .on_action(
                cx.listener(|ws, _: &TailnetDevices, window, cx| ws.open_tailnet(window, cx)),
            )
            .on_action(cx.listener(|ws, _: &VirtualMachines, window, cx| ws.open_virt(window, cx)))
            .on_action(
                cx.listener(|ws, _: &TerminalColours, window, cx| ws.open_scheme_float(window, cx)),
            )
            .on_action(cx.listener(|ws, _: &DuplicateTabNewSignIn, window, cx| {
                ws.duplicate_tab_with(ws.active_in(window), false, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &NextTab, window, cx| {
                if ws.asks_in(window) {
                    return;
                }
                let next = ws.strip_step(ws.strip_in(window), 1);
                ws.activate(next, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &PrevTab, window, cx| {
                if ws.asks_in(window) {
                    return;
                }
                let prev = ws.strip_step(ws.strip_in(window), -1);
                ws.activate(prev, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &SelectTab1, window, cx| ws.select_nth(0, window, cx)))
            .on_action(cx.listener(|ws, _: &SelectTab2, window, cx| ws.select_nth(1, window, cx)))
            .on_action(cx.listener(|ws, _: &SelectTab3, window, cx| ws.select_nth(2, window, cx)))
            .on_action(cx.listener(|ws, _: &SelectTab4, window, cx| ws.select_nth(3, window, cx)))
            .on_action(cx.listener(|ws, _: &SelectTab5, window, cx| ws.select_nth(4, window, cx)))
            .on_action(cx.listener(|ws, _: &SelectTab6, window, cx| ws.select_nth(5, window, cx)))
            .on_action(cx.listener(|ws, _: &SelectTab7, window, cx| ws.select_nth(6, window, cx)))
            .on_action(cx.listener(|ws, _: &SelectTab8, window, cx| ws.select_nth(7, window, cx)))
            .on_action(cx.listener(|ws, _: &SelectTab9, window, cx| {
                let last = ws.strip_range(ws.strip_in(window)).end.saturating_sub(1);
                ws.activate(last, window, cx)
            }))
            .on_action(cx.listener(|_, _: &Minimize, window, _| window.minimize_window()))
            // Issue #337: the window's own full screen (macOS: its own Space). The layout follows the new size.
            .on_action(cx.listener(|_, _: &ToggleFullScreen, window, _| window.toggle_fullscreen()))
            .on_action(cx.listener(|ws, _: &ToggleSidebar, _, cx| {
                ws.sidebar_open = !ws.sidebar_open;
                // Issue #212 item 6: the next start opens the same way.
                ws.save_settings();
                cx.notify();
            }))
            .on_action(cx.listener(|ws, _: &WidenSidebar, window, cx| {
                ws.step_sidebar(sidebar_size::STEP, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &SortTopLevel, _, cx| {
                if ws.arranged_by_hand(&[]) {
                    ws.sort_by_name(&[], cx);
                } else {
                    ws.push_hint(tr!("Already sorted by name.").to_string(), cx);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|ws, _: &NarrowSidebar, window, cx| {
                ws.step_sidebar(-sidebar_size::STEP, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ToggleFiles, window, cx| {
                ws.toggle_files(ws.strip_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &crate::FilesAsRoot, window, cx| {
                ws.files_as_root(ws.strip_in(window), cx)
            }))
            .on_action(cx.listener(|ws, _: &ToggleHistoryPanel, _, cx| ws.toggle_history_panel(cx)))
            .on_action(cx.listener(|ws, _: &ToggleMonitorPanel, _, cx| {
                ws.toggle_side_panel(sidebar_history::Side::Monitor, cx)
            }))
            .on_action(cx.listener(|ws, _: &ToggleSnippetsPanel, _, cx| {
                ws.toggle_side_panel(sidebar_history::Side::Snippets, cx)
            }))
            .on_action(cx.listener(|ws, _: &ToggleFilesAuto, window, cx| {
                ws.files_auto = !ws.files_auto;
                if ws.files_auto {
                    // Switched on: the dock follows SFTP again, whatever it was closed by hand before.
                    ws.files_hidden = false;
                }
                ws.settle_dock(ws.strip_in(window), cx);
                ws.save_settings();
                cx.notify();
            }))
            .on_action(
                cx.listener(|ws, _: &ShowShortcuts, window, cx| ws.open_shortcuts(window, cx)),
            )
            .on_action(
                cx.listener(|ws, _: &ChangeShortcuts, window, cx| ws.open_keys_page(window, cx)),
            )
            .on_action(
                cx.listener(|ws, _: &OwnHighlighting, window, cx| ws.open_own_rules(window, cx)),
            )
            .on_action(
                cx.listener(|ws, _: &TypeClipboard, window, cx| ws.type_clipboard(window, cx)),
            )
            .on_action(cx.listener(|ws, _: &ShowNotices, window, cx| ws.open_notices(window, cx)))
            .on_action(cx.listener(|ws, _: &OpenAbout, window, cx| ws.open_about(window, cx)))
            .on_action(
                cx.listener(|ws, _: &OpenHelp, window, cx| ws.open_help(HelpAt::Pages, window, cx)),
            )
            .on_action(
                cx.listener(|ws, _: &OpenMyData, window, cx| {
                    ws.open_help(HelpAt::Data, window, cx)
                }),
            )
            .on_action(
                cx.listener(|ws, _: &ImportMobaXterm, window, cx| ws.import_mobaxterm(window, cx)),
            )
            .on_action(cx.listener(|ws, _: &ImportPutty, window, cx| {
                ws.import_sessions(ImportSource::Putty, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ImportSecureCrt, window, cx| {
                ws.import_sessions(ImportSource::SecureCrt, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ImportXshell, window, cx| {
                ws.import_sessions(ImportSource::Xshell, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ImportWindTerm, window, cx| {
                ws.import_sessions(ImportSource::WindTerm, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ExternalTools, window, cx| ws.open_tools(window, cx)))
            .on_action(cx.listener(|ws, _: &DesktopShortcut, window, cx| {
                ws.make_desktop_shortcut(window, cx)
            }))
            .on_action(
                cx.listener(|ws, _: &FolderMenu, window, cx| ws.open_folder_menu(window, cx)),
            )
            .on_action(
                cx.listener(|ws, _: &AddMany, window, cx| ws.open_add_many(None, window, cx)),
            )
            .on_action(cx.listener(|ws, _: &ImportCsv, window, cx| {
                ws.import_sessions(ImportSource::Csv, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ImportOther, window, cx| {
                ws.import_sessions(ImportSource::Other, window, cx)
            }))
            .on_action(cx.listener(|ws, _: &ExportCsv, _, cx| ws.export_csv(cx)))
            .on_action(cx.listener(|ws, _: &CheckHosts, _, cx| ws.check_selected_hosts(cx)))
            .on_action(cx.listener(|ws, _: &RecentlyDeleted, window, cx| {
                ws.open_settings(window, cx);
                ws.show_settings_section("Backups", cx); // l10n: not-ui key
            }))
            .on_action(cx.listener(|ws, _: &ShowHosts, window, cx| ws.activate(0, window, cx)))
            .on_action(
                // R3 P4: one box. "Connect" opens it with a connect-first placeholder.
                cx.listener(|ws, _: &QuickConnect, window, cx| {
                    ws.open_palette_with(connect_placeholder(), "", window, cx)
                }),
            )
            .on_action(cx.listener(|ws, _: &EditSession, window, cx| {
                if let Some(id) = ws.selected.clone().filter(|id| id != "local") {
                    ws.open_editor(Some(id), Vec::new(), window, cx)
                }
            }))
            .on_action(cx.listener(|ws, _: &DuplicateSession, _, cx| {
                if let Some(id) = ws.selected.clone() {
                    ws.duplicate_session(&id, cx);
                }
            }))
            .on_action(cx.listener(|ws, _: &SessionActions, window, cx| {
                // Shift+F10 in the tree: the cursor row's menu (folders too, R1 §1.8), anchored at the row.
                if ws.tree.focus.is_focused(window) && ws.open_cursor_menu(window, cx) {
                    return;
                }
                // Keyboard / menu-bar route to the same menu a right-click opens (shown beside the sidebar).
                if let Some(id) = ws.selected.clone().filter(|id| id != "local") {
                    let at = gpui::point(ws.tree_menu_x(window), px(ws.bar_height() + 120.0));
                    ws.open_menu(MenuTarget::Session(id), at, cx)
                }
            }))
            .on_action(cx.listener(|ws, _: &NewSession, window, cx| {
                ws.open_editor(None, Vec::new(), window, cx)
            }))
            .on_action(
                cx.listener(|ws, _: &NewFolder, window, cx| ws.start_new_folder(None, window, cx)),
            )
    }
}

/// A window's root key context: `Workspace`, plus [`crate::SPLIT_TAB`] while the tab it shows is split (only then are
/// Alt+[ and Alt+] the app's, issue #463).
fn workspace_key_context(shown: Option<&Tab>) -> gpui::KeyContext {
    let mut kc = gpui::KeyContext::default();
    kc.add("Workspace"); // l10n: not-ui key context name
    if matches!(shown, Some(Tab::Terminal(t)) if t.panes.len() > 1) {
        kc.add(crate::SPLIT_TAB);
    }
    kc
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Issue #342: a detached window draws its own strip; a window that draws none (being closed) draws nothing.
        // What follows is the main window's.
        self.keep_banners(cx);
        let here = window.window_handle();
        if here != self.main {
            return match self.strip_of_handle(here) {
                Some(s) if s != MAIN_STRIP => self.render_detached(s, window, cx),
                _ => div().into_any_element(),
            };
        }
        #[cfg(test)]
        tab_window::hooks::count_render(window);
        static TRACED: std::sync::Once = std::sync::Once::new();
        TRACED.call_once(|| {
            if std::env::var_os("MYXTERM_TRACE_STARTUP").is_some()
                && let Some(t0) = crate::STARTED.get()
            {
                eprintln!("startup: first render in {:?}", t0.elapsed()); // l10n: not-ui stderr log
            }
        });
        // A divider drag that ended where no handler saw the mouse up (or whose tab went away) still settles.
        if self.split_drag.is_some() && !cx.has_active_drag() {
            self.settle_split_drag(cx);
        }
        self.settle_tab_drag(cx);
        if self.sidebar_drag && !cx.has_active_drag() {
            self.settle_sidebar_drag(cx);
        }
        self.settle_name_field(window, cx);
        self.updates_after_first_frame(cx);
        self.sync_menu_checks(MAIN_STRIP, window, cx);
        // Checks decided elsewhere (Settings, the Updates page): the "checks are on" toast has nothing left to say.
        if !self.upd.strip {
            self.toasts.retain(|t| !t.disclosure);
        }
        if std::mem::take(&mut self.upd_sheet_focus) && self.upd_sheet.is_some() {
            window.focus(&self.close_focus, cx);
        }
        if std::mem::take(&mut self.close_refocus)
            && self.pending_close.is_none()
            && self.upd_sheet.is_none()
            && self.close_focus.is_focused(window)
        {
            self.refocus_active(window, cx);
        }
        self.refresh_tree();
        self.measure_tree(window);
        if self.tree.drag.is_some() && !cx.has_active_drag() {
            self.tree.drag = None; // dropped outside the tree
        }
        self.sync_monitor(window, cx);
        let strip = self.strip_in(window);
        let content: Option<gpui::AnyElement> = match self.tabs.get(self.active_of(strip)) {
            Some(Tab::Home) => Some(self.home(window, cx).into_any_element()),
            Some(Tab::Settings) => Some(self.settings_page(window, cx)),
            Some(Tab::Updates) => Some(self.updates_page(cx)),
            Some(Tab::Terminal(t)) => Some(self.panes_view(t, cx)),
            Some(Tab::Cold(t)) => Some(self.cold_card(t, window, cx)),
            Some(Tab::Workspaces) => Some(self.workspaces_page(window, cx)),
            #[cfg(feature = "agents")]
            Some(Tab::AgentsPage) => Some(self.agents_page(window, cx)),
            Some(t) => t.view().map(|v| v.into_any_element()),
            None => None,
        };
        let bar = self
            .bar_pinned
            .then(|| self.command_bar(false, window, cx).into_any_element());
        let peek = (!self.bar_pinned && self.bar_peek)
            .then(|| self.command_bar(true, window, cx).into_any_element());
        let edges = self.csd_resize_edges(window);
        // Every overlay drawn above the tab content this frame, in drawing order: one list is both what is drawn and
        // what an agent card counts as covering it (MCP-001 3c recheck, review S3), so a new sheet can't be drawn
        // without being counted. The peeking command bar is an overlay too. Issue #342: only this (the main)
        // window's sheets, palette and menu; a detached window draws its own.
        let main = strips::WinId::MAIN;
        let mut overlays: Vec<gpui::AnyElement> = Vec::new();
        overlays.extend(self.editor.clone().map(IntoElement::into_any_element));
        overlays.extend(
            self.pw_sheet
                .as_ref()
                .map(|s| s.0.clone().into_any_element()),
        );
        overlays.extend(
            self.moba_sheet
                .as_ref()
                .map(|s| s.0.clone().into_any_element()),
        );
        overlays.extend(
            self.history_sheet_in(main)
                .map(IntoElement::into_any_element),
        );
        overlays.extend(self.sheet_in(main).map(IntoElement::into_any_element));
        overlays.extend(
            self.snippet_sheet_in(main)
                .map(IntoElement::into_any_element),
        );
        if self.sheet_win == main {
            overlays.extend(self.close_box(cx).map(IntoElement::into_any_element));
        }
        overlays.extend(
            self.edits_guard_box(main, cx)
                .map(IntoElement::into_any_element),
        );
        overlays.extend(self.updates_sheet(cx).map(IntoElement::into_any_element));
        overlays.extend(self.tree_confirm_box(cx).map(IntoElement::into_any_element));
        overlays.extend(self.name_sheet_box(cx).map(IntoElement::into_any_element));
        overlays.extend(self.move_picker_box(cx).map(IntoElement::into_any_element));
        overlays.extend(self.icon_picker_box().map(IntoElement::into_any_element));
        overlays.extend(
            self.tmux_picker_box(main, window)
                .map(IntoElement::into_any_element),
        );
        overlays.extend(
            self.paste_picker_box(main, window)
                .map(IntoElement::into_any_element),
        );
        overlays.extend(
            self.containers_box(main, window)
                .map(IntoElement::into_any_element),
        );
        overlays.extend(
            self.team_question_box(main, window)
                .map(IntoElement::into_any_element),
        );
        overlays.extend(
            self.conn_details_box(main, window)
                .map(IntoElement::into_any_element),
        );
        overlays.extend(
            self.scheme_float_box(main, window)
                .map(IntoElement::into_any_element),
        );
        if self.palette.as_ref().is_none_or(|p| p.win == main) {
            overlays.extend(
                self.palette_box(window, cx)
                    .map(IntoElement::into_any_element),
            );
        }
        overlays.extend(
            self.context_menu(strip, cx)
                .map(IntoElement::into_any_element),
        );
        #[cfg(feature = "agents")]
        overlays.extend(self.agents_review_box(window, cx));
        #[cfg(feature = "agents")]
        overlays.extend(self.agents_grant_box(window, cx));
        #[cfg(feature = "agents")]
        self.agents_observe(peek.is_some() || !overlays.is_empty(), window, cx);
        let root = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(c(color::TERMINAL))
            .font_family(theme::UI_FONT)
            // DES-007 R2 #1: the base size for everything that doesn't set one (GPUI's default is ~16 px).
            .text_size(px(size::UI_TEXT))
            // Issue #219: and the base colour. GPUI's default is black, unreadable on the Dark and High contrast
            // planes, so text that sets no colour of its own (a chip label, a checkbox caption) vanished there.
            .text_color(c(color::TEXT))
            // Inherited by every text below: no ligatures anywhere (hosts, ports and commands are facts).
            .font_features(theme::no_ligatures())
            .track_focus(&self.focus)
            .key_context(workspace_key_context(self.tabs.get(self.active_in(window))));
        Self::bind_actions(root, cx)
            .children(bar)
            .child(
                div()
                    .id("main-row")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(self.sidebar_right, |d| d.flex_row_reverse())
                    .map(|d| self.sidebar_drag_area(d, cx))
                    .when(self.sidebar_open, |d| d.child(self.sidebar(window, cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(self.tab_bar(strip, window, cx))
                            .when_some(self.data_notice.clone(), |d, b| {
                                d.child(self.banner_bar(b, true, cx))
                            })
                            .when_some(self.banner.clone(), |d, b| {
                                d.child(self.banner_bar(b, false, cx))
                            })
                            .when_some(self.crash_notice.clone(), |d, p| {
                                d.child(self.crash_bar(p, cx))
                            })
                            .children(self.rescue_bar(cx))
                            .children(self.restore_bar(cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .child(div().flex_1().min_w_0().children(content))
                                    .when(self.dock_visible(strip, cx), |d| {
                                        d.child(
                                            div()
                                                .w(px(380.0))
                                                .max_w(gpui::relative(0.45))
                                                .flex_none()
                                                .border_l_1()
                                                .border_color(c(color::SEPARATOR))
                                                .child(self.files_dock(strip, cx)),
                                        )
                                    }),
                            )
                            .child(self.status_bar(window, cx)),
                    )
                    // Last, so its zone is above the tree and the terminal.
                    .when(self.sidebar_open, |d| {
                        d.child(self.sidebar_edge(window, cx))
                    }),
            )
            .children(peek)
            .children(edges)
            .children(overlays)
            .children(self.arm_clear_layer(cx))
            .children(self.toast_stack(Some(self.toast_room(window)), cx))
            .into_any_element()
    }
}

/// The app quits: GPUI's quit, which runs every `on_app_quit` handler. Only after the live-session guard let it
/// (a confirmed sheet, or nothing live), and the only way the workspace quits.
fn quit_app(cx: &mut App) {
    #[cfg(test)]
    quit_tests::QUITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    cx.quit();
}

/// The workspace, for the app-level Quit (see [`quit_guarded`]).
struct HubGlobal(gpui::WeakEntity<Workspace>);

impl gpui::Global for HubGlobal {}

/// The Mac App Store edition: why a picked folder was not taken (review M4).
#[cfg(feature = "mac-app-store")]
pub(crate) fn say_too_wide(cx: &mut App) {
    if let Some(hub) = cx.try_global::<HubGlobal>().and_then(|h| h.0.upgrade()) {
        hub.update(cx, |ws, cx| {
            ws.push_lasting_toast(crate::edition::too_wide().to_owned(), cx)
        });
    }
}

/// Issue #342 (Fable M-2): Quit that no workspace element handled. GPUI sends an action to the window's root when the
/// focused element isn't drawn, and the root of a detached window isn't the workspace's element, so the app-level
/// handler must ask too: it goes through the same live-session guard, in the window in front when it draws the
/// workspace (else the main window). Never a quit without the guard.
pub(crate) fn quit_guarded(cx: &mut App) {
    // The action is dispatched while its window is being updated: ask after that.
    cx.defer(|cx| {
        let Some(hub) = cx.try_global::<HubGlobal>().and_then(|h| h.0.upgrade()) else {
            quit_app(cx);
            return;
        };
        let (main, front) = {
            let ws = hub.read(cx);
            let front = cx
                .active_window()
                .filter(|h| ws.strip_of_handle(*h).is_some());
            (ws.main, front.unwrap_or(ws.main))
        };
        let ask = |w: gpui::AnyWindowHandle, cx: &mut App| {
            w.update(cx, |_, window, cx| {
                hub.update(cx, |ws, cx| ws.request_quit(window, cx))
            })
        };
        let asked = ask(front, cx).or_else(|_| ask(main, cx));
        // No window left to ask in: nothing can be shown, the run ends as it would have.
        if asked.unwrap_or(true) {
            quit_app(cx);
        }
    });
}

/// Demo mode's folder. Emptied once per run: an earlier run with the same process number may have left its files here,
/// and a lone `sessions.toml.bak` counts as an interrupted save.
pub(crate) fn demo_dir() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("myxterm-demo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    });
    let _ = std::fs::create_dir_all(dir);
    dir.clone()
}

fn demo_store() -> (Option<Store>, Option<String>) {
    let dir = demo_dir();
    match Store::load(dir.join("sessions.toml")) {
        Ok(mut s) => {
            let _ = s.import(myxterm_sessions::demo::inventory());
            (
                Some(s),
                Some(
                    tr!(
                        "Demo mode: invented hosts on documentation networks. Your saved sessions are not loaded."
                    )
                    .to_owned(),
                ),
            )
        }
        Err(e) => (None, Some(tr!("Demo store unavailable: {e}", e = e))),
    }
}

/// Loads and installs the custom environment labels. A file that can't be read leaves every custom-labelled session
/// treated as PROD (fail closed) and says so; returns that notice.
pub(crate) fn load_env_labels() -> Option<String> {
    use myxterm_sessions::env_labels;
    let path = env_labels::path()?;
    match env_labels::EnvLabels::load(&path) {
        Ok(l) => {
            env_labels::install(l);
            None
        }
        Err(e) => {
            env_labels::install_fail_closed();
            Some(tr!(
                safety,
                "Environment labels couldn't be read ({e}); environments.toml was left untouched. Until it is fixed, every session with a custom label is treated as PROD.",
                e = e
            ))
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Pattern {
    Solid,
    Hatched,
    Dotted,
}

/// The theme role of a custom label's colour (discussion #86).
pub(crate) fn label_role(colour: myxterm_sessions::env_labels::EnvColour) -> u32 {
    use myxterm_sessions::env_labels::EnvColour;
    match colour {
        EnvColour::Blue => color::ENV_BLUE,
        EnvColour::Violet => color::ENV_VIOLET,
        EnvColour::Green => color::ENV_GREEN,
        EnvColour::Orange => color::ENV_ORANGE,
        EnvColour::Slate => color::ENV_SLATE,
    }
}

/// Whether `role` is a custom label colour.
fn is_label_role(role: u32) -> bool {
    matches!(
        role,
        color::ENV_BLUE
            | color::ENV_VIOLET
            | color::ENV_GREEN
            | color::ENV_ORANGE
            | color::ENV_SLATE
    )
}

/// Environment colour and band pattern. The pattern carries the meaning in greyscale too (UI_SPEC §5, §17). A
/// production-like custom label is PROD here, as for every guard: red means "production" and nothing else.
pub(crate) fn env_style(env: Option<&str>) -> Option<(u32, Pattern)> {
    let env = env?;
    if myxterm_sessions::is_prod_env(env) {
        return Some((color::PROD, Pattern::Solid));
    }
    if let Some(l) = myxterm_sessions::env_labels::installed().get(env) {
        return Some((label_role(l.colour), Pattern::Dotted));
    }
    Some(match env.trim().to_lowercase().as_str() {
        "staging" | "stage" | "stg" => (color::STG, Pattern::Hatched),
        "lab" | "dev" | "test" => (color::LAB, Pattern::Dotted),
        _ => (color::TEXT_TERTIARY, Pattern::Dotted),
    })
}

/// One drawing of "how you get there" (DES-007 R2 S2): jump hosts, then `user@host`, mono 12 — `user@` tertiary,
/// hops secondary with a small chevron, the final host bright. Used on cards and in the selection line.
pub(crate) fn hop_chain(label: &str, jump: Option<&str>) -> gpui::Div {
    hop_chain_in(label, jump, color::TEXT)
}

/// [`hop_chain`] with the final host in `host_col`: cards draw it secondary so the name leads (ENV_COLOUR_R1 §3).
pub(crate) fn hop_chain_in(label: &str, jump: Option<&str>, host_col: u32) -> gpui::Div {
    let mut d = div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .font_family(theme::MONO_FONT)
        .text_size(px(size::UI_SECONDARY));
    for hop in jump
        .into_iter()
        .flat_map(|j| j.split(','))
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        d = d
            .child(
                div()
                    .flex_none()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(hop.to_string()),
            )
            .child(icon("chevron-right", 10.0, color::TEXT_TERTIARY));
    }
    match label.rsplit_once('@') {
        Some((user, host)) => d
            .child(
                div()
                    .flex_none()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(format!("{user}@")),
            )
            .child(
                div()
                    .min_w_0()
                    .text_ellipsis()
                    .text_color(c(host_col))
                    .child(host.to_string()),
            ),
        None => d.child(
            div()
                .min_w_0()
                .text_ellipsis()
                .text_color(c(host_col))
                .child(label.to_string()),
        ),
    }
}

/// The mark colour (bands, card edges, summary squares) for an environment's text colour (DES-007 R2 #3).
pub(crate) fn mark_of(col: u32) -> u32 {
    match col {
        color::PROD => color::PROD_MARK,
        color::STG => color::STG_MARK,
        color::LAB => color::LAB_MARK,
        other => other,
    }
}

pub(crate) fn env_label(env: &str) -> String {
    // A custom label is shown as its owner wrote it ("Acme DR").
    if let Some(l) = myxterm_sessions::env_labels::installed().get(env) {
        return l.name.clone();
    }
    // Every other name of production is PROD on the tag too ("live", "prd"): one word for one meaning.
    if myxterm_sessions::is_prod_alias(env) {
        return "PROD".into();
    }
    // Anything else (a custom environment typed in the editor, an imported "qa") in capitals, as typed.
    match env.trim().to_lowercase().as_str() {
        "staging" | "stage" => "STG".into(),
        other => other.to_uppercase(),
    }
}

/// The environment band: 3 px, solid / dashed / dotted. `None` when the host is unclassified.
pub(crate) fn band(env: Option<&str>, vertical: bool) -> Option<gpui::AnyElement> {
    let (col, pattern) = env_style(env)?;
    Some(match pattern {
        Pattern::Solid => band_box(vertical).bg(c(mark_of(col))).into_any_element(),
        Pattern::Hatched => dashes(vertical, c(mark_of(col)), &[(6.0, 3.0)]),
        Pattern::Dotted => dashes(vertical, c(mark_of(col)), &[(3.0, 3.0)]),
    })
}

fn band_box(vertical: bool) -> gpui::Div {
    if vertical {
        div().w(px(size::BAND)).h_full()
    } else {
        div().h(px(size::BAND)).w_full()
    }
    .flex_none()
}

/// A band of (on, off) dashes, repeated over its whole length however long the pane (B45: a fixed number of
/// segments ended short of the right edge in a wide pane). Painted as quads: no element per dash.
fn dashes(vertical: bool, col: gpui::Hsla, pattern: &'static [(f32, f32)]) -> gpui::AnyElement {
    band_box(vertical)
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |b: gpui::Bounds<gpui::Pixels>, _, window, _| {
                    let end = f32::from(if vertical {
                        b.size.height
                    } else {
                        b.size.width
                    });
                    let mut at = 0.0;
                    for (on, off) in pattern.iter().cycle() {
                        if at >= end {
                            break;
                        }
                        let len = on.min(end - at);
                        let r = if vertical {
                            gpui::Bounds::new(
                                gpui::point(b.origin.x, b.origin.y + px(at)),
                                gpui::size(b.size.width, px(len)),
                            )
                        } else {
                            gpui::Bounds::new(
                                gpui::point(b.origin.x + px(at), b.origin.y),
                                gpui::size(px(len), b.size.height),
                            )
                        };
                        window.paint_quad(gpui::fill(r, col));
                        at += on + off;
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// The ADMIN band's pattern (issue #360): dash-dot, unlike PROD (solid), STG (dashes) and LAB (dots), so the class
/// is told by pattern and text, never by colour alone. (on, off) lengths in px, repeated.
pub(crate) const ADMIN_BAND: [(f32, f32); 2] = [(9.0, 3.0), (3.0, 3.0)];

/// The ADMIN band (issue #360): 3 px, dash-dot, in the primary text colour (the strongest neutral of every theme,
/// no environment's hue).
pub(crate) fn admin_band(vertical: bool) -> gpui::AnyElement {
    dashes(vertical, c(color::TEXT), &ADMIN_BAND)
}

/// The ADMIN tag (issue #360): the word, on an inverted neutral plate (primary text colour behind the app plane's
/// colour), so it reads as its own class next to every environment plate in dark, light and high contrast.
pub(crate) fn admin_plate() -> gpui::Div {
    div()
        .h(px(18.0))
        .px(px(5.0))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(size::R_SM))
        .text_size(px(size::TAG))
        .font_family(theme::UI_FONT)
        .font_weight(FontWeight::BOLD)
        .bg(c(color::TEXT))
        .text_color(c(color::APP))
        .child(crate::admin::TAG)
}

/// Keyboard focus ring (UI review R2 #1): every clickable control is a Tab stop and shows this ring only when it
/// was reached with the keyboard. Enter / Space activate it (GPUI keyboard click).
pub(crate) fn focusable<E: InteractiveElement + StatefulInteractiveElement + Styled>(e: E) -> E {
    // DES-007 §5: a 2 px accent ring drawn as a shadow, so focusing never changes the control's size or reads as
    // "selected" (the old ring was a 2 px border).
    crate::reveal::mark(e)
        .tab_index(0)
        .focus_visible(|s| s.shadow(theme::focus_ring()))
}

/// [`focusable`] for a control without a background of its own in some state (rows, checkboxes, links, ghost and icon
/// buttons): the same ring, drawn inside the edge. GPUI paints an outer shadow under the whole element, so with nothing
/// over it the "ring" filled the row with the accent and its text could not be read (BUG-212).
pub(crate) fn focusable_flat<E: InteractiveElement + StatefulInteractiveElement + Styled>(
    e: E,
) -> E {
    crate::reveal::mark(e)
        .tab_index(0)
        .focus_visible(|s| s.shadow(theme::focus_ring_inside()))
}

/// The one plate component for every tag (DES-007 §2.3): **filled** where a keystroke can hurt (identity strips,
/// palette rows, confirmations), **tinted** for PROD in lists and for status chips. Lists draw STG / LAB / custom
/// tags with [`env_marker`] instead (ENV_COLOUR_R1 §2.1). High contrast has no tints: the tinted plate becomes a
/// 2 px outline.
pub(crate) fn plate(text: String, col: u32, filled: bool) -> gpui::Div {
    let text_col = if col == color::PROD {
        color::PROD_TEXT
    } else if col == color::LOCAL {
        // R3 T10: the neutral colour on its own tint is below 4.5:1 at 11 px; its text is secondary instead.
        color::TEXT_SECONDARY
    } else {
        col
    };
    div()
        .h(px(18.0))
        .px(px(5.0))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(size::R_SM))
        .text_size(px(size::TAG))
        .font_family(theme::UI_FONT)
        .font_weight(FontWeight::SEMIBOLD)
        .when(filled, |d| d.bg(c(col)).text_color(c(color::ON_FILL)))
        .when(!filled && theme::tints(), |d| {
            d.bg(theme::tint(col)).text_color(c(text_col))
        })
        .when(!filled && !theme::tints(), |d| {
            d.border_2().border_color(c(col)).text_color(c(text_col))
        })
        .child(text)
}

pub(crate) fn env_plate(env: &str, filled: bool) -> gpui::Div {
    let (col, _) = env_style(Some(env)).unwrap_or((color::TEXT_TERTIARY, Pattern::Dotted));
    plate(env_label(env), col, filled)
}

/// How an environment is drawn in a list (ENV_COLOUR_R1 §2.1): colour in lists belongs to PROD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListMark {
    /// PROD: the tinted plate (2 px outline in high contrast).
    Plate,
    /// STG / LAB: the quiet marker, a 6 px square in this mark colour, then the label.
    Square(u32),
    /// A custom tag: the label only, no square.
    Label,
    /// Unclassified: nothing (absence keeps one meaning, §2.5).
    Nothing,
}

/// The list form for an environment. One rule for every list: sidebar tree, Hosts cards and list view, tunnels.
pub(crate) fn list_mark(env: Option<&str>) -> ListMark {
    match env_style(env.map(str::trim).filter(|e| !e.is_empty())) {
        None => ListMark::Nothing,
        Some((color::PROD, _)) => ListMark::Plate,
        Some((col, _)) if col == color::STG || col == color::LAB || is_label_role(col) => {
            ListMark::Square(mark_of(col))
        }
        Some(_) => ListMark::Label,
    }
}

/// The environment in a list row or a card (§2.1): PROD keeps its tinted plate; STG / LAB get the quiet marker
/// (18 px tall, square and label centred, gap 5, right padding 5 so the label ends where a plate's text does);
/// a custom tag is the label alone. No fill, no border, no hover state of its own.
pub(crate) fn env_marker(env: Option<&str>) -> Option<gpui::Div> {
    let form = list_mark(env);
    let env = env?.trim();
    let quiet = |square: Option<u32>| {
        div()
            .h(px(18.0))
            .pr(px(5.0))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(px(size::TAG))
            .font_family(theme::UI_FONT)
            .font_weight(FontWeight::MEDIUM)
            // UI_SPEC §9: never 11 px in the tertiary colour. HC: the label in TEXT.
            .text_color(c(if theme::tints() {
                color::TEXT_SECONDARY
            } else {
                color::TEXT
            }))
            .when_some(square, |d, col| {
                d.child(div().size(px(6.0)).flex_none().rounded(px(1.0)).bg(c(col)))
            })
            .child(env_label(env))
    };
    match form {
        ListMark::Nothing => None,
        ListMark::Plate => Some(plate(env_label(env), color::PROD, false)),
        ListMark::Square(col) => Some(quiet(Some(col))),
        ListMark::Label => Some(quiet(None)),
    }
}

/// A card's or list row's 3 px left edge (ENV_COLOUR_R1 §3): PROD only, so a red edge means exactly one thing.
pub(crate) fn card_edge(env: Option<&str>) -> Option<u32> {
    (list_mark(env) == ListMark::Plate).then_some(color::PROD_MARK)
}

/// "This session is open" in a list (ENV_COLOUR_R1 §2.8): a 6 px ring, 1.5 px stroke, secondary. Green stays for
/// "connected ok" in the identity strip.
pub(crate) fn open_mark() -> gpui::Div {
    div()
        .size(px(6.0))
        .flex_none()
        .rounded_full()
        .border(px(1.5))
        .border_color(c(color::TEXT_SECONDARY))
}

/// Severity rank of an environment: PROD 4, staging 3, lab 2, any custom tag 1.
fn env_rank(e: &str) -> u8 {
    match env_style(Some(e)).map(|(col, _)| col) {
        Some(col) if col == color::PROD => 4,
        Some(col) if col == color::STG => 3,
        Some(col) if col == color::LAB => 2,
        _ => 1,
    }
}

/// Severity order for a tab holding several panes: PROD, then staging, then lab, then any custom tag.
pub(crate) fn most_severe_env(envs: impl Iterator<Item = Option<String>>) -> Option<String> {
    envs.flatten().max_by_key(|e| env_rank(e))
}

/// A Hosts group's environment summary: (word, colour, count), most severe first (ENV_COLOUR_R1 §3: PROD first),
/// then in order of appearance. Plain lower-case words ("prod", "staging", "lab", custom tags).
pub(crate) fn env_summary<'a>(
    entries: impl IntoIterator<Item = &'a Entry>,
) -> Vec<(String, u32, usize)> {
    let mut mix: Vec<(String, u32, usize, u8)> = Vec::new();
    for env in entries.into_iter().filter_map(|e| e.environment.as_deref()) {
        let env = env.trim();
        if env.is_empty() {
            continue;
        }
        let (col, _) = env_style(Some(env)).unwrap_or((color::TEXT_TERTIARY, Pattern::Dotted));
        let word = match env_label(env).as_str() {
            "PROD" => "prod".to_string(),
            "STG" => "staging".to_string(),
            other => other.to_lowercase(),
        };
        match mix.iter_mut().find(|(k, ..)| *k == word) {
            Some((_, _, n, _)) => *n += 1,
            None => mix.push((word, col, 1, env_rank(env))),
        }
    }
    // Stable: equal ranks keep their order of appearance.
    mix.sort_by_key(|(.., rank)| std::cmp::Reverse(*rank));
    mix.into_iter().map(|(w, col, n, _)| (w, col, n)).collect()
}

/// Above this many hosts the Hosts page is a list unless the user chose cards. It is also the most cards the
/// page builds: cards are not virtualized, so a larger inventory shown as cards stops here and says so.
const HOME_CARDS_MAX: usize = 200;

/// Where PageDown / PageUp move a scrolled column (GPUI offsets: 0 at the top, `-max` at the end): a page less one
/// row, so the row at the edge stays in sight, never past either end.
fn paged_offset(offset: f32, max: f32, page: f32, down: bool) -> f32 {
    let step = (page - ROW_H).max(ROW_H);
    let y = if down { offset - step } else { offset + step };
    y.clamp(-max.max(0.0), 0.0)
}

/// Below this many hosts the Hosts page shows no "Recent" group (it would repeat cards already visible).
const RECENT_SHORTCUT_MIN: usize = 8;

/// A fact in the status bar (address, shell, port, size): mono, secondary. Prose stays in the UI font (R2 D17).
/// A [`mono_fact`] that is cut with an ellipsis when its row is narrow (the status bar's host, B45).
fn mono_cut(text: impl Into<gpui::SharedString>) -> gpui::Div {
    mono_fact(text)
        .debug_selector(|| "status-host".into())
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

fn mono_fact(text: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .font_family(theme::MONO_FONT)
        .text_color(c(color::TEXT_SECONDARY))
        .child(text.into())
}

pub(crate) fn keycap(k: &'static str) -> gpui::Div {
    // DES-007 §5.11: a quiet fill, no border.
    div()
        .h(px(16.0))
        .min_w(px(16.0))
        .px(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size::R_SM))
        .bg(c(color::HOVER))
        .font_family(theme::MONO_FONT)
        .text_size(px(size::TAG))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(color::TEXT_SECONDARY))
        .child(k)
}

/// The tooltip line of a background tab with new output (issue #322).
fn new_output_label() -> String {
    tr!("New output since you last looked at this tab").to_string()
}

/// The "new output" dot on a background tab's icon (issue #322): 6 px accent, on the icon's top-right corner, ringed
/// in the bar's colour so it stays a dot over any icon.
fn new_output_dot(i: usize) -> impl IntoElement {
    div()
        .debug_selector(move || format!("tab-new-output-{i}"))
        .absolute()
        .top(px(-2.0))
        .right(px(-3.0))
        .size(px(8.0))
        .rounded_full()
        .border_1()
        .border_color(c(color::APP))
        .bg(c(color::ACCENT))
}

/// A split tab's pane count (design review R3 T6): keycap-shaped, tertiary, so it never reads as an unread badge.
pub(crate) fn count_chip(n: usize) -> gpui::Div {
    div()
        .h(px(16.0))
        .min_w(px(16.0))
        .px(px(4.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(size::R_SM))
        .bg(c(color::HOVER))
        .font_family(theme::MONO_FONT)
        .text_size(px(size::TAG))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(color::TEXT_TERTIARY))
        .child(n.to_string())
}

/// The line between two groups of a menu, with a little air: every menu drawn here uses this one.
pub(crate) fn menu_line() -> gpui::Div {
    div().h(px(1.0)).my_1().bg(c(color::SEPARATOR))
}

/// A menu row's shortcut: plain quiet text at the row's right edge, as in the system's own menus, so the commands are
/// what is read (user remark 2026-12-25, W8). Keycaps are for the shortcut list, the palette, tooltips and hints.
pub(crate) fn menu_shortcut(s: &'static str) -> gpui::Div {
    div()
        .flex_none()
        .ml_auto()
        .pl_4()
        .whitespace_nowrap()
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(theme::MENU_SHORTCUT))
        .debug_selector(move || format!("menu-keys-{s}"))
        .child(s)
}

/// A command's shortcut as keycaps, 4 px apart (R3 P5, M1: one drawing of a shortcut everywhere).
pub(crate) fn shortcut_caps(s: &'static str) -> gpui::Div {
    let mut d = div().flex().flex_none().items_center().gap(px(4.0));
    for k in crate::palette::shortcut_keys(s) {
        d = d.child(keycap(k));
    }
    d
}

/// Keycap plates plus a label, e.g. [⌘][K] Connect (DES-004 §3.4).
pub(crate) fn hint(keys: &[&'static str], label: &'static str) -> gpui::Div {
    let mut d = div().flex().items_center().gap(px(2.0));
    for k in keys {
        d = d.child(keycap(k));
    }
    d.child(
        div()
            .ml(px(4.0))
            .text_color(c(color::TEXT_TERTIARY))
            .child(label),
    )
}

impl Workspace {
    /// The one empty state (DES-007 §5.12, R2 D18): icon disc, title (no full stop), one line of help, the action.
    /// It fills the page below the header and sits at 38 % of that height, not in a fixed top band.
    pub(crate) fn empty_state(
        icon_name: &'static str,
        title: &'static str,
        text: &'static str,
        action: impl IntoElement,
    ) -> gpui::Div {
        let mut above = div();
        above.style().flex_grow = Some(0.38);
        let mut below = div();
        below.style().flex_grow = Some(0.62);
        div()
            .flex_1()
            .min_h(px(240.0))
            .flex()
            .flex_col()
            .items_center()
            .child(above)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(48.0))
                            .rounded_full()
                            .bg(c(color::HOVER))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(icon_name, 24.0, color::TEXT_TERTIARY)),
                    )
                    .child(
                        div()
                            .mt_2()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(title),
                    )
                    .child(
                        div()
                            .max_w(px(380.0))
                            .text_center()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(text),
                    )
                    .child(div().mt_3().child(action)),
            )
            .child(below)
    }

    /// Primary (`true`) or secondary (`false`) button; see [`Workspace::button_kind`].
    pub(crate) fn button(
        id: &'static str,
        icon_name: &'static str,
        label: &'static str,
        primary: bool,
    ) -> gpui::Stateful<gpui::Div> {
        Self::button_kind(
            id,
            icon_name,
            // Borrowed, never copied (review M5): a translated label is longer than SharedString's inline capacity.
            gpui::SharedString::new_static(label),
            if primary {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            },
        )
    }

    /// The four button kinds (DES-007 §5.1). One primary per view.
    pub(crate) fn button_kind(
        id: impl Into<gpui::ElementId>,
        icon_name: &'static str,
        label: impl Into<gpui::SharedString>,
        kind: ButtonKind,
    ) -> gpui::Stateful<gpui::Div> {
        let label: gpui::SharedString = label.into();
        let (icon_col, text_col) = match kind {
            ButtonKind::Primary => (color::ON_ACCENT, color::ON_ACCENT),
            ButtonKind::Secondary => (color::TEXT_SECONDARY, color::TEXT),
            ButtonKind::Ghost => (color::TEXT_TERTIARY, color::TEXT_SECONDARY),
            ButtonKind::Danger => (color::PROD_TEXT, color::PROD_TEXT),
        };
        let base = div().id(id);
        // A ghost button has no fill: the outer ring would become one (BUG-212).
        let base = if kind == ButtonKind::Ghost {
            focusable_flat(base)
        } else {
            focusable(base)
        };
        base.h(px(28.0))
            .px_3()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .text_size(px(size::UI_TEXT))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(text_col))
            .map(|d| match kind {
                ButtonKind::Primary => d.bg(c(color::ACCENT_FILL)).hover(|s| s.opacity(0.92)),
                ButtonKind::Secondary | ButtonKind::Danger => d
                    .bg(c(color::RAISED))
                    .border_1()
                    .border_color(c(color::BORDER))
                    .shadow(theme::elevation(1))
                    .hover(|s| s.bg(c(color::HOVER))),
                ButtonKind::Ghost => d.hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT))),
            })
            // An empty icon name means a text-only button (DES-007 R2 #4: only the primary keeps its icon).
            .when(!icon_name.is_empty(), |d| {
                d.child(icon(icon_name, 16.0, icon_col))
            })
            .child(label)
    }

    /// A Hosts card (DES-007 §5.5): 264 × 68. Environment (ENV_COLOUR_R1 §3): PROD has the 3 px left edge and the
    /// tinted plate; STG / LAB the quiet marker only; a custom tag its label. No kind glyph: line 2 names the kind.
    /// Click selects; double-click or Enter connects; Shift connects in a new tab (owner decision D2: a stray
    /// click must never open a production session).
    fn host_card(
        &self,
        key: usize,
        e: &Entry,
        show_folder: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let open = self.is_open(&e.id);
        let selected = self.selected.as_deref() == Some(e.id.as_str());
        let light = theme::theme() == theme::Theme::Light;
        let entry = e.clone();
        let edge = card_edge(e.environment.as_deref());
        let (own_icon, own_mark) = match e.look.session_icon() {
            Some(i) => (
                Some(crate::session_icons::session_asset(i)),
                crate::session_icons::protocol_mark(e.kind),
            ),
            None => (None, None),
        };
        focusable(div().id(("host-card", key)))
            .debug_selector(move || format!("host-card-{key}"))
            .w(px(width))
            .h(px(68.0))
            .flex_none()
            .flex()
            .rounded(px(size::R_LG))
            .overflow_hidden()
            .bg(c(if selected {
                color::SELECTED
            } else if light {
                color::RAISED
            } else {
                color::SURFACE
            }))
            // ENV_COLOUR_R1 §6.2: Light cards separate by tone and the e1 shadow, no border at rest (a transparent
            // one keeps the size when selection draws the accent); Dark and HC keep BORDER.
            .border_1()
            .border_color(if selected {
                c(color::ACCENT)
            } else if light {
                gpui::transparent_black()
            } else {
                c(color::BORDER)
            })
            .shadow(theme::elevation(1))
            .cursor_pointer()
            .when(!selected, |d| {
                d.hover(|s| s.bg(c(color::RAISED)).shadow(theme::card_hover()))
            })
            .active(|s| s.bg(c(color::HOVER)))
            .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                ws.selected = Some(entry.id.clone());
                let keyboard = matches!(ev, gpui::ClickEvent::Keyboard(_));
                if keyboard {
                    ws.open_entry(&entry, ev.modifiers().shift, window, cx);
                } else if ev.click_count() == 2 {
                    ws.open_by_double_click(&entry, ev.modifiers().shift, window, cx);
                } else if ev.click_count() < 2 {
                    window.focus(&ws.home_focus, cx);
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, {
                let id = e.id.clone();
                cx.listener(move |ws, ev: &MouseDownEvent, _, cx| {
                    ws.selected = Some(id.clone());
                    ws.open_menu(MenuTarget::Session(id.clone()), ev.position, cx)
                })
            })
            .on_mouse_down(MouseButton::Middle, {
                let id = e.id.clone();
                cx.listener(move |ws, _: &MouseDownEvent, window, cx| {
                    ws.middle_open(&id, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                })
            })
            .tooltip(crate::files_panel::tip(
                tr!(
                    "{label}  ·  double-click or Enter to connect, ⇧ for a new tab",
                    label = e.label()
                ),
                &[],
            ))
            .child(
                div()
                    .w(px(3.0))
                    .h_full()
                    .flex_none()
                    .when_some(edge, |d, col| d.bg(c(col))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl(px(11.0))
                    .pr(px(12.0))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            // Issue #343 (B-S14): a session with its own icon shows it, and keeps its protocol.
                            .when_some(own_icon, |d, glyph| {
                                d.child(icon(glyph, 16.0, color::TEXT_TERTIARY))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c(color::TEXT))
                                    .child(e.name.clone()),
                            )
                            .when_some(own_mark, |d, mark| {
                                d.child(crate::session_icons::protocol_tag(mark))
                            })
                            .when(e.origin == myxterm_sessions::Origin::SshConfig, |d| {
                                d.child(icon("lock", 12.0, color::TEXT_TERTIARY))
                            })
                            .children(env_marker(e.environment.as_deref()))
                            .when(open, |d| d.child(open_mark())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .overflow_hidden()
                            .child(hop_chain_in(
                                &e.label(),
                                e.jump.as_deref(),
                                color::TEXT_SECONDARY,
                            ))
                            .when(show_folder && !e.folder.is_empty(), |d| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_size(px(size::UI_SECONDARY))
                                        .text_color(c(color::TEXT_TERTIARY))
                                        .child(e.folder.join(" / ")),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    fn action_tile(
        id: &'static str,
        icon_name: &'static str,
        title: &'static str,
        sub: String,
        enabled: bool,
    ) -> gpui::Stateful<gpui::Div> {
        // The text column wraps inside the tile and the tile grows (lab finding: text ran past the border).
        focusable(div().id(id))
            .debug_selector(move || id.into())
            .w(px(284.0))
            .max_w_full()
            .min_h(px(72.0))
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .gap_3()
            .rounded(px(6.0))
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::SEPARATOR))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(c(color::RAISED)).border_color(c(color::BORDER)))
            })
            .child(
                icon(
                    icon_name,
                    24.0,
                    if enabled {
                        color::TEXT_SECONDARY
                    } else {
                        color::TEXT_TERTIARY
                    },
                )
                .flex_none(),
            )
            // The text column may shrink below its text's width, so the subtitle wraps inside the tile (it spilled
            // past the right edge at ~700 px, owner report); two lines at most, the rest ends in "…".
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(if enabled {
                                color::TEXT
                            } else {
                                color::TEXT_SECONDARY
                            }))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(c(color::TEXT_TERTIARY))
                            .line_clamp(2)
                            .text_ellipsis()
                            .child(sub),
                    ),
            )
    }

    fn first_run(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .pt(px(72.0))
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(about::NAME),
            )
            .child(div().text_color(c(color::TEXT_SECONDARY)).child(tr!(
                "Your hosts will live here. Nothing leaves this machine."
            )))
            .child(
                // Looks like the box it opens, and is a button: there is one box to type in (UI_SPEC §3).
                focusable(div().id("first-connect"))
                    .debug_selector(|| "first-connect".into())
                    .role(gpui::Role::Button)
                    .aria_label(tr!("Connect to a host"))
                    .mt_6()
                    .w(px(584.0))
                    .max_w_full()
                    .h(px(40.0))
                    .px_4()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded(px(6.0))
                    .bg(c(color::APP))
                    .border_1()
                    .border_color(c(color::CONTROL_BORDER))
                    .cursor_text()
                    .hover(|s| s.border_color(c(color::ACCENT)))
                    .child(icon("bolt", 16.0, color::TEXT_SECONDARY).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(connect_placeholder()),
                    )
                    .child(hint(crate::keybinds::short_caps("a-palette"), "").flex_none())
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.open_palette_with(connect_placeholder(), "", window, cx)
                    })),
            )
            .child(
                div()
                    .mt_4()
                    .w(px(584.0))
                    .max_w_full()
                    .flex()
                    .flex_wrap()
                    .gap_4()
                    .child(
                        Self::action_tile(
                            "first-import",
                            "import",
                            tr!("Import sessions"),
                            tr!("MobaXterm, PuTTY, mRemoteNG, Remmina, Tabby and more").to_owned(),
                            true,
                        )
                        .on_click(cx.listener(
                            |ws, ev: &gpui::ClickEvent, _, cx| {
                                ws.open_menu(MenuTarget::Import, ev.position(), cx)
                            },
                        )),
                    )
                    .child(
                        Self::action_tile(
                            "first-new",
                            "plus",
                            tr!("New SSH host"),
                            tr!("Host, user, key, jump host, folder").to_owned(),
                            true,
                        )
                        .on_click(cx.listener(|ws, _, window, cx| {
                            ws.open_editor(None, Vec::new(), window, cx)
                        })),
                    )
                    .when(!crate::edition::STORE, |d| {
                        d.child(
                            Self::action_tile(
                                "first-local",
                                "terminal",
                                tr!(ctx = "hosts first run tile", "Local terminal"),
                                shell_name(),
                                true,
                            )
                            .on_click(cx.listener(|ws, _, window, cx| ws.open_local(window, cx))),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Group header (DES-007 §5.5): name, count, and a plain-text environment summary ("1 prod · 4 staging"),
    /// most severe first (ENV_COLOUR_R1 §3).
    fn section_header(title: String, lock: bool, entries: &[&Entry]) -> gpui::Div {
        let mix = env_summary(entries.iter().copied());
        let mut d = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_size(px(size::UI_TEXT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(title),
            )
            .when(lock, |d| d.child(icon("lock", 12.0, color::TEXT_TERTIARY)))
            .child(
                div()
                    .text_size(px(size::UI_TEXT))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(entries.len().to_string()),
            );
        // DES-007 R2 S3: a rule fills the row; the summary sits right, at the grid's edge.
        d = d.child(div().flex_1().h(px(1.0)).mx_2().bg(c(color::SEPARATOR)));
        let mut summary = div()
            .flex()
            .items_center()
            .gap_3()
            .text_size(px(size::CAPTION))
            .text_color(c(color::TEXT_TERTIARY));
        for (word, col, n) in mix {
            summary = summary.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(div().size(px(6.0)).rounded(px(1.0)).bg(c(mark_of(col))))
                    .child(format!("{n} {word}")),
            );
        }
        d = d.child(summary);
        d
    }

    fn home(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let f = self.filter.trim().to_string();
        let focused = self.home_focus.is_focused(window);
        let searching = !f.is_empty();
        let total = self.store.as_ref().map_or(0, |s| s.entries().len()) + self.imported.len();
        // The rows come from the cache: nothing here walks, clones or sorts the inventory per frame.
        let order = self.home_order();
        let matched = order.len();
        let list_mode = self.home_list_mode();

        // Cards: group by top-level folder; while searching, one flat result grid with the folder path on each
        // card. The saved sessions arrive sorted by folder, then name.
        let mut groups: Vec<(String, bool, Vec<&Entry>)> = Vec::new();
        let other_hosts = tr!(ctx = "hosts page group", "Other hosts");
        if !list_mode {
            let entries = self.saved_entries();
            let saved: Vec<&Entry> = order
                .saved()
                .iter()
                .map(|&i| &entries[i as usize])
                .collect();
            let imported: Vec<&Entry> = order
                .imported()
                .iter()
                .map(|&i| &self.imported[i as usize])
                .collect();
            if searching {
                let mut all = saved;
                all.extend(imported);
                if !all.is_empty() {
                    groups.push((
                        tr!(ctx = "hosts page group", "Results").to_owned(),
                        false,
                        all,
                    ));
                }
            } else {
                // Favorites first (they also stay in their folder group, like a pinned shortcut).
                let favs: Vec<&Entry> = saved.iter().copied().filter(|e| e.favorite).collect();
                if !favs.is_empty() {
                    groups.push((
                        tr!(ctx = "hosts page group", "Favorites").to_owned(),
                        false,
                        favs,
                    ));
                }
                // Recent (DES-007 §7 #4): the page's own job next to the sidebar's tree.
                let recent: Vec<&Entry> = self
                    .recent
                    .iter()
                    .filter_map(|id| saved.iter().copied().find(|e| &e.id == id))
                    .take(self.home_recent)
                    .collect();
                // With a handful of hosts every card is already on screen: "Recent" would only repeat them.
                if !recent.is_empty() && saved.len() + self.imported.len() > RECENT_SHORTCUT_MIN {
                    groups.push((
                        tr!(ctx = "hosts page group", "Recent").to_owned(),
                        false,
                        recent,
                    ));
                }
                for e in saved {
                    let title = e.folder.first().map_or(other_hosts, |f| f.as_str());
                    // Sorted by folder, so a host almost always joins the group before it; the search through
                    // all groups only runs where a new top-level folder starts.
                    let at = match groups.last() {
                        Some((t, _, _)) if t == title => Some(groups.len() - 1),
                        _ => groups.iter().position(|(t, _, _)| t == title),
                    };
                    match at {
                        Some(i) => groups[i].2.push(e),
                        None => groups.push((title.to_string(), false, vec![e])),
                    }
                }
                // Unfiled hosts after the folders.
                if let Some(i) = groups.iter().position(|(t, _, _)| t == other_hosts) {
                    let g = groups.remove(i);
                    groups.push(g);
                }
                if !imported.is_empty() {
                    groups.push(("~/.ssh/config".into(), true, imported));
                }
            }
        }
        drop(order);

        let mut body = crate::reveal::region(div().id("home-scroll"), &self.home_scroll)
            .track_scroll(&self.home_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .flex()
            .flex_col();
        if total == 0 {
            body = body.child(self.first_run(cx));
        } else if matched == 0 {
            let typed = self.filter.trim();
            let can_connect =
                crate::palette::desktop_entry(typed).is_some() || connect::parse(typed).is_ok();
            body = body.child(
                div()
                    .pt_8()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(icon("search", 32.0, color::TEXT_TERTIARY))
                    .child(
                        div()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(tr!("No hosts match \u{201c}{f}\u{201d}.", f = f)),
                    )
                    .child(if can_connect {
                        // What was typed is an address: this connects, it doesn't only fill the search box.
                        Self::button(
                            "nomatch-connect",
                            "bolt",
                            tr!("Connect to this address"),
                            false,
                        )
                        .on_click(cx.listener(|ws, _, window, cx| {
                            let text = ws.filter.trim().to_string();
                            ws.run_palette_item(
                                PaletteItem::Connect(text),
                                false,
                                false,
                                window,
                                cx,
                            )
                        }))
                    } else {
                        Self::button_kind(
                            "nomatch-connect",
                            "bolt",
                            tr!(
                                "Connect to it with {key}",
                                key = crate::keybinds::how("search-or-connect")
                            ),
                            ButtonKind::Secondary,
                        )
                        // The one box, starting from what was searched (it connects user@host).
                        .on_click(cx.listener(|ws, _, window, cx| {
                            let text = ws.filter.trim().to_string();
                            ws.open_palette_with(connect_placeholder(), &text, window, cx)
                        }))
                    }),
            );
        }
        if list_mode && matched > 0 {
            // Dense, virtualized list (ENGINEERING_RULES §4: virtualize every list; 10k sessions stay smooth).
            let n = matched;
            // R2 #2: capped at 960 px so a wide window doesn't stretch the address column across the screen.
            let list = div()
                .flex_1()
                .min_h_0()
                .w_full()
                .max_w(px(960.0))
                .px_6()
                .pb(px(HOME_SCROLL_END))
                .pt_3()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(28.0))
                        .flex_none()
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_3()
                        .border_b_1()
                        .border_color(c(color::SEPARATOR))
                        .text_size(px(size::UI_SECONDARY))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(div().w(px(size::BAND)).flex_none())
                        .child(
                            div()
                                .w(px(244.0))
                                .flex_none()
                                .child(tr!(ctx = "hosts list column", "Name")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(tr!(ctx = "hosts list column", "Address")),
                        )
                        .child(
                            div()
                                .w(px(200.0))
                                .flex_none()
                                .child(tr!(ctx = "hosts list column", "Folder")),
                        )
                        .child(
                            div()
                                .w(px(84.0))
                                .flex_none()
                                .flex()
                                .justify_end()
                                .child(tr!(ctx = "hosts list column", "Environment")),
                        ),
                )
                .child(crate::page_scroll::tracked_rows(
                    "home-list-bar",
                    div().flex_1().min_h_0().flex().flex_col(),
                    &self.home_list_scroll,
                    gpui::uniform_list(
                        "home-list",
                        n,
                        cx.processor(|ws, range: std::ops::Range<usize>, _window, cx| {
                            ws.home_list_rows(range, cx)
                        }),
                    )
                    .track_scroll(&self.home_list_scroll)
                    .flex_1()
                    .min_h_0(),
                ));
            return self
                .home_frame(list.into_any_element(), total, focused, &f, cx)
                .into_any_element();
        }
        // DES-007 R2 #5: columns resolve to the page edge (gap 12, cards 240-340 px).
        let inner = (self.main_width(window, cx) - 48.0).max(240.0);
        let cols = ((inner + 12.0) / (264.0 + 12.0)).floor().max(1.0);
        let card_w = ((inner - 12.0 * (cols - 1.0)) / cols).clamp(240.0, 340.0);
        let cards: usize = groups.iter().map(|(_, _, g)| g.len()).sum();
        let mut key = 0usize;
        for (title, lock, entries) in groups {
            // Cards are not virtualized: never more than `HOME_CARDS_MAX` of them (the note below says so).
            if key == HOME_CARDS_MAX {
                break;
            }
            let mut grid = div().flex().flex_wrap().gap_3();
            for e in entries.iter().take(HOME_CARDS_MAX - key) {
                grid = grid.child(self.host_card(key, e, searching, card_w, cx));
                key += 1;
            }
            body = body.child(
                div()
                    .pt(px(ROW_H))
                    // A section in a scrolling column never shrinks under its cards (they would overflow it and
                    // the scroll extent would stop short of the last row).
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(Self::section_header(title, lock, &entries))
                    .child(grid),
            );
        }
        if key < cards {
            body = body.child(
                div()
                    .pt(px(ROW_H))
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(tr!(
                        "Showing the first {key} of {cards} cards. Search to narrow them, or see every host in the list.",
                        key = key,
                        cards = cards
                    ))
                    .child(
                        Self::button(
                            "home-cards-more",
                            "list",
                            tr!("Show as list"),
                            false,
                        ).on_click(
                            cx.listener(|ws, _, _, cx| {
                                ws.home_list = Some(true);
                                ws.save_settings();
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }
        // ENV_COLOUR_R1 §5.6, APP_REVIEW_R1 #9: scroll room under the last row, so the status bar never clips it.
        body = body.child(div().h(px(HOME_SCROLL_END)).flex_none());

        self.home_frame(body.into_any_element(), total, focused, &f, cx)
            .into_any_element()
    }

    /// The Hosts tab around its body: title, search, view switch and actions.
    fn home_frame(
        &self,
        body: gpui::AnyElement,
        total: usize,
        focused: bool,
        f: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let searching = !f.is_empty();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c(color::TERMINAL))
            .child(
                div()
                    .min_h(px(56.0))
                    .mt_2()
                    .py_2()
                    .px_6()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_4()
                    .gap_y_2()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .flex_none()
                            .child(
                                div()
                                    .text_size(px(20.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(color::TEXT))
                                    .child(tr!(ctx = "hosts page title", "Hosts")),
                            )
                            .child(
                                div()
                                    .font_family(theme::MONO_FONT)
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(total.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .id("home-search")
                            .tooltip(crate::files_panel::tip(
                                tr!("Search saved sessions by name, address, user, folder or environment"),
                                &[],
                            ))
                            .on_key_down(cx.listener(Self::filter_key))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|ws, _: &MouseDownEvent, window, cx| {
                                    ws.tab_nav = false;
                                    window.focus(&ws.home_focus, cx);
                                    cx.notify();
                                }),
                            )
                            // R3 C6: at most 420 wide; a spacer then pushes the actions flush with the grid. At least
                            // wide enough for the whole placeholder (it was cut to "Search saved sessio").
                            .flex_1()
                            .min_w(px(232.0))
                            .max_w(px(420.0))
                            .h(px(32.0))
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(px(6.0))
                            .bg(c(color::APP))
                            .border_1()
                            .border_color(c(if focused {
                                color::ACCENT
                            } else {
                                color::SEPARATOR_STRONG
                            }))
                            // R3 C5: focused automatically (tab activation) = the 1 px accent border only; the
                            // ring only when the keyboard moved focus here.
                            .when(focused && self.tab_nav, |d| {
                                d.shadow(vec![gpui::BoxShadow {
                                    color: gpui::Hsla {
                                        a: 0.35,
                                        ..c(color::ACCENT)
                                    },
                                    offset: gpui::point(px(0.0), px(0.0)),
                                    blur_radius: px(0.0),
                                    spread_radius: px(2.0),
                                    inset: false,
                                }])
                            })
                            .child(icon("search", 16.0, color::TEXT_TERTIARY))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .child(self.home_filter.clone()),
                            )
                            .when(searching, |d| {
                                d.child(hint(&["↩"], tr!(ctx = "status bar hint", "Connect")))
                            }),
                    )
                    .child(div().flex_1().h(px(1.0)))
                    .child({
                        let list = self.home_list.unwrap_or(total > HOME_CARDS_MAX);
                        let seg = |id: &'static str,
                                   icon_name: &'static str,
                                   on: bool,
                                   value: bool,
                                   cx: &mut Context<Self>| {
                            focusable_flat(div().id(id))
                                .debug_selector(move || id.into())
                                .size(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(size::R_MD))
                                .cursor_pointer()
                                .when(on, |d| d.bg(c(color::RAISED)).shadow(theme::elevation(1)))
                                .when(!on, |d| d.hover(|s| s.bg(c(color::HOVER))))
                                .tooltip(crate::files_panel::tip(
                                    if value {
                                        tr!("List view")
                                    } else {
                                        tr!("Card view")
                                    },
                                    &[],
                                ))
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    ws.home_list = Some(value);
                                    ws.save_settings();
                                    cx.notify();
                                }))
                                .child(icon(
                                    icon_name,
                                    16.0,
                                    if on {
                                        color::ACCENT
                                    } else {
                                        color::TEXT_SECONDARY
                                    },
                                ))
                        };
                        // DES-007 R2 D6: a segmented control, a recessed track with the chosen segment raised.
                        div()
                            .flex()
                            .gap(px(2.0))
                            .p(px(2.0))
                            .rounded(px(size::R_LG))
                            .bg(c(theme::segment_track()))
                            .child(seg("view-cards", "grid", !list, false, cx))
                            .child(seg("view-list", "list", list, true, cx))
                    })
                    .child(
                        Self::button_kind(
                            "home-import",
                            "import",
                            tr!(ctx = "hosts page", "Import"),
                            ButtonKind::Ghost,
                        )
                            .on_click(cx.listener(|ws, ev: &gpui::ClickEvent, _, cx| {
                                let at = ev.position() + gpui::point(px(-120.0), px(18.0));
                                ws.open_menu(MenuTarget::Import, at, cx)
                            })),
                    )
                    // R3 C1: one noun for the object, "session" (the page keeps "Hosts" as a place name).
                    .child(
                        Self::button(
                            "home-new",
                            "plus",
                            tr!(ctx = "hosts page", "New session"),
                            true,
                        ).on_click(
                            cx.listener(|ws, _, window, cx| {
                                ws.open_editor(None, Vec::new(), window, cx)
                            }),
                        ),
                    ),
            )
            .children((!searching).then(|| self.home_workspaces(cx)).flatten())
            .child(body)
            .child(crate::reveal::look(&self.home_watch))
    }

    /// Hosts in list order: saved sessions by folder then name, then ~/.ssh/config, filtered by the search.
    /// Rebuilt only when the store, the imports or the filter changed; a frame reads the stored rows.
    fn home_order(&self) -> std::cell::Ref<'_, crate::host_index::HomeOrder> {
        let key = (
            self.store.as_ref().map_or(0, |s| s.revision()),
            self.tree.imported_gen,
        );
        self.home_order.borrow_mut().refresh(
            key,
            &self.filter,
            self.saved_entries(),
            &self.imported,
        );
        self.home_order.borrow()
    }

    fn home_list_rows(
        &self,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        // Only the rows on screen are cloned.
        let visible: Vec<(usize, Entry)> = {
            use crate::host_index::HomeRow;
            let order = self.home_order();
            let saved = self.saved_entries();
            range
                .filter_map(|i| {
                    let e = match order.row(i)? {
                        HomeRow::Saved(s) => saved.get(s as usize)?,
                        HomeRow::Imported(m) => self.imported.get(m as usize)?,
                    };
                    Some((i, e.clone()))
                })
                .collect()
        };
        visible
            .into_iter()
            .map(|(i, e)| {
                let selected = self.selected.as_deref() == Some(e.id.as_str());
                let open = self.is_open(&e.id);
                let (glyph, mark) = crate::session_icons::row_glyph(&e);
                let (e1, id2, id3) = (e.clone(), e.id.clone(), e.id.clone());
                focusable_flat(div().id(("home-row", i)))
                    .debug_selector(move || format!("home-row-{i}"))
                    .w_full()
                    .h(px(32.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded(px(size::R_MD))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(c(color::SELECTED)))
                    .when(!selected, |d| d.hover(|s| s.bg(c(color::HOVER))))
                    // Same rule as the cards (owner decision D2): click selects, double-click / Enter connects.
                    .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                        ws.selected = Some(e1.id.clone());
                        if matches!(ev, gpui::ClickEvent::Keyboard(_)) {
                            ws.open_entry(&e1, ev.modifiers().shift, window, cx);
                        } else if ev.click_count() == 2 {
                            ws.open_by_double_click(&e1, ev.modifiers().shift, window, cx);
                        } else if ev.click_count() < 2 {
                            window.focus(&ws.home_focus, cx);
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |ws, ev: &MouseDownEvent, _, cx| {
                            ws.selected = Some(id2.clone());
                            ws.open_menu(MenuTarget::Session(id2.clone()), ev.position, cx)
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |ws, _: &MouseDownEvent, window, cx| {
                            ws.middle_open(&id3, window, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        }),
                    )
                    // Always reserve the band slot so rows with and without an environment line up. A solid 3 px
                    // edge for PROD rows only, like the cards (ENV_COLOUR_R1 §3).
                    .child(
                        div()
                            .w(px(size::BAND))
                            .h(px(20.0))
                            .flex_none()
                            .rounded(px(1.0))
                            .when_some(card_edge(e.environment.as_deref()), |d, col| d.bg(c(col))),
                    )
                    .child(
                        div()
                            .w(px(244.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .overflow_hidden()
                            // Every list row has its glyph (R1 §3.3: a column with holes reads as missing data): the
                            // session's own icon, with its protocol kept beside the name (issue #343, B-M1, B-S14).
                            .child(icon(glyph, 16.0, color::TEXT_TERTIARY))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c(color::TEXT))
                                    .child(e.name.clone()),
                            )
                            .when_some(mark, |d, mark| {
                                d.child(crate::session_icons::protocol_tag(mark))
                            })
                            .when(open, |d| d.child(open_mark())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(hop_chain(&e.label(), e.jump.as_deref())),
                    )
                    .child(
                        div()
                            .w(px(200.0))
                            .flex_none()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(if e.origin == myxterm_sessions::Origin::Saved {
                                e.folder.join(" / ")
                            } else {
                                "~/.ssh/config".to_string()
                            }),
                    )
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .children(env_marker(e.environment.as_deref())),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

impl Workspace {
    /// Opens the session editor: `id` = edit that session (an `~/.ssh/config` host opens as a new copy, since
    /// that file is read-only to MyXterm); `None` = new session in `folder`.
    fn open_editor(
        &mut self,
        id: Option<String>,
        folder: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Issue #342 (Fable M-1): only the main window shows the editor, so it is made and given the keyboard there,
        // with the main window's `Window` (the main window comes forward, `raise_main_for_sheet`).
        if self.asked_elsewhere(window) {
            self.in_main(cx, move |ws, window, cx| {
                ws.open_editor(id, folder, window, cx)
            });
            return;
        }
        self.menu = None;
        if !self.may_edit(cx) {
            return;
        }
        let entry = id
            .as_deref()
            .and_then(|id| self.entry_by_id(id))
            .cloned()
            .map(|mut e| {
                if e.origin != myxterm_sessions::Origin::Saved {
                    e.id = String::new();
                }
                e
            });
        if let Some(id) = &id {
            self.sync_looked(myxterm_sync::item::What::Session, id, cx);
        }
        self.edit(entry, folder, window, cx);
    }

    fn may_edit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.store.is_none() {
            self.banner = Some(
                tr!("Saved sessions are unavailable, so sessions can't be created or edited.")
                    .to_owned(),
            );
            cx.notify();
        }
        self.store.is_some()
    }

    /// The editor for a new session with what `entry` (without an id) knows already.
    #[allow(dead_code)] // of the lists of machines
    fn open_prefilled(&mut self, entry: Entry, window: &mut Window, cx: &mut Context<Self>) {
        if self.asked_elsewhere(window) {
            self.in_main(cx, move |ws, window, cx| {
                ws.open_prefilled(entry, window, cx)
            });
            return;
        }
        if self.may_edit(cx) {
            self.edit(Some(entry), Vec::new(), window, cx);
        }
    }

    fn edit(
        &mut self,
        entry: Option<Entry>,
        folder: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folders = self.store.as_ref().map(|s| s.folders()).unwrap_or_default();
        // Saved SSH sessions that can carry an RDP/VNC tunnel (SESS-111).
        let ssh_hosts: Vec<crate::session_editor::TunnelHost> = self
            .store
            .as_ref()
            .map(|s| s.entries())
            .unwrap_or_default()
            .iter()
            .filter(|e| e.kind == Kind::Ssh)
            .map(|e| crate::session_editor::TunnelHost {
                id: e.id.clone(),
                name: e.name.clone(),
                via: myxterm_vnc::records::via_addr(&e.host, e.port.unwrap_or(22)),
                proxied: e.ssh.proxy.is_some() || !e.ssh.proxy_command.is_empty(),
                jump: e.jump.as_deref().is_some_and(|j| !j.trim().is_empty()),
                prod: myxterm_sessions::is_prod_tag(e.environment.as_deref()),
            })
            .collect();
        let log_settings = self.log_settings.clone();
        let vnc_tab_possible = self.vnc_client == crate::app_settings::VncClient::Builtin
            && myxterm_vnc::engine_path().is_some();
        let consent = self.forward_consent.clone();
        let agents_on = self.agents_enabled;
        let update_checks = self.upd.checks_by_itself();
        let team_notes = entry.as_ref().and_then(|e| self.team_notes_text(e));
        let editor = cx.new(|cx| {
            let creds = crate::credentials_view::labels();
            let mut ed = SessionEditor::new(entry.as_ref(), folder, folders, creds, window, cx);
            ed.set_tunnel_hosts(ssh_hosts, cx);
            ed.set_app_log(log_settings);
            ed.set_vnc_tab_possible(vnc_tab_possible);
            ed.set_agent_notes_allowed(cfg!(feature = "agents") && agents_on);
            ed.set_forward_consent(&consent);
            ed.set_update_checks(update_checks);
            if let Some((text, changed)) = team_notes {
                ed.set_team_notes(text, changed);
            }
            if entry.as_ref().is_some_and(|e| e.id.is_empty()) {
                ed.mark_new();
            }
            ed
        });
        let sub = self.hub_subscribe(
            &editor,
            cx,
            |ws, _, ev: &EditorEvent, window, cx| match ev {
                EditorEvent::Cancel => ws.close_editor(window, cx),
                EditorEvent::CredentialsChanged => ws.credentials_changed(cx),
                EditorEvent::Save { entry, connect } => {
                    let entry = (**entry).clone();
                    let Some(store) = ws.store.as_mut() else {
                        return;
                    };
                    let result = if entry.id.is_empty() {
                        store.add(entry.clone())
                    } else {
                        store.update(entry.clone()).map(|_| entry.id.clone())
                    };
                    match result {
                        Ok(id) => {
                            ws.sync_unbind(&id);
                            // Issue #335: network listeners ticked in the editor are allowed on this machine only.
                            if ws.forward_consent.set_session(&id, &entry.ssh.forwards)
                                && let Err(e) = ws.forward_consent.save()
                            {
                                ws.banner = Some(tr!(
                                    "Couldn't record the network forwards on this computer: {e}",
                                    e = e
                                ));
                            }
                            ws.selected = Some(id.clone());
                            if entry.credential.is_some() {
                                // "used by N sessions" on the sign-in cards stays right.
                                ws.credential_usage();
                            }
                            ws.close_editor(window, cx);
                            if *connect && let Some(e) = ws.entry_by_id(&id).cloned() {
                                ws.open_entry(&e, false, window, cx);
                            }
                        }
                        Err(e) => {
                            ws.banner = Some(tr!("Couldn't save the session: {e}", e = e));
                            cx.notify();
                        }
                    }
                }
            },
        );
        self._subs.push(sub);
        self.editor = Some(editor);
        cx.notify();
    }

    fn toggle_favorite(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(store) = self.store.as_mut()
            && let Some(mut e) = store.get(id).cloned()
        {
            e.favorite = !e.favorite;
            if let Err(err) = store.update(e) {
                self.banner = Some(tr!("Couldn't update the session: {err}", err = err));
            }
        }
        cx.notify();
    }

    fn close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = (self.editor.take()).and_then(|e| e.read(cx).notes_of_whom());
        if let Some(id) = read {
            self.teams_notes_seen(&id, cx);
        }
        self.activate(self.active_in(window), window, cx);
    }

    /// The banner (DES-007 §5.10): Info is a quiet neutral bar; Warn ("couldn't…", "can't…", "failed…") is a
    /// tint with a glyph. Both can be dismissed; neither shouts.
    /// `data`: the start-up notice about the app's own files ([`Workspace::data_notice`]), else the banner.
    fn banner_bar(&self, text: String, data: bool, cx: &mut Context<Self>) -> impl IntoElement {
        // Banners are warnings only; confirmations are toasts (typed at the call site, DES-007 R2).
        let warn = true;
        div()
            // The data notice wraps (it names a file to look at); other banners are one line.
            .map(|d| {
                if data {
                    d.min_h(px(30.0)).py_1()
                } else {
                    d.h(px(30.0))
                }
            })
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(size::UI_SECONDARY))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .map(|d| {
                if warn {
                    d.bg(theme::tint(color::WARN)).text_color(c(color::TEXT))
                } else {
                    d.bg(c(color::SURFACE)).text_color(c(color::TEXT_SECONDARY))
                }
            })
            .child(icon(
                if warn { "warning" } else { "info" },
                14.0,
                if warn {
                    color::WARN
                } else {
                    color::TEXT_TERTIARY
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!data, |d| d.overflow_hidden().text_ellipsis())
                    .child(text),
            )
            .child(
                focusable_flat(div().id(if data {
                    "data-notice-close"
                } else {
                    "banner-close"
                }))
                .size(px(22.0))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .tooltip(crate::files_panel::tip(tr!(ctx = "banner", "Dismiss"), &[]))
                .on_click(cx.listener(move |ws, _, window, cx| {
                    if data {
                        ws.data_notice = None;
                    } else {
                        ws.banner = None;
                    }
                    ws.refocus_active(window, cx);
                    cx.notify();
                }))
                .child(icon("close", 12.0, color::TEXT_TERTIARY)),
            )
    }

    /// "MyXterm closed unexpectedly" (REG-015): a quiet bar on the start after a crash, with the report's place and
    /// a button that shows it in the file manager. Nothing is sent anywhere; dismissing it is the end of it.
    fn crash_bar(&self, report: std::path::PathBuf, cx: &mut Context<Self>) -> impl IntoElement {
        let text = crash_text(&report);
        div()
            .min_h(px(30.0))
            .py_1()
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
            .child(icon("info", 14.0, color::TEXT_SECONDARY))
            .child(div().flex_1().min_w_0().child(text))
            .child(
                Self::button_kind("crash-show", "", tr!("Show report"), ButtonKind::Secondary)
                    .h(px(22.0))
                    .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&report))),
            )
            .child(
                focusable_flat(div().id("crash-close"))
                    .size(px(22.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .tooltip(crate::files_panel::tip(tr!(ctx = "banner", "Dismiss"), &[]))
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.crash_notice = None;
                        ws.refocus_active(window, cx);
                        cx.notify();
                    }))
                    .child(icon("close", 12.0, color::TEXT_TERTIARY)),
            )
    }

    /// The app's end-of-run work (BUG-111): one path for every way the app ends, run at most once. Called by
    /// `on_app_quit` (Quit, the drawn close button, "Restart now") and by the window's should-close handler when the
    /// last window closes with its own button, where the workspace is dropped before the app quits and its
    /// `on_app_quit` would never run. Only after the live-session guard let the app end (`request_quit`), so a
    /// staged update never installs or restarts over live sessions.
    fn shutdown(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.shut_down, true) {
            return;
        }
        #[cfg(test)]
        quit_tests::SHUTDOWNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // TERM-101: the key belongs to the other programs again.
        self.drop_release();
        // A kubectl or tailscale that is being asked, with what it started.
        myxterm_local_tool::end_all();
        self.flush_last();
        // From here on another start hears that this one is closing. The endpoint stays until the process ends, so nobody
        // starts beside the update step below (OPEN_IN_RUNNING_464 review R2 M1).
        if let Some((listening, _)) = &self.wsp.handed {
            listening.refuse();
        }
        // F-SEC-3: every session log gets what was received before the quit, its footer, and a flush, before the
        // process ends (bounded: a stalled disk can't hold the quit for more than LOG_FLUSH_AT_QUIT). Before the
        // update swap, which may replace the executable.
        let pending = myxterm_sessionlog::flush_all(LOG_FLUSH_AT_QUIT);
        if pending > 0 {
            eprintln!(
                "myxterm: {pending} session log(s) still writing after {LOG_FLUSH_AT_QUIT:?} at quit; their end may be missing" // l10n: not-ui stderr log
            );
        }
        // S3 connections take the parts of unfinished uploads off the server as they close; without this the process
        // would end under them. One with nothing to clear up is closed at once.
        for tab in &self.tabs {
            if let Tab::Commander(v) = tab {
                let fc = v.read(cx).connection().clone();
                fc.update(cx, |c, _| c.let_go());
            }
        }
        if !myxterm_files::wait_s3_closed(S3_CLOSE_AT_QUIT) {
            eprintln!(
                "myxterm: an S3 server didn't answer within {S3_CLOSE_AT_QUIT:?} at quit; parts of unfinished uploads may remain on it" // l10n: not-ui stderr log
            );
        }
        self.sync_at_quit();
        // The last tabs and the window's place, before the update step: "Restart now" starts the new copy from there,
        // and it reads both.
        self.write_last_session_now(cx);
        if !self.after_restart.is_empty() {
            self.save_settings();
        }
        self.geometry.flush();
        // MCP-001 (step-3d review S9): agent work is cancelled and recorded, the endpoint closes. Before the update
        // step, which may replace the executable.
        #[cfg(feature = "agents")]
        self.agents_quit();
        // A staged update installs now (Unix: renames; Windows: the helper after exit).
        let restart = self.backups.restart.going();
        self.upd.restart_after |= restart;
        let started = self.upd.apply_at_quit();
        // Remote files staged for the clipboard don't outlive the app (RDP_LAND_R1 C-1).
        crate::rdp_files::sweep_staging();
        // Edited copies equal to the server's go; changed ones stay for the next start (SFTP-006, R1 B3).
        self.close_all_edits(cx);
        // A normal end: a crash note left by a panic that was caught after all is withdrawn.
        myxterm_paths::crash::clean_exit();
        // "Restart now" for a setting, unless the update step started the new version already.
        if restart && !started {
            backup_page::start_again();
        } else if !self.after_restart.is_empty() && !started {
            #[cfg(test)]
            quit_tests::RELAUNCHES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            #[cfg(not(test))]
            if let Err(e) = crate::updates::relaunch() {
                eprintln!("myxterm: the restart didn't start a new MyXterm: {e}"); // l10n: not-ui stderr log
            }
        }
    }

    /// Asks before quitting when sessions are live (same guard as closing tabs), or when tunnels, transfers or file
    /// operations are running (BUG-064: they used to stop without a question). True: nothing live, go ahead.
    fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let then = edit_guard::GuardThen::Quit {
            window_close: self.closing_window,
        };
        if self.edits_guard(then, window, cx) {
            return false;
        }
        let all: Vec<usize> = (0..self.tabs.len()).collect();
        if !self.close_asks(&all, cx) && self.quit_work(cx).is_empty() {
            return true;
        }
        let tabs: Vec<usize> = all
            .into_iter()
            .filter(|&i| !matches!(self.tabs[i], Tab::Home))
            .collect();
        // Fable M6: one quit sheet, in the window it was asked in; never a second one elsewhere.
        if self.sheet_taken_elsewhere(window, cx) {
            return false;
        }
        self.claim_sheet(window);
        self.menu = None;
        self.pending_disconnect = false;
        self.pending_pane = None;
        self.pending_quit = true;
        self.pending_close = Some(self.keys_of(&tabs));
        self.close_on_confirm = false;
        window.focus(&self.close_focus, cx);
        cx.notify();
        false
    }

    /// What else stops with the panes the open close sheet is about: transfers and file operations on their
    /// connections, and the Commander tabs over them that stay open.
    fn close_work(&self, tabs: &[usize], cx: &App) -> crate::close_sheet::Sharing {
        let mut w = crate::close_sheet::Sharing::default();
        let mut seen: Vec<gpui::EntityId> = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            if let Tab::NetTools(v) = tab
                && self.pending_pane.is_none()
                && tabs.contains(&i)
            {
                w.transfers += v.read(cx).handing_out(cx);
            }
            let Tab::Terminal(t) = tab else { continue };
            let closing = |p: &&Pane| match &self.pending_pane {
                Some(v) => &p.view == v,
                None => tabs.contains(&i),
            };
            for conn in t
                .panes
                .iter()
                .filter(closing)
                .filter_map(|p| p.conn.as_ref())
            {
                if seen.contains(&conn.entity_id()) {
                    continue;
                }
                seen.push(conn.entity_id());
                w.transfers += conn.read(cx).transfers.active.len();
                w.operations += conn.read(cx).ops_in_flight();
                for (n, other) in self.tabs.iter().enumerate() {
                    if let Tab::Commander(v) = other
                        && !tabs.contains(&n)
                        && v.read(cx).connection() == conn
                    {
                        w.commanders.push(v.read(cx).title());
                    }
                }
            }
        }
        w
    }

    /// What quitting (or restarting for an update) stops besides the tabs' sessions: running tunnels (the Tunnels
    /// tab's and the RDP/VNC "via SSH" ones), and transfers and file operations in flight on any connection.
    pub(super) fn quit_work(&self, cx: &App) -> crate::close_sheet::Sharing {
        let mut w = crate::close_sheet::Sharing {
            tunnels: self
                .tunnels
                .as_ref()
                .map_or(0, |t| t.read(cx).running_count())
                + self
                    .desktops
                    .as_ref()
                    .map_or(0, |d| d.read(cx).tunnel_count()),
            ..Default::default()
        };
        let mut seen: Vec<gpui::EntityId> = Vec::new();
        let conns = self.tabs.iter().flat_map(|t| -> Vec<Entity<FileConn>> {
            match t {
                Tab::Terminal(tt) => tt.panes.iter().filter_map(|p| p.conn.clone()).collect(),
                Tab::Commander(v) => vec![v.read(cx).connection().clone()],
                _ => Vec::new(),
            }
        });
        for conn in conns {
            if seen.contains(&conn.entity_id()) {
                continue;
            }
            seen.push(conn.entity_id());
            let c = conn.read(cx);
            w.transfers += c.transfers.active.len();
            w.operations += c.ops_in_flight();
        }
        w.transfers += (self.nettools_page()).map_or(0, |v| v.read(cx).handing_out(cx));
        // MCP-001 step 3e: quitting cancels every agent request still open; the guard says so.
        #[cfg(feature = "agents")]
        if let Some(h) = self.agents.host.as_ref() {
            (w.agents_waiting, w.agents_running) = h.service.open_requests();
        }
        w
    }

    /// Starts the log of `view` with the app settings and the saved session's own settings over them (the one
    /// resolution path, SESSION_LOGGING_R1 M7); a refusal is a warning banner.
    fn start_pane_log(
        &mut self,
        view: &Entity<TerminalView>,
        session: Option<&str>,
        forced: bool,
        cx: &mut Context<Self>,
    ) {
        let entry = session.and_then(|id| self.entry_by_id(id)).cloned();
        let settings = crate::session_log::effective(
            &self.log_settings,
            entry.as_ref().map(|e| &e.log),
            forced,
        )
        .settings;
        let r = view.update(cx, |v, cx| {
            let names = crate::session_log::names_for(v.identity(), entry.as_ref(), v.title());
            v.start_logging(&settings, names, forced, cx)
        });
        if let Err(e) = r {
            self.banner = Some(e);
            cx.notify();
        }
    }

    /// Pane → Start or stop logging, for the focused pane of the active tab.
    fn toggle_logging(&mut self, s: usize, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) else {
            self.banner = Some(tr!("Open a terminal tab first, then start logging.").to_owned());
            cx.notify();
            return;
        };
        let (view, session) = (t.pane().view.clone(), t.pane().session.clone());
        if view.read(cx).log_state().is_some() {
            if let Err(e) = view.update(cx, |v, cx| v.stop_logging(cx)) {
                self.banner = Some(e);
            } else {
                self.info = Some(tr!("Logging stopped.").to_owned());
            }
            cx.notify();
            return;
        }
        let prod = self.session_is_prod(session.as_deref());
        let forced = crate::session_log::LogPolicy::current().forces(prod);
        self.start_pane_log(&view, session.as_deref(), forced, cx);
    }

    /// Edit → Save output to file… / as HTML…, palette → with colours, visible screen, selection: the focused pane of
    /// the active tab.
    fn save_output(
        &mut self,
        s: usize,
        scope: myxterm_terminal::export::Scope,
        format: myxterm_terminal::export::Format,
        cx: &mut Context<Self>,
    ) {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) else {
            self.banner = Some(tr!("Open a terminal tab first, then save its output.").to_owned());
            cx.notify();
            return;
        };
        let view = t.pane().view.clone();
        let folder = self.log_settings.base_root().ok();
        view.update(cx, |v, cx| v.save_output(scope, format, folder, cx));
    }

    fn tell_log(&mut self, t: crate::session_log::Tell, cx: &mut Context<Self>) {
        match t {
            crate::session_log::Tell::Warn(m) => self.banner = Some(m),
            crate::session_log::Tell::Info(m) => self.info = Some(m),
        }
        cx.notify();
    }

    fn save_settings(&mut self) {
        // Line times (TERM-123) are in the zone of the session logs' time stamps.
        crate::line_times::set_utc(
            self.log_settings.timestamps == crate::app_settings::LogStamps::Utc,
        );
        let s = crate::app_settings::Settings {
            theme: self.theme_choice,
            command_bar_pinned: self.bar_pinned,
            command_bar_labels: self.bar_labels,
            files_auto_open: self.files_auto,
            files_seen: self.files_seen.clone(),
            files_dock_hidden: self.files_hidden,
            sidebar_hidden: !self.sidebar_open,
            sidebar_width: self.sidebar_width.map(|w| w.round() as u16),
            sidebar_right: self.sidebar_right,
            start_workspace: self.wsp.start.clone(),
            history_panel: self.history.on,
            history_panel_height: self.history.height.map(|h| h.round() as u16),
            side_panel: self.history.side.setting().to_owned(),
            monitor_not: self.monitor_not.clone(),
            monitor_prod: self.monitor_prod,
            monitor_bar: self.monitor_bar,
            home_list: self.home_list,
            highlight_output: self.highlight,
            highlight_rich: self.highlight_rich,
            highlight_rules: self.highlight_rules.clone(),
            external_tools: self.external_tools.clone(),
            copy_on_select: self.copy_on_select,
            text_pointer: self.text_pointer,
            long_lines: self.long_lines,
            mouse_paste: self.mouse_paste,
            command_suggestions: self.suggestions,
            prod_right_paste: self.prod_right_paste,
            ctrl_page_switches_tabs: self.ctrl_page_tabs,
            alt_digits_switch_tabs: self.alt_digit_tabs,
            confirm_close_live: self.confirm_close,
            click_goes_to_tab: self.click_goes_to_tab,
            ctrl_c_copies: self.ctrl_c_copies,
            ctrl_v_pastes: self.ctrl_v_pastes,
            recent: self.recent.clone(),
            home_recent: self.home_recent,
            logging: self.log_settings.clone(),
            collapsed_folders: self.tree.collapsed_for_settings(),
            saved_searches: self.saved_searches.clone(),
            prod_clusters: self.prod_clusters.clone(),
            lock_arrangement: self.tree.locked,
            show_ssh_config: self.tree.show_ssh_config,
            rdp_client: self.rdp_client,
            vnc_client: self.vnc_client,
            rdp_clipboard: self.rdp_clipboard,
            rdp_win_key: self.rdp_win_key,
            rdp_sharp: self.rdp_sharp,
            restore_last_session: self.restore_last,
            option_as_meta: self.option_as_meta,
            connect_restored: self.connect_restored,
            tab_history: self.tab_history,
            drop_terminal: self.drop.on,
            drop_terminal_key: self.drop.key.clone(),
            drop_terminal_width: self.drop.width,
            drop_terminal_height: self.drop.height,
            bell: self.bell,
            alert_mark: self.alert_mark,
            alert_after: self.alert_after,
            alert_notify: self.alert_notify,
            open_many_cold: self.open_many_cold,
            prod_socks_proxy: self.prod_socks_proxy,
            auto_reconnect: self.auto_reconnect,
            ask_quick_user: self.ask_quick_user,
            always_type_fingerprint: self.always_type_fingerprint,
            offline: self.offline,
            terminal_font: self.term_look.font.clone(),
            terminal_font_size: self.term_look.size,
            terminal_scheme: self.term_look.scheme,
            files_edit_with: crate::edit_copy::edit_with(),
            files_edit_rules: crate::edit_copy::edit_rule_lines(),
            download_folder: crate::downloads::folder(),
            download_ask: crate::downloads::ask(),
            download_keep_dates: crate::downloads::keep_dates(),
            files_one_stream: crate::downloads::one_stream(),
            terminal_colors: self
                .term_look
                .colors
                .map(|c| c.to_words())
                .unwrap_or_default(),
            terminal_env_tint: self.term_look.tint,
            terminal_image: self.term_look.picture.file.clone(),
            terminal_image_fit: self.term_look.picture.fit,
            terminal_image_strength: self.term_look.picture.strength,
            plus_opens: self.plus_opens,
            plus_session: self.plus_session.clone(),
            vnc_viewer: crate::remote_desktop::vnc_viewer(),
            tab_width: self.tab_width,
            tab_title: self.title_from,
            elevated_note_shown: self.elevated_note_shown,
            edition_note_shown: self.edition_note_shown,
            agents_enabled: self.agents_enabled,
            ui_scale: self.ui_scale,
            ui_language: self.ui_language.clone(),
            language_note_shown: self.language_note_shown,
            after_restart: self.after_restart.into(),
        };
        if let Err(e) = crate::app_settings::save(&s) {
            self.banner = Some(tr!("Couldn't save preferences: {e}", e = e));
        }
    }

    /// Why a command can't run right now (greyed in the menus with this as the tooltip), or `None`.
    fn command_blocked(&self, s: usize, id: &str, cx: &App) -> Option<&'static str> {
        let term = match self.tabs.get(self.active_of(s)) {
            Some(Tab::Terminal(t)) => Some(t),
            _ => None,
        };
        match id {
            "a-reconnect"
                if term
                    .is_none_or(|t| !t.panes.iter().any(|p| p.view.read(cx).link().is_down())) =>
            {
                Some(crate::tab_menu::nothing_dropped())
            }
            "a-split-r" | "a-split-d" | "a-find" | "a-clear" | "a-zoom-in" | "a-zoom-out"
            | "a-zoom-0" | "a-log" | "a-notes"
                if term.is_none() =>
            {
                if matches!(self.tabs.get(self.active_of(s)), Some(Tab::Cold(_))) {
                    Some(tr!("This tab is not connected"))
                } else {
                    Some(tr!("Needs a terminal tab"))
                }
            }
            "a-connect-cold" if self.cold_summary(cx).eligible.is_empty() => {
                Some(tr!("No tab waiting to connect can connect in bulk"))
            }
            "a-save-template" if self.snapshot(false, cx).tabs.is_empty() => {
                Some(tr!("No session tabs to save"))
            }
            "a-quiet" | "a-quiet-stop" => {
                let Some(v) = term.map(|t| t.pane().view.read(cx)) else {
                    return Some(tr!("Needs a terminal tab"));
                };
                match (id == "a-quiet", v.quiet_watch()) {
                    (true, true) => Some(tr!("Already on in this pane")),
                    (false, false) => Some(tr!("Not on in this pane")),
                    (true, false) if v.exited() => Some(tr!("This tab is not connected")),
                    _ => None,
                }
            }
            "a-long-lines" | "a-scroll-left" | "a-scroll-right" | "a-lock-title" | "a-watch"
            | "a-copy-mode" | "a-pick-text"
                if term.is_none() =>
            {
                Some(tr!("Needs a terminal tab"))
            }
            "a-scroll-left" | "a-scroll-right"
                if term.is_some_and(|t| !t.pane().view.read(cx).long_lines()) =>
            {
                Some(tr!("Not on in this pane"))
            }
            "a-xquartz" if !crate::platform::IS_MAC => Some(tr!("XQuartz is for macOS")),
            "a-xquartz" if term.is_none() => Some(tr!("Needs a terminal tab")),
            "a-layout" | "a-size-eq" | "a-next" | "a-prev" | "a-multi"
                if term.is_none_or(|t| t.panes.len() < 2) =>
            {
                Some(tr!("Needs a split terminal tab (two panes or more)"))
            }
            "a-open-split" | "a-open-shared" if self.tree.sel.len() < 2 => {
                Some(tr!("Select two or more sessions in the tree first"))
            }
            "a-mi-not-now" if term.is_none_or(|t| t.broadcast != Broadcast::Ready) => {
                Some(tr!("Multi-input isn't ready in this tab"))
            }
            "a-mi-include" | "a-mi-exclude"
                if term.is_none_or(|t| t.broadcast != Broadcast::On) =>
            {
                Some(tr!("Multi-input is off in this tab"))
            }
            "a-mi-include" if term.is_some_and(|t| t.pane().member.is_in()) => {
                Some(tr!("This pane is already in the multi-input group"))
            }
            "a-mi-exclude" if term.is_some_and(|t| !t.pane().member.is_in()) => {
                Some(tr!("This pane is not in the multi-input group"))
            }
            "a-edit" | "a-dup" | "a-actions"
                if self.selected.as_deref().is_none_or(|s| s == "local") =>
            {
                Some(tr!("Select a saved session first"))
            }
            // APP_REVIEW_R1 #11: Files needs a focused SSH pane; an open panel can still be closed.
            "a-files" if self.focused_ssh_target(s, cx).is_none() && !self.dock_visible(s, cx) => {
                Some(command_bar::files_needs_ssh())
            }
            "a-term-scheme" => term_settings::scheme_locked(),
            // Issue #342 step 2b.
            "a-tab-new-window" => self.new_window_blocked(self.active_of(s)),
            "a-drop-terminal" => (!self.drop_on()).then(drop_terminal::off_text),
            "a-tab-main-window" if s == MAIN_STRIP => Some(tab_window::in_main_already()),
            "a-tab-main-window" => self.window_move_blocked(self.active_of(s)),
            _ => None,
        }
    }

    /// The check marks of the macOS menu bar follow the window in front.
    fn sync_menu_checks(&self, s: usize, window: &Window, cx: &mut Context<Self>) {
        if !(crate::platform::IS_MAC || cfg!(test)) || !window.is_window_active() {
            return;
        }
        let on: Vec<&'static str> = (CHECKED_COMMANDS.iter().copied())
            .filter(|id| self.command_checked(s, id, cx))
            .collect();
        if cx
            .try_global::<crate::MenuChecks>()
            .is_none_or(|c| c.0 != on)
        {
            cx.defer(move |cx| crate::set_menu_checks(on, cx));
        }
    }

    /// Check mark for toggle commands in the menus.
    fn command_checked(&self, s: usize, id: &str, cx: &App) -> bool {
        use crate::app_settings::ThemeChoice as T;
        match id {
            "a-sidebar" => self.sidebar_open,
            "a-files" => self.dock_visible(s, cx),
            "a-files-auto" => self.files_auto,
            "a-history-panel" => self.history.on && self.sidebar_open,
            "a-monitor-panel" => self.side_shown(sidebar_history::Side::Monitor),
            "a-snippets-panel" => self.side_shown(sidebar_history::Side::Snippets),
            "a-line-times" => matches!(self.tabs.get(self.active_of(s)),
                Some(Tab::Terminal(t)) if t.pane().view.read(cx).line_times()),
            "a-watch" => matches!(self.tabs.get(self.active_of(s)),
                Some(Tab::Terminal(t)) if t.pane().view.read(cx).watch_only()),
            "a-copy-mode" => matches!(self.tabs.get(self.active_of(s)),
                Some(Tab::Terminal(t)) if t.pane().view.read(cx).copy_mode()),
            "a-lock-title" => (self.tabs.get(self.active_of(s)))
                .is_some_and(|t| self.tab_names.contains_key(&t.key())),
            "a-long-lines" => matches!(self.tabs.get(self.active_of(s)),
                Some(Tab::Terminal(t)) if t.pane().view.read(cx).long_lines()),
            "a-bar-pin" => self.bar_pinned,
            "a-bar-labels" => self.bar_labels,
            "a-drop-terminal" => self.drop_shown(),
            "a-multi" => {
                matches!(self.tabs.get(self.active_of(s)), Some(Tab::Terminal(t)) if t.broadcast == Broadcast::On)
            }
            "a-log" => matches!(self.tabs.get(self.active_of(s)),
                Some(Tab::Terminal(t)) if t.pane().view.read(cx).log_state().is_some()),
            "a-theme-system" => self.theme_choice == T::System,
            "a-theme-dark" => self.theme_choice == T::Dark,
            "a-theme-light" => self.theme_choice == T::Light,
            "a-theme-hc" => self.theme_choice == T::HighContrast,
            _ => false,
        }
    }

    /// The pane with view entity `id` in any tab.
    fn pane_view(&self, id: gpui::EntityId) -> Option<Entity<TerminalView>> {
        self.tabs.iter().find_map(|t| match t {
            Tab::Terminal(t) => t
                .panes
                .iter()
                .find(|p| p.view.entity_id() == id)
                .map(|p| p.view.clone()),
            _ => None,
        })
    }

    /// Opens pane `pane`'s menu (issue #391). Like the tab menu it owns the keyboard (Fable M1): nothing typed
    /// while it is open reaches the session. `keyboard` (the Menu key): the first row has the cursor.
    fn open_pane_menu(
        &mut self,
        pane: gpui::EntityId,
        at: gpui::Point<gpui::Pixels>,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pane_view(pane).is_none() {
            return;
        }
        self.menu_return = window.focused(cx).filter(|h| *h != self.menu_focus);
        self.menu_password = None;
        self.pane_menu_on = self.pane_menu_enabled(pane, cx);
        self.menu_cursor = keyboard.then(|| self.pane_menu_on.iter().position(|e| *e).unwrap_or(0));
        // Issue #342 (Fable M6): the menu is drawn in the pane's window; one open elsewhere goes.
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        self.menu = Some(ContextMenu {
            target: MenuTarget::Pane(pane),
            at,
            armed: None,
            win,
        });
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }

    /// The Files list's right-click menu (usability review 2026-12-25).
    fn open_files_menu(
        &mut self,
        panel: &Entity<FilesPanel>,
        at: gpui::Point<gpui::Pixels>,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu_return = window.focused(cx).filter(|h| *h != self.menu_focus);
        self.menu_password = None;
        self.menu_cursor = None;
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        let on = panel.read(cx).menu_for();
        self.menu = Some(ContextMenu {
            target: MenuTarget::Files(panel.downgrade(), on),
            at,
            armed: None,
            win,
        });
        if keyboard {
            self.step_files_menu(1, cx);
        }
        window.focus(&self.menu_focus, cx);
        cx.notify();
    }

    /// The open Files menu: its panel, what it is about, and its rows.
    fn files_menu(
        &self,
        cx: &App,
    ) -> Option<(
        Entity<FilesPanel>,
        crate::files_menu::MenuFor,
        Vec<crate::files_menu::FileRow>,
    )> {
        let MenuTarget::Files(panel, on) = &self.menu.as_ref()?.target else {
            return None;
        };
        let panel = panel.upgrade()?;
        let rows = panel.read(cx).menu_rows(cx);
        Some((panel, on.clone(), rows))
    }

    /// Moves the Files menu's keyboard row to the next one that does something, wrapping.
    pub(super) fn step_files_menu(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some((_, _, rows)) = self.files_menu(cx) else {
            return;
        };
        let n = rows.len() as isize;
        let mut i = match self.menu_cursor {
            Some(c) => c as isize,
            None if delta >= 0 => -1,
            None => n,
        };
        for _ in 0..n {
            i = (i + delta.signum()).rem_euclid(n);
            if rows[i as usize].blocked.is_none() {
                self.menu_cursor = Some(i as usize);
                break;
            }
        }
        cx.notify();
    }

    fn files_menu_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "escape" => self.dismiss_tab_menu(window, cx),
            "up" => self.step_files_menu(-1, cx),
            "down" => self.step_files_menu(1, cx),
            "home" | "end" => {
                self.menu_cursor = None;
                let forward = ev.keystroke.key == "home";
                self.step_files_menu(if forward { 1 } else { -1 }, cx)
            }
            "enter" | "space" => {
                let act = self.menu_cursor.and_then(|c| {
                    let (_, _, rows) = self.files_menu(cx)?;
                    rows.get(c).filter(|r| r.blocked.is_none()).map(|r| r.act)
                });
                if let Some(act) = act {
                    self.run_files_menu(act, window, cx);
                }
            }
            _ => {}
        }
        cx.stop_propagation();
    }

    /// Closes the menu, gives the keyboard back to the list, then runs the row there.
    fn run_files_menu(
        &mut self,
        act: crate::files_menu::FileAct,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.files_menu(cx);
        self.dismiss_tab_menu(window, cx);
        if let Some((panel, on, _)) = open {
            panel.update(cx, |p, cx| p.run_menu(&on, act, window, cx));
        }
    }

    /// Which rows of a pane's menu do something: Copy needs a selection, Move pane to new tab a split; separators
    /// never.
    fn pane_menu_enabled(&self, pane: gpui::EntityId, cx: &App) -> [bool; PANE_MENU.len()] {
        let selected = self
            .pane_view(pane)
            .is_some_and(|v| v.read(cx).has_selection());
        let split = self.tabs.iter().any(|t| {
            matches!(t, Tab::Terminal(t) if t.panes.len() > 1
                && t.panes.iter().any(|p| p.view.entity_id() == pane))
        });
        PANE_MENU.map(|row| match row {
            None => false,
            Some(("a-copy", _)) => selected,
            Some(("a-pane-to-tab", _)) => split,
            Some(("a-term-scheme", _)) => term_settings::scheme_locked().is_none(),
            Some(_) => true,
        })
    }

    /// Moves the pane menu's keyboard row to the next enabled one, wrapping.
    pub(super) fn step_pane_menu(&mut self, delta: isize, cx: &mut Context<Self>) {
        let on = self.pane_menu_on;
        let n = on.len() as isize;
        let mut i = match self.menu_cursor {
            Some(c) => c as isize,
            None if delta >= 0 => -1,
            None => n,
        };
        for _ in 0..n {
            i = (i + delta.signum()).rem_euclid(n);
            if on[i as usize] {
                self.menu_cursor = Some(i as usize);
                break;
            }
        }
        cx.notify();
    }

    /// Keys while a pane's menu is open: arrows walk the rows, Enter/Space runs one, Escape closes; every key stops
    /// here.
    fn pane_menu_key(
        &mut self,
        pane: gpui::EntityId,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev.keystroke.key.as_str() {
            "escape" => self.dismiss_tab_menu(window, cx),
            "up" => self.step_pane_menu(-1, cx),
            "down" => self.step_pane_menu(1, cx),
            "home" => {
                self.menu_cursor = None;
                self.step_pane_menu(1, cx)
            }
            "end" => {
                self.menu_cursor = None;
                self.step_pane_menu(-1, cx)
            }
            "enter" | "space" => {
                let row = self
                    .menu_cursor
                    .filter(|c| self.pane_menu_on.get(*c) == Some(&true))
                    .and_then(|c| PANE_MENU[c]);
                let action = row.and_then(|(id, _)| {
                    crate::palette::commands()
                        .into_iter()
                        .find(|c| c.id == id)
                        .map(|c| c.action)
                });
                if let Some(action) = action {
                    self.run_pane_menu(pane, action(), window, cx);
                }
            }
            _ => {}
        }
        cx.stop_propagation();
    }

    /// Runs a row of a pane's right-click menu on that pane (issue #391): the pane takes focus, then the row's
    /// command goes to it the same way as its shortcut. A pane closed meanwhile gets nothing (the focus goes back
    /// where it was).
    fn run_pane_menu(
        &mut self,
        pane: gpui::EntityId,
        action: Box<dyn gpui::Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.menu_cursor = None;
        let Some(view) = self.pane_view(pane) else {
            self.dismiss_tab_menu(window, cx);
            return;
        };
        self.menu_return = None;
        window.focus(&view.focus_handle(cx), cx);
        self.follow_pane_focus(&view, window, cx);
        // These two act on the clicked pane by name, never on whichever pane has the focus (ALT_KEYS_463_R1 2).
        if action.partial_eq(&CloseTab) {
            self.request_close_pane(view, window, cx);
        } else if action.partial_eq(&MovePaneToTab) {
            self.move_pane_out(&view, window, cx);
        } else {
            window.dispatch_action(action, cx);
        }
        cx.notify();
    }

    fn open_menu(
        &mut self,
        target: MenuTarget,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.menu_password = match &target {
            MenuTarget::Session(id) => self.session_password(id).map(|_| id.clone()),
            _ => None,
        };
        // The sidebar's and command bar's menus: the main window's.
        // The sidebar's menu is the main window's (Fable M-2: one slot).
        self.drop_floating_elsewhere(strips::WinId::MAIN, cx);
        self.menu = Some(ContextMenu {
            target,
            at,
            armed: None,
            win: strips::WinId::MAIN,
        });
        cx.notify();
    }

    /// The stored login password saved session `id` signs in with: (credential id, label). Reads the credential
    /// index only (no secret, no keychain).
    pub(super) fn session_password(&self, id: &str) -> Option<(String, String)> {
        let e = self
            .entry_by_id(id)
            .filter(|e| e.origin == myxterm_sessions::Origin::Saved)?;
        let cred = e.credential.clone()?;
        let label = crate::password_change::stored_password(&cred)?;
        Some((cred, label))
    }

    /// "Change saved password…" for saved session `id`: the editor's two masked fields in a small sheet, for the
    /// session's own credential (the same id, so every session using it gets the new password).
    pub(super) fn open_password_sheet(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Issue #342 (Fable M-1): a main-window sheet, made and focused with the main window's `Window`.
        if self.asked_elsewhere(window) {
            let id = id.to_owned();
            self.in_main(cx, move |ws, window, cx| {
                ws.open_password_sheet(&id, window, cx)
            });
            return;
        }
        self.menu = None;
        let Some((cred, label)) = self.session_password(id) else {
            self.banner = Some(
                tr!(
                    "This session has no saved password to change (or it lives in a password manager)."
                )
                .to_owned(),
            );
            cx.notify();
            return;
        };
        let name = self
            .entry_by_id(id)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        let shared = self.credential_usage().get(&cred).copied().unwrap_or(0);
        let ret = window.focused(cx).filter(|h| *h != self.menu_focus);
        let sheet = cx.new(|cx| {
            crate::password_change::PasswordSheet::new(cred, label, name, shared, window, cx)
        });
        let sub = self.hub_subscribe(
            &sheet,
            cx,
            |ws, _, ev: &crate::password_change::SheetEvent, window, cx| {
                if let crate::password_change::SheetEvent::Saved { info } = ev {
                    ws.info = Some(info.clone());
                    // The Credentials tab (REJECTED plate) and the pickers re-read the index.
                    ws.credentials_changed(cx);
                }
                if let Some((_, ret)) = ws.pw_sheet.take() {
                    match ret {
                        Some(f) => window.focus(&f, cx),
                        None => ws.refocus_active(window, cx),
                    }
                }
                cx.notify();
            },
        );
        self._subs.push(sub);
        self.pw_sheet = Some((sheet, ret));
        cx.notify();
    }

    /// TERM-125: where pane `view`'s commands are filed: the saved session (id, name, PROD) or the pane itself.
    fn history_source(
        &self,
        view: &Entity<TerminalView>,
        cx: &App,
    ) -> (std::sync::Arc<str>, std::sync::Arc<str>, bool) {
        let entry = self
            .tabs
            .iter()
            .filter_map(|t| match t {
                Tab::Terminal(t) => t.panes.iter().find(|p| &p.view == view),
                _ => None,
            })
            .next()
            .and_then(|p| p.session.as_deref())
            .and_then(|id| self.entry_by_id(id));
        // What was typed in a container is not the host's own history.
        let inside = view.read(cx).identity().container();
        match entry {
            Some(e) => (
                match inside {
                    Some(p) => format!("{}+{}", e.id, p.short_id()).into(),
                    None => e.id.as_str().into(),
                },
                match inside {
                    Some(p) => format!("{} \u{203a} {}", e.name, p.name).into(),
                    None => e.name.as_str().into(),
                },
                view.read(cx).link().prod() || self.session_is_prod(Some(&e.id)),
            ),
            None => (
                format!("pane-{}", view.entity_id()).into(),
                view.read(cx).title().into(),
                view.read(cx).link().prod(),
            ),
        }
    }

    /// TERM-125: the Command history sheet for the terminal that has the keyboard (the focused pane of the active
    /// terminal tab). A command goes back to that pane only.
    fn open_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.palette = None;
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_in(window)) else {
            self.banner = Some(
                tr!("Command history opens on a terminal tab: switch to one first.").to_owned(),
            );
            cx.notify();
            return;
        };
        let Some(view) = t.panes.get(t.focused).map(|p| p.view.clone()) else {
            return;
        };
        let (source, _, prod) = self.history_source(&view, cx);
        let ret = window.focused(cx).filter(|h| *h != self.menu_focus);
        // Issue #342 (Fable M-1): drawn, and given the keyboard, in the window it was asked in; its close puts the
        // keyboard back there (its events are handled in that window, `window_for`).
        self.history_win = self.strips[self.strip_in(window)].win;
        let target = view.downgrade();
        let sheet =
            cx.new(|cx| crate::cmd_history::HistorySheet::new(target, source, prod, window, cx));
        let sub = self.hub_subscribe(
            &sheet,
            cx,
            |ws, _, ev: &crate::cmd_history::SheetEvent, window, cx| {
                let crate::cmd_history::SheetEvent::Closed { note } = ev;
                if let Some(n) = note {
                    ws.info = Some(n.clone());
                }
                if let Some((_, ret)) = ws.history_sheet.take() {
                    match ret {
                        Some(f) => window.focus(&f, cx),
                        None => ws.refocus_active(window, cx),
                    }
                }
                cx.notify();
            },
        );
        self._subs.push(sub);
        self.history_sheet = Some((sheet, ret));
        cx.notify();
    }

    /// One menu row (DES-007 §5.8, R3 M1): a 16 px icon column that is always reserved (empty unless the icon
    /// distinguishes, or holds the check of a toggle), the label, then the shortcut as quiet text at the right
    /// (`menu_shortcut`, appended by the caller). Danger rows in `PROD_TEXT`.
    fn menu_item(
        id: &'static str,
        icon_name: &'static str,
        label: String,
        danger: bool,
    ) -> gpui::Stateful<gpui::Div> {
        let icon_col = if icon_name == "check" {
            color::ACCENT
        } else if danger {
            color::PROD_TEXT
        } else {
            color::TEXT_TERTIARY
        };
        focusable_flat(div().id(id))
            .debug_selector(move || format!("menu-row-{id}"))
            .h(px(28.0))
            .px_2()
            .mx_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .text_size(px(size::UI_TEXT))
            .text_color(c(if danger {
                color::PROD_TEXT
            } else {
                color::TEXT
            }))
            .hover(|s| s.bg(c(color::HOVER)))
            .child(div().w(px(16.0)).flex_none().flex().justify_center().when(
                !icon_name.is_empty(),
                |d| {
                    d.child(icon(
                        icon_name,
                        if icon_name == "check" { 14.0 } else { 16.0 },
                        icon_col,
                    ))
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
    }

    fn context_menu(&self, s: usize, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.menu.as_ref()?;
        // Drawn only by the window it was opened in (Fable M6).
        if self.strips.get(s).map(|x| x.win) != Some(m.win) {
            return None;
        }
        // The tab and strip menus own the keyboard (TAB_MENU_R1 M3); the others keep their row-focus model.
        let owns_keys = matches!(
            m.target,
            MenuTarget::Tab(_)
                | MenuTarget::Strip
                | MenuTarget::Plus(_)
                | MenuTarget::Pane(_)
                | MenuTarget::Files(..)
        );
        let files_menu = matches!(m.target, MenuTarget::Files(..));
        let pane_menu = match m.target {
            MenuTarget::Pane(p) => Some(p),
            _ => None,
        };
        // DES-007 §5.8 / R3 M1: as wide as its rows, from 200 px. The upper limit holds the longest translated label
        // with its shortcut (45 characters in French): 320 px cut German and Russian rows.
        let mut items = div()
            .min_w(px(200.0))
            .max_w(px(480.0))
            .p_1()
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .rounded(px(size::R_LG))
            .shadow(theme::elevation(2))
            .flex()
            .flex_col()
            // Clicks on the menu must never reach the card or row underneath (it would connect).
            .occlude()
            .when(owns_keys, |d| {
                // Key bindings run before key listeners: Tab and Shift+F10 must not move focus out of the open
                // menu or open another one. Tab walks the rows, like the arrows.
                d.track_focus(&self.menu_focus)
                    .on_action(
                        cx.listener(|ws, _: &FocusNextControl, _, cx| ws.step_menu_cursor(1, cx)),
                    )
                    .on_action(
                        cx.listener(|ws, _: &FocusPrevControl, _, cx| ws.step_menu_cursor(-1, cx)),
                    )
                    .on_action(cx.listener(|_, _: &SessionActions, _, _| {}))
            })
            .on_mouse_down_out(cx.listener(move |ws, _, window, cx| {
                if owns_keys {
                    // Focus goes back first; the click's own target then takes it if it is focusable.
                    return ws.dismiss_tab_menu(window, cx);
                }
                ws.menu = None;
                cx.notify();
            }))
            .on_key_up(cx.listener(move |ws, _: &gpui::KeyUpEvent, _, _| {
                if owns_keys {
                    ws.tab_menu_key_up();
                }
            }))
            .on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                if let Some(pane) = pane_menu {
                    return ws.pane_menu_key(pane, ev, window, cx);
                }
                if files_menu {
                    return ws.files_menu_key(ev, window, cx);
                }
                if owns_keys {
                    return ws.tab_menu_key(ev, window, cx);
                }
                match ev.keystroke.key.as_str() {
                    "down" => window.focus_next(cx),
                    "up" => window.focus_prev(cx),
                    "escape" => {
                        ws.menu = None;
                        ws.bar_peek = false;
                        ws.refocus_active(window, cx);
                        cx.notify();
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }));
        let sep = menu_line;
        match &m.target {
            MenuTarget::Session(id) => {
                let e = self.entry_by_id(id)?.clone();
                let read_only = e.origin != myxterm_sessions::Origin::Saved;
                let (e1, e2, e3) = (e.clone(), e.clone(), e.clone());
                // SESS-102: right-click inside a multi-selection offers the whole selection first.
                if let Some(n) = self.selection_size_with(id) {
                    items = items
                        .child(
                            sidebar_tree::with_access_key(
                                Self::menu_item(
                                    "m-open-sel",
                                    "",
                                    trn!(
                                        n = n,
                                        one = "Open {n} selected",
                                        other = "Open {n} selected"
                                    ),
                                    false,
                                ),
                                "o",
                            )
                            .on_click(cx.listener(
                                move |ws, _, window, cx| {
                                    ws.menu = None;
                                    ws.open_tree_selection(window, cx);
                                },
                            )),
                        )
                        // #342 item 3 (MULTI_HOST_SPLIT.md §3a): the selection as one split tab.
                        .child(
                            sidebar_tree::with_access_key(
                                Self::menu_item(
                                    "m-open-split",
                                    "",
                                    trn!(
                                        n = n,
                                        one = "Open {n} in split",
                                        other = "Open {n} in split"
                                    ),
                                    false,
                                ),
                                "l",
                            )
                            .on_click(cx.listener(
                                move |ws, _, window, cx| {
                                    ws.menu = None;
                                    ws.open_tree_selection_split(false, window, cx);
                                },
                            )),
                        )
                        .child(
                            sidebar_tree::with_access_key(
                                Self::menu_item(
                                    "m-open-shared",
                                    "",
                                    trn!(
                                        n = n,
                                        one = "Open {n} with shared input",
                                        other = "Open {n} with shared input"
                                    ),
                                    false,
                                ),
                                "h",
                            )
                            .on_click(cx.listener(
                                move |ws, _, window, cx| {
                                    ws.menu = None;
                                    ws.open_tree_selection_split(true, window, cx);
                                },
                            )),
                        )
                        .child(sep());
                }
                let web = e.kind == Kind::Web;
                // One tab per session: "Connect in a new tab" isn't offered.
                let one_tab = web || e.kind.files_only();
                items = items
                    .child(
                        sidebar_tree::with_access_key(
                            Self::menu_item(
                                "m-connect",
                                "",
                                if web {
                                    tr!(ctx = "session menu", "Open in a tab").into()
                                } else {
                                    tr!(ctx = "session menu", "Connect").into()
                                },
                                false,
                            ),
                            "c",
                        )
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.menu = None;
                            ws.open_entry(&e1, false, window, cx);
                        })),
                    )
                    // A web session has no tab: "Connect in a new tab" isn't offered (review M10).
                    .when(!one_tab, |d| {
                        d.child(
                            sidebar_tree::with_access_key(
                                Self::menu_item(
                                    "m-new-tab",
                                    "",
                                    tr!("Connect in a new tab").into(),
                                    false,
                                ),
                                "t",
                            )
                            .on_click(cx.listener(
                                move |ws, _, window, cx| {
                                    ws.menu = None;
                                    ws.open_entry(&e2, true, window, cx);
                                },
                            )),
                        )
                    })
                    .child(sep())
                    .child(
                        sidebar_tree::with_access_key(
                            Self::menu_item(
                                "m-edit",
                                "",
                                if read_only {
                                    tr!("Copy to saved sessions…").into()
                                } else {
                                    tr!(ctx = "session menu", "Edit…").into()
                                },
                                false,
                            ),
                            "e",
                        )
                        .on_click({
                            let id = id.clone();
                            cx.listener(move |ws, _, window, cx| {
                                ws.open_editor(Some(id.clone()), Vec::new(), window, cx)
                            })
                        }),
                    );
                if !matches!(e.kind, Kind::Local | Kind::Serial) {
                    let (id, n) = (id.clone(), self.selection_size_with(id));
                    let label = match n {
                        Some(_) => tr!(ctx = "session menu", "Check selected hosts"),
                        None => tr!(ctx = "session menu", "Check whether it answers"),
                    };
                    items = items.child(
                        sidebar_tree::with_access_key(
                            Self::menu_item("m-reach", "", label.into(), false),
                            "k",
                        )
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.menu = None;
                            ws.check_hosts_with(&id, cx);
                        })),
                    );
                }
                if myxterm_sessions::bulk::fits(e.kind) {
                    let e5 = e.clone();
                    items = items.child(
                        sidebar_tree::with_access_key(
                            Self::menu_item(
                                "m-tools",
                                "",
                                tr!(ctx = "session menu", "External tools…").into(),
                                false,
                            ),
                            "x",
                        )
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.open_tools_for(e5.clone(), window, cx);
                        })),
                    );
                }
                // Only for a saved session with a stored login password (read when the menu opened).
                if !read_only && self.menu_password.as_deref() == Some(id.as_str()) {
                    items = items.child(
                        sidebar_tree::with_access_key(
                            Self::menu_item(
                                "m-change-password",
                                "",
                                tr!("Change saved password\u{2026}").into(),
                                false,
                            ),
                            "p",
                        )
                        .on_click({
                            let id = id.clone();
                            cx.listener(move |ws, _, window, cx| {
                                ws.open_password_sheet(&id, window, cx)
                            })
                        }),
                    );
                }
                // Review S4: an ordinary copy of the login name (the credential's when one is attached).
                if web {
                    let e4 = e.clone();
                    items = items.child(
                        Self::menu_item("m-copy-user", "", tr!("Copy user").into(), false)
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.menu = None;
                                ws.copy_web_user(e4.clone(), window, cx);
                                cx.notify();
                            })),
                    );
                }
                if e.kind == Kind::Ssh {
                    items = items.child(
                        Self::menu_item("m-copy", "", tr!("Copy as ssh command").into(), false)
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                match target_of(&e3) {
                                    Ok(t) => {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            connect::display_command(&t),
                                        ))
                                    }
                                    Err(m) => {
                                        ws.banner =
                                            Some(tr!("Can't copy the ssh command: {why}", why = m))
                                    }
                                }
                                ws.menu = None;
                                cx.notify();
                            })),
                    );
                }
                if !read_only {
                    let (id1, id2, id3, id4, id5, id6, id7) = (
                        id.clone(),
                        id.clone(),
                        id.clone(),
                        id.clone(),
                        id.clone(),
                        id.clone(),
                        id.clone(),
                    );
                    let fav = e.favorite;
                    // Issue #228: offered while the session's folder (or the top level) keeps a hand-made order.
                    let sort_folder = self.arranged_by_hand(&e.folder).then(|| {
                        if e.folder.is_empty() {
                            tr!("Sort top level by name").to_string()
                        } else {
                            tr!("Sort folder by name").to_string()
                        }
                    });
                    items = items.child(
                        Self::menu_item(
                            "m-fav",
                            "",
                            if fav {
                                tr!("Remove from favorites").into()
                            } else {
                                tr!("Add to favorites").into()
                            },
                            false,
                        )
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.menu = None;
                            ws.toggle_favorite(&id3, cx);
                        })),
                    );
                    items = items
                        .child(
                            Self::menu_item(
                                "m-dup",
                                "",
                                tr!(ctx = "session menu", "Duplicate").into(),
                                false,
                            )
                            .on_click(cx.listener(
                                move |ws, _, _, cx| {
                                    ws.menu = None;
                                    ws.duplicate_session(&id1, cx);
                                },
                            )),
                        )
                        .child(sep())
                        .child(match self.tree_lock_reason() {
                            Some(why) => sidebar_tree::menu_disabled(
                                "m-rename",
                                "gear",
                                tr!(ctx = "session menu", "Rename").into(),
                                why,
                            ),
                            None => sidebar_tree::with_access_key(
                                Self::menu_item(
                                    "m-rename",
                                    "",
                                    tr!(ctx = "session menu", "Rename").into(),
                                    false,
                                ),
                                "r",
                            )
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.session_menu_key(&id4, "r", window, cx);
                            }))
                            .into_any_element(),
                        })
                        // Issue #343: the session's icon (one undo for a multi-selection).
                        .child(match self.tree_lock_reason() {
                            Some(why) => sidebar_tree::menu_disabled(
                                "m-icon",
                                "",
                                tr!(ctx = "session tree menu", "Change icon…").into(),
                                why,
                            ),
                            None => sidebar_tree::with_access_key(
                                Self::menu_item(
                                    "m-icon",
                                    "",
                                    tr!(ctx = "session tree menu", "Change icon…").into(),
                                    false,
                                ),
                                "i",
                            )
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.session_menu_key(&id7, "i", window, cx);
                            }))
                            .into_any_element(),
                        })
                        .child(match self.tree_lock_reason() {
                            Some(why) => sidebar_tree::menu_disabled(
                                "m-move",
                                "arrow-right",
                                tr!(ctx = "session menu", "Move to…").into(),
                                why,
                            ),
                            None => sidebar_tree::with_access_key(
                                Self::menu_item(
                                    "m-move",
                                    "arrow-right",
                                    tr!(ctx = "session menu", "Move to…").into(),
                                    false,
                                ),
                                "m",
                            )
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.session_menu_key(&id5, "m", window, cx);
                            }))
                            .into_any_element(),
                        })
                        .when_some(sort_folder, |d, label| {
                            d.child(match self.tree_lock_reason() {
                                Some(why) => sidebar_tree::menu_disabled(
                                    "m-sort-name",
                                    "arrow-down",
                                    label,
                                    why,
                                ),
                                None => sidebar_tree::with_access_key(
                                    Self::menu_item("m-sort-name", "arrow-down", label, false),
                                    "b",
                                )
                                .on_click(cx.listener(move |ws, _, window, cx| {
                                    ws.session_menu_key(&id6, "b", window, cx);
                                }))
                                .into_any_element(),
                            })
                        })
                        .child(match self.tree_lock_reason() {
                            Some(why) => sidebar_tree::menu_disabled(
                                "m-delete",
                                "trash",
                                tr!(ctx = "session menu", "Delete…").into(),
                                why,
                            ),
                            None => sidebar_tree::with_access_key(
                                Self::menu_item(
                                    "m-delete",
                                    "trash",
                                    tr!(ctx = "session menu", "Delete…").into(),
                                    true,
                                ),
                                "d",
                            )
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.session_menu_key(&id2, "d", window, cx);
                            }))
                            .into_any_element(),
                        });
                }
            }
            MenuTarget::Tab(_) | MenuTarget::Strip | MenuTarget::Plus(_) => {
                items = self.tab_menu_items(items, &m.target, cx);
            }
            MenuTarget::Menu(which) => {
                let which = *which;
                let name = crate::palette::MENUS.get(which).copied().unwrap_or("");
                // Pane-scoped commands act on the focused pane: say which one (DES-006 Q7).
                if name == "Pane" // l10n: not-ui menu identity (the English name, not the title shown)
                    && let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s))
                {
                    items = items.child(
                        div()
                            .px_3()
                            .pt_1()
                            .pb_1()
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(tr!("Pane: {title}", title = t.pane().view.read(cx).title())),
                    );
                }
                let rows = crate::palette::menu_rows(name);
                let lines = crate::palette::group_lines(&rows);
                for (cmd, line) in rows.into_iter().zip(lines) {
                    if line {
                        items = items
                            .child(sep().debug_selector(move || format!("menu-line-{}", cmd.id)));
                    }
                    let action = cmd.action;
                    let checked = self.command_checked(s, cmd.id, cx);
                    // DES-007 §5.8: the check sits in the left column; a command that can't run now is greyed and
                    // says why instead of silently doing nothing.
                    let blocked = self.command_blocked(s, cmd.id, cx);
                    // R3 M1: icons only where they distinguish; in a command menu that is the check of a toggle.
                    let row = Self::menu_item(
                        cmd.id,
                        if checked { "check" } else { "" },
                        cmd.label.to_string(),
                        false,
                    )
                    .when(!cmd.shortcut.is_empty(), |d| {
                        d.child(menu_shortcut(cmd.shortcut))
                    });
                    items = items.child(match blocked {
                        Some(why) => row
                            .opacity(0.45)
                            .cursor_default()
                            .tooltip(crate::files_panel::tip(why, &[])),
                        None => row.on_click(cx.listener(move |ws, _, window, cx| {
                            ws.menu = None;
                            ws.bar_peek = false;
                            ws.refocus_active(window, cx);
                            window.dispatch_action(action(), cx);
                            cx.notify();
                        })),
                    });
                }
            }
            MenuTarget::Overflow(from) => {
                let cmds = crate::palette::commands();
                for id in self.overflow_items(*from) {
                    let Some(cmd) = cmds.iter().find(|c| c.id == id) else {
                        continue;
                    };
                    let action = cmd.action;
                    items = items.child(
                        // The bar's own icons: they are what the hidden buttons looked like.
                        Self::menu_item(cmd.id, cmd.icon, cmd.label.to_string(), false)
                            .when(!cmd.shortcut.is_empty(), |d| {
                                d.child(menu_shortcut(cmd.shortcut))
                            })
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.menu = None;
                                ws.bar_peek = false;
                                ws.refocus_active(window, cx);
                                window.dispatch_action(action(), cx);
                                cx.notify();
                            })),
                    );
                }
            }
            MenuTarget::Pane(pane) => {
                let pane = *pane;
                let cmds = crate::palette::commands();
                for (i, row) in PANE_MENU.into_iter().enumerate() {
                    let Some((id, row_id)) = row else {
                        items = items.child(sep());
                        continue;
                    };
                    let Some(cmd) = cmds.iter().find(|c| c.id == id) else {
                        continue;
                    };
                    let action = cmd.action;
                    // Copy with nothing selected is greyed, not hidden: the menu keeps its shape.
                    let enabled = self.pane_menu_on[i];
                    let on = id == "a-long-lines"
                        && (self.pane_view(pane)).is_some_and(|v| v.read(cx).long_lines());
                    let icon = if on { "check" } else { cmd.icon };
                    let mut item = Self::menu_item(row_id, icon, cmd.label.to_string(), false)
                        .role(gpui::Role::MenuItem)
                        .aria_label(cmd.label)
                        .when(!cmd.shortcut.is_empty(), |d| {
                            d.child(menu_shortcut(cmd.shortcut))
                        })
                        .when(self.menu_cursor == Some(i), |d| d.bg(c(color::HOVER)));
                    item = if enabled {
                        item.on_click(cx.listener(move |ws, _, window, cx| {
                            ws.run_pane_menu(pane, action(), window, cx)
                        }))
                    } else {
                        item.opacity(0.45).cursor_default().when_some(
                            // A row the administrator locks says so.
                            self.command_blocked(s, id, cx)
                                .filter(|_| id == "a-term-scheme"),
                            |d, why| d.tooltip(crate::files_panel::tip(why, &[])),
                        )
                    };
                    items = items.child(item);
                }
            }
            MenuTarget::Files(..) => {
                let (_, _, rows) = self.files_menu(cx)?;
                for (i, row) in rows.into_iter().enumerate() {
                    if row.sep {
                        items = items.child(sep());
                    }
                    let danger = row.act == crate::files_menu::FileAct::Delete;
                    let mut item = Self::menu_item(row.id, row.icon, row.label.into(), danger)
                        .role(gpui::Role::MenuItem)
                        .aria_label(row.label)
                        .when(!row.keys.is_empty(), |d| d.child(menu_shortcut(row.keys)))
                        .when(self.menu_cursor == Some(i), |d| d.bg(c(color::HOVER)));
                    item = match row.blocked {
                        None => item.on_click(cx.listener(move |ws, _, window, cx| {
                            ws.run_files_menu(row.act, window, cx)
                        })),
                        // Greyed, not hidden; the tooltip says why.
                        Some(why) => item
                            .opacity(0.45)
                            .cursor_default()
                            .tooltip(crate::files_panel::tip(why, &[])),
                    };
                    items = items.child(item);
                }
            }
            MenuTarget::Theme => {
                // DES-007 §7 #7: "Appearance", real icons, the check in the left column.
                items = items.child(
                    div()
                        .px_2()
                        .h(px(24.0))
                        .flex()
                        .items_center()
                        .text_size(px(size::UI_SECONDARY))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!("Appearance")),
                );
                let cmds = crate::palette::commands();
                for (id, ic, label) in [
                    (
                        "a-theme-system",
                        "monitor",
                        Some(tr!(ctx = "theme menu", "System")),
                    ),
                    (
                        "a-theme-dark",
                        "moon",
                        Some(tr!(ctx = "theme menu", "Dark")),
                    ),
                    (
                        "a-theme-light",
                        "sun",
                        Some(tr!(ctx = "theme menu", "Light")),
                    ),
                    ("a-theme-hc", "contrast", Some(tr!("High contrast"))),
                    // Not themes: actions under a line, with the names they have everywhere (TAB_LOOK_R1 S8, C1).
                    ("a-term-scheme", "terminal", None),
                    ("a-settings", "gear", None),
                ] {
                    let Some(cmd) = cmds.iter().find(|c| c.id == id) else {
                        continue;
                    };
                    if id == "a-term-scheme" {
                        items = items.child(sep().debug_selector(|| "theme-menu-line".into()));
                    }
                    let label = label.unwrap_or(cmd.label);
                    let action = cmd.action;
                    let checked = self.command_checked(s, id, cx);
                    let blocked = self.command_blocked(s, id, cx);
                    let row = focusable_flat(div().id(id))
                        .debug_selector(move || format!("theme-row-{id}"))
                        .h(px(28.0))
                        .px_2()
                        .mx_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(px(size::R_MD))
                        .cursor_pointer()
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(color::TEXT))
                        .hover(|s| s.bg(c(color::HOVER)))
                        .child(div().w(px(16.0)).flex_none().flex().justify_center().when(
                            checked,
                            |d| {
                                d.debug_selector(move || format!("theme-check-{id}"))
                                    .child(icon("check", 14.0, color::ACCENT))
                            },
                        ))
                        .child(icon(ic, 16.0, color::TEXT_TERTIARY))
                        .child(label);
                    items = items.child(match blocked {
                        Some(why) => row
                            .opacity(0.45)
                            .cursor_default()
                            .tooltip(crate::files_panel::tip(why, &[])),
                        None => row.on_click(cx.listener(move |ws, _, window, cx| {
                            ws.menu = None;
                            ws.bar_peek = false;
                            ws.refocus_active(window, cx);
                            window.dispatch_action(action(), cx);
                            cx.notify();
                        })),
                    });
                }
            }
            MenuTarget::Menus => {
                let at = m.at;
                for (i, name) in crate::palette::MENUS.iter().enumerate() {
                    items = items.child(
                        Self::menu_item(
                            MENU_IDS[i],
                            "",
                            crate::palette::menu_title(name).to_string(),
                            false,
                        )
                        .child(icon("chevron-right", 12.0, color::TEXT_TERTIARY))
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            ws.open_menu(MenuTarget::Menu(i), at, cx)
                        })),
                    );
                }
            }
            MenuTarget::Import => {
                items = items
                    .child(
                        Self::menu_item("i-moba", "", "MobaXterm (.mxtsessions)…".into(), false) // l10n: not-ui product and file type
                            .on_click(cx.listener(|ws, _, window, cx| {
                                ws.import_sessions(ImportSource::MobaXterm, window, cx)
                            })),
                    )
                    .child(
                        Self::menu_item(
                            "i-putty",
                            "",
                            tr!("PuTTY (.reg or folder)…").into(),
                            false,
                        )
                        .on_click(cx.listener(|ws, _, window, cx| {
                            ws.import_sessions(ImportSource::Putty, window, cx)
                        })),
                    )
                    .child(
                        Self::menu_item(
                            "i-crt",
                            "",
                            tr!("SecureCRT (XML or folder)…").into(),
                            false,
                        )
                        .on_click(cx.listener(|ws, _, window, cx| {
                            ws.import_sessions(ImportSource::SecureCrt, window, cx)
                        })),
                    )
                    .child(
                        Self::menu_item("i-xsh", "", tr!("Xshell (.xsh or folder)…").into(), false)
                            .on_click(cx.listener(|ws, _, window, cx| {
                                ws.import_sessions(ImportSource::Xshell, window, cx)
                            })),
                    )
                    .child(
                        Self::menu_item(
                            "i-windterm",
                            "",
                            "WindTerm (user.sessions)…".into(), // l10n: not-ui product and file name
                            false,
                        )
                        .on_click(cx.listener(|ws, _, window, cx| {
                            ws.import_sessions(ImportSource::WindTerm, window, cx)
                        })),
                    )
                    .child(
                        Self::menu_item("i-csv", "", tr!("CSV table…").into(), false).on_click(
                            cx.listener(|ws, _, window, cx| {
                                ws.import_sessions(ImportSource::Csv, window, cx)
                            }),
                        ),
                    )
                    .child(
                        Self::menu_item("i-other", "", tr!("Other programs…").into(), false)
                            .on_click(cx.listener(|ws, _, window, cx| {
                                ws.import_sessions(ImportSource::Other, window, cx)
                            })),
                    )
                    .child(
                        div()
                            .px_3()
                            .py_1()
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(tr!(
                                "Saved passwords: from MobaXterm only, with its master password."
                            )),
                    )
                    .child(
                        Self::menu_item("x-csv", "", tr!("Export sessions as CSV…").into(), false)
                            .on_click(cx.listener(|ws, _, _, cx| {
                                ws.menu = None;
                                ws.export_csv(cx)
                            })),
                    );
            }
            MenuTarget::Folder(path) => {
                items = self.folder_menu_items(items, path, cx);
            }
        }
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(m.at)
                    .snap_to_window()
                    .child(items),
            )
            .with_priority(1),
        )
    }
}

impl Workspace {
    /// Renders a terminal tab's panes in its layout. The focused pane gets an accent outline when split; with
    /// multi-input on, every pane gets a broadcast-colour outline and a MULTI-INPUT badge (never the staging amber) so it is impossible to miss.
    /// The strip of a tab opened "with shared input" (MULTI_HOST_SPLIT.md §3a step 7): multi-input is Ready, not on.
    /// It says which panes are known to be signed in, which sign in inside the terminal (the user's to check) and how
    /// many PROD / ADMIN panes Start would leave out, and offers Start
    /// (the existing toggle: nothing is mirrored until then) and Not now. It never takes the keyboard.
    fn ready_strip(&self, t: &TermTab, cx: &mut Context<Self>) -> gpui::Div {
        let signs: SmallVec<[crate::open_split::SignIn; MAX_PANES]> = t
            .panes
            .iter()
            .map(|p| p.view.read(cx).sign_in(cx))
            .collect();
        let guarded = t
            .panes
            .iter()
            .filter(|p| self.pane_guard(p, cx).guarded())
            .count();
        let text = ready_strip_text(&signs, guarded);
        div()
            .h(px(28.0))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .bg(c(color::SURFACE))
            .border_b_1()
            .border_color(c(color::BROADCAST))
            .text_size(px(size::UI_SECONDARY))
            .child(icon("multi-input", 14.0, color::BROADCAST))
            .child(
                div()
                    .id("mi-ready")
                    .debug_selector(|| "mi-ready".into())
                    .flex_1()
                    .min_w(px(160.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c(color::TEXT))
                    .tooltip(crate::files_panel::tip(text.clone(), &[]))
                    .child(text),
            )
            .child(
                div()
                    .id("mi-ready-start")
                    .debug_selector(|| "mi-ready-start".into())
                    .flex_none()
                    .px_2()
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .bg(c(color::BROADCAST))
                    .text_color(c(color::ON_FILL))
                    .font_weight(FontWeight::SEMIBOLD)
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.start_multi_input(ws.active_in(window), cx);
                        ws.refocus_active(window, cx);
                    }))
                    .child(tr!(button, ctx = "shared input ready strip", "Start")),
            )
            .child(
                div()
                    .id("mi-ready-dismiss")
                    .debug_selector(|| "mi-ready-dismiss".into())
                    .flex_none()
                    .px_2()
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .text_color(c(color::TEXT_SECONDARY))
                    // The keyboard way (Fable MI-B S6).
                    .tooltip(crate::files_panel::tip(
                        tr!("From the keyboard: command palette, \u{201c}Multi-input: not now\u{201d}"),
                        &[],
                    ))
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.dismiss_ready(ws.active_in(window), cx);
                        ws.refocus_active(window, cx);
                    }))
                    .child(tr!(button, ctx = "shared input ready strip", "Not now")),
            )
    }

    fn panes_view(&self, t: &TermTab, cx: &mut Context<Self>) -> gpui::AnyElement {
        let n = t.panes.len();
        let on = t.broadcast == Broadcast::On;
        if n == 1 && !on && t.tmux.is_none() {
            let view = t.panes[0].view.clone();
            return match self.tab_drop_zone(t.uid, 0, cx) {
                None => view.into_any_element(),
                Some(zone) => div()
                    .relative()
                    .size_full()
                    .child(view)
                    .child(zone)
                    .into_any_element(),
            };
        }
        let cols = t.cols();
        let mut cell =
            |frame: gpui::Stateful<gpui::Div>, i: usize, cx: &mut Context<Self>| {
                let p = &t.panes[i];
                let focused = i == t.focused;
                let receives = self.pane_receives(t, p, cx);
                let excluded = on && !receives;
                // The plate says why when the reason is the pane's class; the pane's identity strip says every reason.
                let not_receiving = match p.member.why() {
                    // The environment's own label, the word the pane's strip uses (review NOTE).
                    Some(Why::Prod) => (
                        not_receiving_plate(Some(
                            &self
                                .pane_env(p)
                                .map(|e| env_label(&e))
                                .unwrap_or_else(|| "PROD".into()), // l10n: not-ui the PROD plate's word
                        )),
                        color::PROD,
                    ),
                    Some(Why::Admin) => (not_receiving_plate(Some(crate::admin::TAG)), color::PROD),
                    _ => (not_receiving_plate(None), color::LOCAL),
                };
                let view = p.view.clone();
                let took = view.clone();
                frame
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |ws, _: &MouseDownEvent, _, cx| {
                            let Some(ti) = ws.tab_of_view(&view).filter(|&ti| ws.is_shown(ti))
                            else {
                                return;
                            };
                            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ti)
                                && let Some(pi) = t.panes.iter().position(|p| p.view == view)
                                && t.focused != pi
                            {
                                t.focused = pi;
                                ws.settle_dock(ws.strip_of(ti), cx);
                                cx.notify();
                            }
                        }),
                    )
                    // A right or middle press the pane took (a mouse report to its program, a mouse paste) focused
                    // that pane: the tab follows, so pane actions and the next keys go to the same host (BUG-101).
                    .on_any_mouse_down(cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                        if ev.button != MouseButton::Left {
                            ws.follow_pane_focus(&took, window, cx);
                        }
                    }))
                    .child(p.view.clone())
                    // Participation (amber) and focus (accent) are separate rings, so focus never disappears. Only with
                    // multi-input on: otherwise the 1 px divider is the only line between panes.
                    .when(on, |d| {
                        d.child(div().absolute().inset_0().border_1().border_color(c(
                            if receives {
                                color::BROADCAST
                            } else {
                                color::SEPARATOR
                            },
                        )))
                    })
                    // DES-007 §5.11: the focused pane of a split is marked by a line on top, not a box (a box around a
                    // terminal reads as a form field).
                    .when(focused && n > 1, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(2.0))
                                .bg(c(color::ACCENT)),
                        )
                    })
                    .when(receives, |d| {
                        d.child(div().absolute().bottom(px(6.0)).right(px(8.0)).child(plate(
                            receiving_plate().into(),
                            color::BROADCAST,
                            true,
                        )))
                    })
                    .when(excluded, |d| {
                        d.child(div().absolute().bottom(px(6.0)).right(px(8.0)).child(plate(
                            not_receiving.0,
                            not_receiving.1,
                            false,
                        )))
                    })
                    .children(self.tab_drop_zone(t.uid, i, cx))
            };
        // APP_REVIEW_R1 #4: rows and panes with their shares, 1 px grabbable dividers and the grab zones.
        // A tmux window: where tmux has them (TERM-113).
        let grid = match &t.tmux {
            Some(s) => self.tmux_grid(t, s, &mut cell, cx),
            None => {
                pane_split::pane_layout(&t.splits, cols, n, t.uid, t.area.clone(), &mut cell, cx)
            }
        };
        if t.broadcast == Broadcast::Ready {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.ready_strip(t, cx))
                .child(div().flex_1().min_h_0().child(grid))
                .into_any_element();
        }
        if !on {
            return grid.into_any_element();
        }
        // Persistent multi-input strip (not the shared banner: nothing can overwrite it while it is on).
        let receiving = t
            .panes
            .iter()
            .filter(|p| self.pane_receives(t, p, cx))
            .count();
        let count = |why: Why| {
            t.panes
                .iter()
                .filter(|p| p.member.why() == Some(why))
                .count()
        };
        let (out_prod, out_admin) = (count(Why::Prod), count(Why::Admin));
        let in_class = |g: Guard| {
            t.panes
                .iter()
                .filter(|p| p.member.is_in() && self.pane_guard(p, cx) == g)
                .count()
        };
        let (in_prod, in_admin) = (in_class(Guard::Prod), in_class(Guard::Admin));
        // "Include all PROD/ADMIN" (two presses) while any pane is out for its class; otherwise, with any of them in,
        // "… included · exclude" (one press).
        let all = if out_prod + out_admin > 0 {
            let armed = self.armed_for(t, multi_input::Target::AllGuarded, cx);
            crate::admin::excluded_label(out_prod, out_admin, false, armed).map(|l| (l, true))
        } else {
            crate::admin::excluded_label(in_prod, in_admin, true, false).map(|l| (l, false))
        };
        // What is missing, not only r of n (MULTI_HOST_SPLIT.md §3b, S7): who is signing in, which PROD / ADMIN panes
        // are left out, and, while any of them is in, which hosts those are (a PROD band at the strip's edge).
        // Who is still signing in, among the panes the class counts don't already explain (review S5.1).
        let signing = t
            .panes
            .iter()
            .filter(|p| {
                !self.pane_receives(t, p, cx)
                    && !matches!(p.member.why(), Some(Why::Prod | Why::Admin))
                    && p.view.read(cx).liveness(cx) == multi_input::Live::SigningIn
            })
            .count();
        let guarded_in: Vec<String> = t
            .panes
            .iter()
            .filter(|p| p.member.is_in() && self.pane_guard(p, cx).guarded())
            .map(|p| p.view.read(cx).identity().default_title())
            .collect();
        let sentence = multi_input_strip_text(
            multi_input_sentence(self.pane_receives(t, t.pane(), cx), receiving, n),
            signing,
            (out_prod, out_admin),
            (in_prod, in_admin),
            &guarded_in,
        );
        // "Run as a command on these hosts instead…" while a PROD pane is in (§3d): the receivers' saved sessions, in
        // Run on hosts (which runs nothing by itself). Only when every receiver has one, so "these hosts" are all of
        // them (review S5.2).
        let run_ids: Vec<String> = {
            let receivers: Vec<&Pane> = t
                .panes
                .iter()
                .filter(|p| self.pane_receives(t, p, cx))
                .collect();
            let mut ids: Vec<String> = receivers.iter().filter_map(|p| p.session.clone()).collect();
            if in_prod == 0 || ids.len() != receivers.len() {
                ids.clear();
            }
            let mut seen = std::collections::HashSet::new();
            ids.retain(|id| seen.insert(id.clone()));
            ids
        };
        let press_of = |ev: &gpui::ClickEvent| multi_input::Press {
            clicks: if ev.is_keyboard() {
                1
            } else {
                ev.click_count()
            },
            repeat: false,
        };
        let all_hitbox = self.mi_all_hitbox.clone();
        if all.is_none() {
            all_hitbox.borrow_mut().take();
        }
        // "Include all" names every host it would add (§2.4).
        let all_hosts: Vec<String> = t
            .panes
            .iter()
            .filter(|p| matches!(p.member.why(), Some(Why::Prod | Why::Admin)))
            .map(|p| p.view.read(cx).identity().default_title())
            .collect();
        let strip = div()
            .h(px(28.0))
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .relative()
            .bg(c(color::BROADCAST))
            .text_color(c(color::ON_FILL))
            .text_size(px(size::UI_SECONDARY))
            .when(!guarded_in.is_empty(), |d| {
                d.child(
                    div()
                        .debug_selector(|| "mi-prod-band".into())
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(3.0))
                        .bg(c(color::PROD)),
                )
            })
            .child(icon("multi-input", 14.0, color::ON_FILL))
            // The sentence gives way (ellipsis, the whole text on hover) before the controls do.
            .child(
                div()
                    .id("mi-sentence")
                    .debug_selector(|| "mi-sentence".into())
                    .flex_1()
                    // Who receives is the last thing to go: the link gives way before it (review S5.3).
                    .min_w(px(160.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_weight(FontWeight::SEMIBOLD)
                    .tooltip(crate::files_panel::tip(sentence.clone(), &[]))
                    .child(sentence),
            )
            .when(!run_ids.is_empty(), |d| {
                d.child(
                    div()
                        .id("mi-run-on")
                        .debug_selector(|| "mi-run-on".into())
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .cursor_pointer()
                        .underline()
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.open_run_on_ids(run_ids.clone(), window, cx);
                        }))
                        .child(tr!(
                            safety,
                            "Run as a command on these hosts instead\u{2026}"
                        )),
                )
            })
            .when_some(all, |d, (label, include)| {
                d.child(
                    div()
                        .id("mi-prod")
                        .debug_selector(|| "mi-prod".into())
                        .relative()
                        .flex_none()
                        .child(
                            gpui::canvas(
                                |b, window, _| {
                                    window.insert_hitbox(b, gpui::HitboxBehavior::Normal)
                                },
                                move |_, h, _, _| {
                                    all_hitbox.replace(Some(h));
                                },
                            )
                            .absolute()
                            .size_full(),
                        )
                        .when(include && !all_hosts.is_empty(), |d| {
                            d.tooltip(crate::files_panel::tip(
                                tr!(safety, "Adds: {hosts}", hosts = all_hosts.join(", ")),
                                &[],
                            ))
                        })
                        .px_2()
                        .h(px(22.0))
                        .flex()
                        .items_center()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .border_1()
                        .border_color(c(color::ON_FILL))
                        .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                            if include {
                                ws.include_press(
                                    ws.strip_in(window),
                                    multi_input::Target::AllGuarded,
                                    press_of(ev),
                                    std::time::Instant::now(),
                                    cx,
                                );
                            } else if press_of(ev).single() {
                                ws.exclude_guarded(ws.strip_in(window), cx);
                            }
                            ws.refocus_active(window, cx);
                        }))
                        .child(label),
                )
            })
            .child(
                div()
                    .id("mi-stop")
                    .px_2()
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .bg(c(color::ON_FILL))
                    .text_color(c(color::WARN))
                    .font_weight(FontWeight::SEMIBOLD)
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.toggle_broadcast(ws.strip_in(window), cx);
                        ws.refocus_active(window, cx);
                    }))
                    .child(tr!(button, ctx = "multi-input strip", "Stop")),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(strip)
            .child(div().flex_1().min_h_0().child(grid))
            .into_any_element()
    }
}

impl Workspace {
    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette_with(palette_placeholder(), "", window, cx)
    }

    /// The open-tab list (APP_REVIEW_R1 #6): the palette restricted to open tabs, every one of them in tab-bar
    /// order, the current tab selected. Enter or a click switches to the tab; Esc closes it.
    fn open_tab_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette_with(tr!("Filter open tabs"), "", window, cx);
        let s = self.strip_in(window);
        let current = self
            .tab_list_rows(s, cx)
            .iter()
            .position(|t| t.index == self.active_of(s));
        let several = self.strip_range(s).len() > 1;
        if let Some(p) = self.palette.as_mut() {
            p.tabs_only = true;
            p.selected = current.or(Some(0)).filter(|_| several);
        }
        cx.notify();
    }

    /// The keyboard shortcuts, in the search box: they can be searched, and Enter runs the chosen one.
    pub(crate) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette_with(tr!("Filter keyboard shortcuts"), "", window, cx);
        if let Some(p) = self.palette.as_mut() {
            p.keys_only = true;
            p.selected = None;
        }
        cx.notify();
    }

    /// Every open tab but Hosts, for the open-tab list (the current one included).
    fn tab_list_rows(&self, s: usize, cx: &App) -> Vec<crate::palette::TabRow> {
        let range = self.strip_range(s);
        self.tabs
            .iter()
            .enumerate()
            .filter(|(i, t)| range.contains(i) && !matches!(t, Tab::Home))
            .map(|(i, t)| crate::palette::TabRow {
                index: i,
                title: self.tab_label(t, cx),
                host: self.tab_host(t, cx),
                env: self.tab_env(t, cx),
                recency: 0,
            })
            .collect()
    }

    /// Opens the one box (UI_SPEC §3.2, §6: ⌘K / Ctrl+Shift+K) with a placeholder and optional starting text.
    fn open_palette_with(
        &mut self,
        placeholder: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.asks_in(window) {
            return;
        }
        let here = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(here, cx);
        self.menu = None;
        // Saved workspaces are listed when typed (WS-001); a small file, read once, never while typing. An error
        // shows on the Workspaces page, not here.
        let _ = self.saved_workspaces();
        // The same for snippets: their panel shows an error.
        let _ = self.snippets();
        let input = cx.new(|cx| {
            TextInput::new(placeholder, text, cx)
                .bare()
                .text_px(15.0)
                .first_line_paste()
                .max_len(512)
        });
        window.focus(&input.focus_handle(cx), cx);
        self._subs.push(cx.subscribe(
            &input,
            |ws, input, _: &crate::text_input::InputEvent, cx| {
                let q = input.read(cx).text();
                let sel = ws.palette_preselect(&q, cx);
                if let Some(p) = ws.palette.as_mut() {
                    p.selected = sel;
                }
                cx.notify();
            },
        ));
        let win = here;
        self.palette = Some(PaletteState {
            input,
            selected: None,
            tabs_only: false,
            keys_only: false,
            scroll: gpui::ScrollHandle::new(),
            seen: Default::default(),
            session: self.selected.clone(),
            win,
        });
        let selected = self.palette_preselect(text, cx);
        if let Some(p) = self.palette.as_mut() {
            p.selected = selected;
        }
        cx.notify();
    }

    /// The strip of the window the palette is open in (the main window's when none is open).
    fn palette_strip(&self) -> usize {
        self.palette
            .as_ref()
            .and_then(|p| self.strip_ix(p.win))
            .unwrap_or(MAIN_STRIP)
    }

    /// The id of the one session whose whole name is `query` (letter case aside); `None` when there are none or several.
    fn only_session_named(&self, query: &str) -> Option<String> {
        let q = query.trim().to_lowercase();
        let saved = self.store.as_ref().map_or(&[][..], |s| s.entries());
        let mut hits = (saved.iter())
            .chain(self.imported.iter())
            .filter(|e| !q.is_empty() && e.name.to_lowercase() == q);
        let first = hits.next()?;
        hits.next().is_none().then(|| first.id.clone())
    }

    /// The row Enter acts on for `query` (`palette::preselect`): a lone saved host only when it is not PROD.
    fn palette_preselect(&self, query: &str, cx: &App) -> Option<usize> {
        let prod = |id: &str| {
            self.entry_by_id(id).is_some_and(|e| {
                env_style(e.environment.as_deref()).is_some_and(|(col, _)| col == color::PROD)
            })
        };
        let named = self.only_session_named(query);
        crate::palette::preselect(
            &self.palette_items(query, cx).0,
            query,
            named.as_deref(),
            &prod,
        )
    }

    /// Ranked palette rows for `query` and the number that matched (see `palette::items`).
    fn palette_items(&self, query: &str, cx: &App) -> (Vec<PaletteItem>, usize) {
        if self.palette.as_ref().is_some_and(|p| p.tabs_only) {
            return crate::palette::tab_inventory(
                query,
                &self.tab_list_rows(self.palette_strip(), cx),
            );
        }
        if self.palette.as_ref().is_some_and(|p| p.keys_only) {
            return crate::palette::shortcut_list(query, &crate::palette::commands());
        }
        let s = self.palette_strip();
        let tabs = self.palette_tabs(s, cx);
        let hosts: Vec<&Entry> = self
            .store
            .iter()
            .flat_map(|s| s.entries())
            .chain(self.imported.iter())
            .collect();
        let cmds = crate::palette::commands();
        let hidden = |id: &str| self.command_blocked(s, id, cx).is_some();
        let workspaces = self.palette_workspaces();
        // The hosts are scored once per query: the input's change, every arrow key and every frame ask here,
        // and all but the first read the stored hits.
        let hits = if query.trim().is_empty() {
            crate::host_index::HostHits::default()
        } else {
            let key = (
                self.store.as_ref().map_or(0, |s| s.revision()),
                self.tree.imported_gen,
            );
            let mut scored = self.palette_hosts.borrow_mut();
            scored.refresh(key, hosts.iter().copied());
            scored.hits(query, crate::palette::MAX_ROWS).clone()
        };
        crate::palette::items_with(
            query,
            &crate::palette::Sources {
                tabs: &tabs,
                hosts: &hosts,
                recent: &self.recent,
                cmds: &cmds,
                hidden: &hidden,
                workspaces: &workspaces,
                snippets: self.palette_snippets(),
                settings: &settings_page::SETTINGS,
            },
            &hits,
        )
    }

    /// Runs a row. `alt`: ⇧↩ on a host opens another tab; ⌘↩ (Ctrl+↩) on a typed destination saves it first.
    fn run_palette_item(
        &mut self,
        item: PaletteItem,
        new_tab: bool,
        save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at_open = self.palette.as_ref().and_then(|p| p.session.clone());
        self.palette = None;
        if let PaletteItem::Tab(i) = item {
            self.activate(i, window, cx);
            return;
        }
        self.activate(self.active_in(window), window, cx);
        match item {
            PaletteItem::Command(i) => {
                if let Some(c) = crate::palette::commands().get(i) {
                    // Session commands act on the session selected when the palette opened, run here and now
                    // (not through a deferred dispatch that depends on where focus lands after the palette).
                    let target = crate::palette::session_target(
                        at_open.as_deref(),
                        self.selected.as_deref(),
                    );
                    match (c.id, target) {
                        ("a-edit", Some(id)) => {
                            self.selected = Some(id.clone());
                            self.open_editor(Some(id), Vec::new(), window, cx);
                        }
                        ("a-dup" | "a-actions", Some(id)) => {
                            self.selected = Some(id);
                            window.dispatch_action((c.action)(), cx);
                        }
                        _ => {
                            // The shortcut list shows commands that can't act now: say why.
                            match self.command_blocked(self.strip_in(window), c.id, cx) {
                                Some(why) => self.info = Some(why.to_owned()),
                                None => window.dispatch_action((c.action)(), cx),
                            }
                        }
                    }
                }
            }
            PaletteItem::Host(id) => {
                if let Some(e) = self.entry_by_id(&id).cloned() {
                    self.selected = Some(id);
                    // An open host focuses its tab (never duplicated, UI_SPEC §3); ⇧↩ asks for another.
                    self.open_entry(&e, new_tab, window, cx);
                }
            }
            PaletteItem::Connect(text) => {
                if let Some(e) = crate::palette::desktop_entry(&text) {
                    self.open_entry(&e, new_tab, window, cx);
                } else if let Ok(target) = connect::parse(&text) {
                    self.open_quick(target, save, window, cx);
                }
            }
            PaletteItem::Workspace(id) => self.open_saved_workspace(&id, window, cx),
            PaletteItem::Template(id) => self.open_template(&id, window, cx),
            PaletteItem::Snippet(id) => self.use_snippet(&id, window, cx),
            PaletteItem::Setting(i) => {
                if let Some(d) = settings_page::SETTINGS.get(i) {
                    self.open_settings_at(d, window, cx);
                }
            }
            PaletteItem::Tab(_) => {}
        }
        cx.notify();
    }

    fn palette_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        let query = p.input.read(cx).text();
        let (items, _) = self.palette_items(&query, cx);
        let n = items.len();
        let k = &ev.keystroke;
        match k.key.as_str() {
            "escape" => {
                self.palette = None;
                self.activate(self.active_in(window), window, cx);
            }
            "down" => {
                if let Some(p) = self.palette.as_mut()
                    && n > 0
                {
                    p.selected = Some(p.selected.map_or(0, |i| (i + 1).min(n - 1)));
                }
            }
            "up" => {
                if let Some(p) = self.palette.as_mut() {
                    p.selected = p.selected.map(|i| i.saturating_sub(1));
                }
            }
            "enter" => {
                let sel = self.palette.as_ref().and_then(|p| p.selected);
                if let Some(sel) = sel
                    && let Some(item) = items.into_iter().nth(sel)
                {
                    let (new_tab, save) = (k.modifiers.shift, k.modifiers.secondary(cx));
                    self.run_palette_item(item, new_tab, save, window, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn palette_box(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let p = self.palette.as_ref()?;
        let query = p.input.read(cx).text();
        let empty_query = query.trim().is_empty();
        let (items, total) = self.palette_items(&query, cx);
        let selected = p.selected.and_then(|i| items.get(i).map(|it| (i, it)));
        let prod_highlighted = selected
            .and_then(|(_, it)| match it {
                PaletteItem::Host(id) => self.entry_by_id(id),
                _ => None,
            })
            .is_some_and(|e| {
                env_style(e.environment.as_deref()).is_some_and(|(col, _)| col == color::PROD)
            });
        let cmds = crate::palette::commands();
        // DES-007 §5.13: list padding 6, rows 34 high, at most 12 at a time, and never more than the window has room
        // for: below the panel's top (18 %), its input row, its hints and a margin.
        let vh = f32::from(window.viewport_size().height);
        let panel_h = (vh * 0.82 - 16.0).clamp(160.0, 560.0);
        let list_h = (panel_h - 80.0).min(440.0);
        // A destination that doesn't parse has a line above the rows.
        let refused = (!(p.tabs_only || p.keys_only) && crate::palette::looks_like_connect(&query))
            .then(|| connect::parse(&query).err())
            .flatten();
        let group_of = |item: &PaletteItem| match item {
            PaletteItem::Command(i) if p.keys_only => {
                Some(crate::palette::menu_title(cmds[*i].section))
            }
            _ => item.group(empty_query),
        };
        let mut list = div()
            .id("palette-rows")
            .flex()
            .flex_col()
            .py(px(6.0))
            .max_h(px(list_h))
            .overflow_y_scroll()
            .track_scroll(&p.scroll)
            .debug_selector(|| "palette-list".into());
        // The list's children so far, and which of them is the selected row (captions count too).
        let (mut children, mut selected_child) = (0usize, None);
        // A typed destination that doesn't parse says why, where the connect row would be.
        if let Some(e) = refused {
            children += 1;
            list = list.child(
                div()
                    .h(px(30.0))
                    .flex_none()
                    .px(px(14.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(icon("warning", 16.0, color::WARN))
                    .child(tr!("Can't connect: {err}", err = e)),
            );
        }
        let mut last_group: Option<&'static str> = None;
        let mut shown = 0usize;
        for (row, item) in items.iter().enumerate() {
            let on = p.selected == Some(row);
            // Captions where the kind of result changes.
            let group = group_of(item);
            if group.is_some() && group != last_group {
                last_group = group;
                children += 1;
                list = list.child(
                    div()
                        .h(px(24.0))
                        .flex_none()
                        .px(px(14.0))
                        .flex()
                        .items_end()
                        .pb(px(2.0))
                        .text_size(px(size::UI_SECONDARY))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(group.unwrap_or_default()),
                );
            }
            // icon · label · "open" · plate · detail (mono, right) · shortcut keycaps
            let mut keys: &'static str = "";
            let mut open = false;
            let (icon_name, label, detail, env): (&'static str, String, String, Option<String>) =
                match item {
                    PaletteItem::Command(i) => {
                        let c = &cmds[*i];
                        keys = c.shortcut;
                        (c.icon, c.label.to_string(), String::new(), None)
                    }
                    PaletteItem::Host(id) => match self.entry_by_id(id) {
                        Some(e) => {
                            open = self.is_open(id);
                            // Issue #343: the session's own icon; its protocol stays in the detail (B-M1).
                            let (glyph, mark) = crate::session_icons::row_glyph(e);
                            (
                                glyph,
                                e.name.clone(),
                                match mark {
                                    Some(m) => format!("{m}  {}", e.label()),
                                    None => e.label(),
                                },
                                e.environment.clone(),
                            )
                        }
                        None => continue,
                    },
                    PaletteItem::Tab(i) => match self.tabs.get(*i) {
                        Some(t) => {
                            let host = match t {
                                Tab::Terminal(tt) => {
                                    tt.pane().view.read(cx).identity().default_title()
                                }
                                _ => String::new(),
                            };
                            (t.icon(cx), self.tab_title(t, cx), host, self.tab_env(t, cx))
                        }
                        None => continue,
                    },
                    PaletteItem::Setting(i) => match settings_page::SETTINGS.get(*i) {
                        Some(d) => {
                            let section = settings_page::section_title(d.section);
                            ("gear", d.label.t().into_owned(), section.to_owned(), None)
                        }
                        None => continue,
                    },
                    PaletteItem::Connect(t) => (
                        "bolt",
                        tr!("Connect to {target}", target = t),
                        String::new(),
                        None,
                    ),
                    PaletteItem::Snippet(id) => {
                        match self.palette_snippets().iter().find(|s| s.id == *id) {
                            Some(s) => {
                                let first = s.text.lines().next().unwrap_or_default();
                                ("terminal", s.name.clone(), first.to_owned(), None)
                            }
                            None => continue,
                        }
                    }
                    // R1 Q8: the row says what Enter does and how much.
                    PaletteItem::Workspace(id) | PaletteItem::Template(id) => {
                        match self
                            .palette_workspace_row(id, matches!(item, PaletteItem::Template(_)))
                        {
                            Some(r) => r,
                            None => continue,
                        }
                    }
                };
            let pane_count = match item {
                PaletteItem::Tab(i) => match self.tabs.get(*i) {
                    Some(Tab::Terminal(t)) if t.panes.len() > 1 => t.panes.len(),
                    _ => 0,
                },
                _ => 0,
            };
            shown += 1;
            if on {
                selected_child = Some(children);
            }
            children += 1;
            let caps = shortcut_caps(keys);
            list = list.child(
                div()
                    .id(("pal", row))
                    .h(px(34.0))
                    .flex_none()
                    .mx(px(6.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .rounded(px(size::R_MD))
                    .cursor_pointer()
                    .when(on, |d| d.bg(c(color::HOVER)))
                    .when(!on, |d| d.hover(|s| s.bg(c(color::HOVER))))
                    .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                        let q = ws
                            .palette
                            .as_ref()
                            .map(|p| p.input.read(cx).text())
                            .unwrap_or_default();
                        if let Some(item) = ws.palette_items(&q, cx).0.into_iter().nth(row) {
                            let m = ev.modifiers();
                            ws.run_palette_item(item, m.shift, m.secondary(cx), window, cx);
                        }
                    }))
                    .child(icon(
                        icon_name,
                        16.0,
                        if on {
                            color::TEXT_SECONDARY
                        } else {
                            color::TEXT_TERTIARY
                        },
                    ))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(280.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(color::TEXT))
                            .child(label),
                    )
                    .when(pane_count > 1, |d| d.child(count_chip(pane_count)))
                    // An open host focuses its tab: say so (design review R3 P1).
                    .when(open, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(tr!(ctx = "palette row: the host is already open", "open")),
                        )
                    })
                    // Filled for PROD (Enter would connect there), tinted for the rest.
                    .children(env.as_deref().map(|e| {
                        let prod = env_style(Some(e)).is_some_and(|(col, _)| col == color::PROD);
                        env_plate(e, prod)
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .flex()
                            .justify_end()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(detail),
                    )
                    .child(caps),
            );
        }
        if items.is_empty() {
            list = list.child(
                div()
                    .px(px(14.0))
                    .py_2()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(if p.tabs_only {
                        tr!("No open tab matches.")
                    } else if p.keys_only {
                        tr!("No shortcut matches.")
                    } else {
                        tr!("Nothing matches. Type user@host to connect.")
                    }),
            );
        }
        let now = Some((query.clone(), p.selected));
        if *p.seen.borrow() != now {
            match selected_child.filter(|_| p.selected != Some(0)) {
                Some(at) => p.scroll.scroll_to_item(at),
                None => p.scroll.set_offset(gpui::point(px(0.0), px(0.0))),
            }
            p.seen.replace(now);
        }
        // R3 P3/P8: hints say only what the keys do now, capitalised like the status bar.
        let mut hints = div().flex().items_center().gap_3();
        match selected.map(|(_, it)| it) {
            None => hints = hints.child(hint(&["↓"], tr!(ctx = "palette hint", "Choose"))),
            Some(it) => {
                hints = hints.child(hint(&["↑", "↓"], tr!(ctx = "palette hint", "Choose")));
                hints = match it {
                    // DES-007 §5.13: say it when Enter would connect to production.
                    PaletteItem::Host(_) if prod_highlighted => hints.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(keycap("↩"))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(color::PROD_TEXT))
                                    .child(tr!("Connect to PROD")),
                            ),
                    ),
                    PaletteItem::Host(_) | PaletteItem::Tab(_) | PaletteItem::Setting(_) => {
                        hints.child(hint(&["↩"], tr!(ctx = "palette hint", "Open")))
                    }
                    PaletteItem::Command(_) => {
                        hints.child(hint(&["↩"], tr!(ctx = "palette hint", "Run")))
                    }
                    PaletteItem::Connect(_) => {
                        hints.child(hint(&["↩"], tr!(ctx = "palette hint", "Connect")))
                    }
                    PaletteItem::Workspace(_) | PaletteItem::Template(_) => {
                        hints.child(hint(&["↩"], tr!("Add its tabs, not connected")))
                    }
                    PaletteItem::Snippet(_) => hints.child(hint(&["↩"], tr!("Insert, not run"))),
                };
                hints = match it {
                    PaletteItem::Host(_) => {
                        hints.child(hint(&["⇧", "↩"], tr!(ctx = "palette hint", "New tab")))
                    }
                    PaletteItem::Connect(_) => hints.child(hint(
                        crate::platform::keys(&["⌘", "↩"], &["Ctrl", "↩"]), // l10n: not-ui key names
                        tr!("Save and connect"),
                    )),
                    _ => hints,
                };
                hints = hints.child(hint(&["esc"], tr!(ctx = "palette hint", "Close")));
            }
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                // DES-007 §5.13: the panel's top at 18 % of the window height.
                .pt(px((vh * 0.18).round()))
                .bg(theme::scrim())
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|ws, _: &MouseDownEvent, window, cx| {
                        ws.palette = None;
                        ws.activate(ws.active_in(window), window, cx);
                    }),
                )
                .child(
                    div()
                        .on_key_down(cx.listener(Self::palette_key))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .w(px(640.0))
                        .max_w(gpui::relative(0.92))
                        .max_h(px(panel_h))
                        .bg(c(color::RAISED))
                        .border_1()
                        .border_color(c(color::BORDER))
                        .rounded(px(size::R_XL))
                        .shadow(theme::elevation(3))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .text_size(px(size::UI_TEXT))
                        // R3 P2: a bare 48 px input row (no field border, no ring), a rule under it.
                        .child(
                            div()
                                .h(px(48.0))
                                .flex_none()
                                .px(px(16.0))
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .border_b_1()
                                .border_color(c(color::SEPARATOR))
                                .child(icon("search", 16.0, color::TEXT_TERTIARY))
                                .child(div().flex_1().min_w_0().h_full().child(p.input.clone())),
                        )
                        .child(crate::page_scroll::tracked(
                            "palette-bar",
                            div().w_full().min_h_0().flex().flex_col(),
                            &p.scroll,
                            list,
                        ))
                        .child(
                            div()
                                .h(px(30.0))
                                .flex_none()
                                .px(px(14.0))
                                .flex()
                                .items_center()
                                .border_t_1()
                                .border_color(c(color::SEPARATOR))
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(hints)
                                // R3 P7: say that more exists.
                                .when(total > shown, |d| {
                                    d.child(
                                        div().ml_auto().text_color(c(color::TEXT_TERTIARY)).child(
                                            tr!("{shown} of {total}", shown = shown, total = total),
                                        ),
                                    )
                                }),
                        ),
                ),
        )
    }
}

/// What the open panes' PROD state was derived from: the saved sessions' revision, the imported sessions'
/// generation and the installed environment labels (held, so a later set can never sit at the same address).
struct SafetySeen {
    store: u64,
    imported: u64,
    labels: std::sync::Arc<myxterm_sessions::env_labels::EnvLabels>,
}

impl SafetySeen {
    /// Whether nothing a pane's PROD state derives from changed since. Labels compare by identity: every install
    /// is a change, whatever it contains.
    fn is(
        &self,
        store: u64,
        imported: u64,
        labels: &std::sync::Arc<myxterm_sessions::env_labels::EnvLabels>,
    ) -> bool {
        self.store == store
            && self.imported == imported
            && std::sync::Arc::ptr_eq(&self.labels, labels)
    }
}

/// What an open pane or tab enforces for its saved session (UI_SPEC §5): whether it is PROD, and the environment
/// its identity strip shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Safety {
    pub prod: bool,
    pub env: Option<String>,
}

impl Safety {
    /// The state of saved session `entry` as it is now, with the labels installed now.
    pub(crate) fn of(entry: &Entry) -> Safety {
        Safety {
            prod: entry.is_prod(),
            env: entry.environment.clone(),
        }
    }

    /// What a pane bound with `self` must switch to, given its saved session as it is now (`None`: nothing changed).
    /// Both directions: a session edited to PROD, or one whose label became production-like, starts guarding; one
    /// that left PROD stops. A pane whose session can't be found keeps what it has, and still becomes PROD if the
    /// label it carries is production-like now: a missing record never removes a guard.
    pub(crate) fn now(&self, entry: Option<&Entry>) -> Option<Safety> {
        let next = match entry {
            Some(e) => Safety::of(e),
            None => Safety {
                prod: self.prod || myxterm_sessions::is_prod_tag(self.env.as_deref()),
                env: self.env.clone(),
            },
        };
        (next != *self).then_some(next)
    }
}

/// Reconnect (SSH-012): the workspace side of the pane's reconnect bar.
impl Workspace {
    pub(super) fn session_is_prod(&self, session: Option<&str>) -> bool {
        self.session_env(session)
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env)
    }

    /// `e` as its pane guards it: a Telnet session that goes through an SSH session has the more severe environment of
    /// the two. The other kinds as they are; VNC does it in its own tab.
    pub(crate) fn guarded<'a>(&self, e: &'a Entry) -> std::borrow::Cow<'a, Entry> {
        let via = (e.desktop.tunnel_via.as_deref())
            .filter(|_| e.kind == Kind::Telnet)
            .and_then(|id| self.entry_by_id(id))
            .and_then(|v| v.environment.clone());
        if via.is_none() {
            return std::borrow::Cow::Borrowed(e);
        }
        let mut e = e.clone();
        e.environment = most_severe_env([e.environment.take(), via].into_iter());
        std::borrow::Cow::Owned(e)
    }

    /// Telnet / serial: the credential "Send saved password" offers in a pane of `session`. Never on PROD.
    fn saved_password_for(
        &self,
        session: Option<&str>,
        prod: bool,
    ) -> Option<crate::terminal_view::SavedPassword> {
        if prod {
            return None;
        }
        session
            .and_then(|id| self.entry_by_id(id))
            .and_then(saved_password_of)
    }

    /// BUG-072: the PROD state of everything open follows the saved sessions and the environment labels. A pane
    /// used to keep what it was created with, so a session edited to PROD (or a label marked production-like) left
    /// its open panes without the paste guard and the reconnect confirmation while the tab bar already said PROD.
    /// Cheap unless something changed: called after every workspace change and before every draw.
    pub(crate) fn sync_safety(&mut self, cx: &mut Context<Self>) {
        self.sync_credential_usage(cx);
        let store = self.store.as_ref().map_or(0, |s| s.revision());
        let imported = self.tree.imported_gen;
        let labels = myxterm_sessions::env_labels::installed();
        if self
            .safety_seen
            .as_ref()
            .is_some_and(|s| s.is(store, imported, &labels))
        {
            return;
        }
        self.safety_seen = Some(SafetySeen {
            store,
            imported,
            labels,
        });
        self.rebind_open(cx);
        self.sync_host_key_rule(cx);
        // TUN-004 (code review C3): the Tunnels page plans sign-ins and its PROD rules from the same sessions.
        if let Some(t) = self.tunnels.clone() {
            let sessions = self.session_snapshot();
            t.update(cx, |t, cx| t.set_sessions(sessions, cx));
        }
        // MCP-001: the profiles the agent service may ask about follow the same changes.
        #[cfg(feature = "agents")]
        self.agents_sync_profiles(cx);
    }

    /// Which hosts need their fingerprint typed to replace or remove their key (HOST_KEY_REPLACE_R1 M5, M6): follows
    /// the saved sessions, the environment labels and the setting. No readable sessions file: every host.
    pub(super) fn sync_host_key_rule(&self, cx: &mut Context<Self>) {
        let sessions: Option<Vec<&Entry>> = self
            .store
            .as_ref()
            .map(|s| s.entries().iter().chain(self.imported.iter()).collect());
        let always = crate::host_key_rule::always_types(
            self.always_type_fingerprint,
            settings_page::Policy::current()
                .lock_of(crate::host_key_rule::SETTING)
                .is_some(),
        );
        cx.set_global(crate::host_key_rule::HostKeyRule::new(
            sessions.as_deref(),
            always,
        ));
    }

    /// Re-derives the PROD state and environment of every open terminal pane (with its Files dock and Commander)
    /// and every RDP tab from their saved sessions as they are now; a VNC tab gets its whole edited session.
    fn rebind_open(&mut self, cx: &mut Context<Self>) {
        let mut panes = Vec::new();
        let mut desktops = Vec::new();
        let mut vnc_desktops = Vec::new();
        let mut webs: Vec<(Entity<crate::web_tab::WebTab>, Entry)> = Vec::new();
        let mut files: Vec<(Entity<CommanderView>, Entry)> = Vec::new();
        for tab in &self.tabs {
            match tab {
                Tab::Terminal(t) => {
                    for p in &t.panes {
                        // A pod of a production cluster stays PROD whatever becomes of its host's session.
                        let Some(id) = p.session.as_deref().filter(|_| !p.prod_cluster) else {
                            continue;
                        };
                        let bound = {
                            let v = p.view.read(cx);
                            Safety {
                                prod: v.link().prod(),
                                env: v.environment().map(str::to_string),
                            }
                        };
                        let entry = self.entry_by_id(id).map(|e| self.guarded(e));
                        if let Some(next) = bound.now(entry.as_deref()) {
                            let saved = self.saved_password_for(Some(id), next.prod);
                            panes.push((
                                p.view.clone(),
                                p.conn.clone(),
                                p.link.clone(),
                                id.to_string(),
                                next,
                                saved,
                            ));
                        }
                    }
                }
                Tab::Rdp(v) => {
                    let entry = self
                        .rdp_ids
                        .get(&v.entity_id())
                        .and_then(|id| self.tab_entry(v.entity_id(), id));
                    if let Some(e) = entry {
                        desktops.push((v.clone(), e));
                    }
                }
                Tab::Vnc(v) => {
                    let entry = self
                        .vnc_ids
                        .get(&v.entity_id())
                        .and_then(|id| self.tab_entry(v.entity_id(), id));
                    if let Some(e) = entry {
                        let via = self.tab_via(v.entity_id(), &e);
                        vnc_desktops.push((v.clone(), e, via));
                    }
                }
                Tab::Web(v) => {
                    if let Some(e) = self
                        .web_ids
                        .get(&v.entity_id())
                        .and_then(|id| self.tab_entry(v.entity_id(), id))
                    {
                        webs.push((v.clone(), e));
                    }
                }
                Tab::Commander(v) => {
                    if let Some(e) = self
                        .files_ids
                        .get(&v.entity_id())
                        .and_then(|id| self.tab_entry(v.entity_id(), id))
                    {
                        files.push((v.clone(), e));
                    }
                }
                _ => {}
            }
        }
        for (view, conn, link, id, next, saved) in panes {
            let became_prod = next.prod && !view.read(cx).link().prod();
            let env = next.env.clone();
            view.update(cx, |v, cx| {
                v.rebind_safety(next.prod, next.env, cx);
                v.set_saved_password(saved);
            });
            if let Some(fc) = conn {
                fc.update(cx, |f, cx| f.set_environment(env, cx));
            }
            if let Some(l) = link.filter(|_| became_prod) {
                l.became_prod();
            }
            // TERM-014: a policy that logs PROD starts the log of a pane that has just become PROD.
            if became_prod
                && !self.demo
                && crate::session_log::LogPolicy::current().forces(true)
                && view.read(cx).log_state().is_none()
            {
                self.start_pane_log(&view, Some(&id), true, cx);
            }
        }
        for (view, entry) in desktops {
            view.update(cx, |v, cx| v.set_entry(&entry, cx));
        }
        // #330, #442: each pane's own tint and cursor colour follow its saved session (repaints only a change), and so do
        // its other terminal options. The tint's colour follows the environment and the labels inside the pane itself.
        let mut tints = Vec::new();
        for tab in &self.tabs {
            if let Tab::Terminal(t) = tab {
                for p in &t.panes {
                    let id = p.session.as_deref();
                    tints.push((
                        p.view.clone(),
                        self.session_colours(id),
                        self.session_options(id),
                    ));
                }
            }
        }
        for (view, colours, options) in tints {
            view.update(cx, |v, cx| {
                v.set_colours(colours, cx);
                v.set_options(options, cx);
            });
        }
        // The whole edited session: Reconnect in an open VNC tab dials the new host, port and Require TLS.
        for (view, entry, via) in vnc_desktops {
            let jumps = (via.as_ref()).map_or_else(Vec::new, |v| self.jump_sessions_of(v));
            view.update(cx, |v, cx| {
                v.set_jumps(jumps);
                v.set_entry(&entry, via.as_ref(), cx)
            });
        }
        // A web tab's name, class and user follow the session; its address only while no page is loaded.
        for (view, entry) in webs {
            view.update(cx, |v, cx| v.rebind(&entry, cx));
        }
        // A files-only tab's name and environment follow at once; where it connects, from the next connection on.
        for (view, entry) in files {
            view.update(cx, |v, cx| v.rebind_own(&entry, cx));
        }
        // A pane that became PROD leaves multi-input at once; one that stopped being PROD doesn't join by it.
        self.refresh_all_members(cx);
    }

    /// Re-opens the pane's bound session into the same pane: resolved from the stored session id (an unsaved tab:
    /// the identity it was opened with) and refused when the saved session now points elsewhere.
    fn reconnect_pane(
        &mut self,
        view: &Entity<TerminalView>,
        req: &crate::reconnect::Request,
        cx: &mut Context<Self>,
    ) {
        self.reconnect_pane_with(view, req, false, cx);
    }

    /// [`Self::reconnect_pane`]; `unattended`: an automatic reconnect's try (issue #327), keys and the agent only.
    fn reconnect_pane_with(
        &mut self,
        view: &Entity<TerminalView>,
        req: &crate::reconnect::Request,
        unattended: bool,
        cx: &mut Context<Self>,
    ) {
        // SYNC-001 M13: never a place that another computer has put into the session meanwhile.
        let entry = req
            .session
            .as_deref()
            .and_then(|id| self.tab_entry(view.entity_id(), id));
        if !unattended {
            // The user's own reconnect: the session as it is when this one signs in counts from now (S18).
            self.auto.connected_rev.remove(&view.entity_id().as_u64());
        }
        let (bound_prod, current, size) = {
            let v = view.read(cx);
            (v.link().prod(), v.identity().clone(), v.grid_size())
        };
        if !bound_prod && self.session_is_prod(req.session.as_deref()) {
            // Marked PROD since the pane last looked (`sync_safety` normally got there first): the pane asks twice,
            // starting with this reconnect.
            let env = self.session_env(req.session.as_deref());
            view.update(cx, |v, cx| {
                v.rebind_safety(true, env, cx);
                v.reconnect_failed(
                    tr!(
                        safety,
                        "this session is now marked PROD; press Reconnect again to confirm"
                    )
                    .to_owned(),
                    cx,
                );
            });
            return;
        }
        // Only the window of a tmux tab has ended: the connection is there (TERM-113).
        if self.tmux_reopen_window(view, cx) {
            cx.notify();
            return;
        }
        let sessions = match &current {
            Identity::Ssh(t) => self.jump_sessions(t.jump.as_deref()),
            _ => Vec::new(),
        };
        // Issue #335: the pane keeps (or takes) its session's forwards only as the owner.
        let forwards = self.forward_plan(req.session.as_deref(), entry.as_ref(), Some(view), cx);
        let run = forwards.run.clone();
        let planned = crate::reconnect::plan(
            &current,
            req.session.as_deref(),
            entry.as_ref(),
            |e| {
                target_of(e).map(|mut t| {
                    if let Identity::Ssh(c) = &current {
                        crate::who::keep_name(e, c, &mut t);
                        t.stay_in(c);
                    }
                    t.options.forwards = run.clone();
                    t
                })
            },
            || local_command(None),
            &entry
                .as_ref()
                .map_or_else(Vec::new, |e| self.via_session_of(e)),
        )
        .and_then(|r| {
            crate::reconnect::launch(r, entry.as_ref(), &sessions, bound_prod, size, unattended)
        });
        let planned = planned.map(|(launch, identity, link)| {
            let launch = match launch {
                Launch::Engine {
                    spec,
                    requests,
                    prod,
                } => Launch::Engine {
                    spec: self.tmux_reconnect(view, &identity, spec, link.as_ref(), cx),
                    requests,
                    prod,
                },
                other => other,
            };
            (launch, identity, link)
        });
        let new_link = view.update(cx, |v, cx| {
            let started = planned.and_then(|(launch, identity, link)| {
                v.restart(launch, identity, cx)
                    .map(|_| link)
                    .map_err(|e| e.to_string())
            });
            match started {
                Ok(link) => link,
                Err(e) => {
                    v.reconnect_failed(e, cx);
                    None
                }
            }
        });
        if !view.read(cx).exited() {
            self.forwards_started(view, req.session.as_deref(), forwards, cx);
        }
        if let Some(link) = new_link {
            self.rebind_files(view, link, cx);
        } else if !view.read(cx).exited() {
            // A system-ssh pane the user disconnected: its Files start again on the new connection.
            self.restart_disconnected_files(view, cx);
        }
        cx.notify();
    }

    /// A built-in-engine pane reconnected: its Files connection (the dock and any Commander tab share it) moves to
    /// the new connection once its shell is up, instead of staying bound to the ended one.
    fn rebind_files(
        &mut self,
        view: &Entity<TerminalView>,
        link: myxterm_sshterm::EngineLink,
        cx: &mut Context<Self>,
    ) {
        let pane = self.tabs.iter_mut().find_map(|t| match t {
            Tab::Terminal(tt) => tt.panes.iter_mut().find(|p| &p.view == view),
            _ => None,
        });
        let Some(pane) = pane else { return };
        pane.link = Some(link.clone());
        let Some(conn) = pane.conn.as_ref().map(|c| c.downgrade()) else {
            return; // Files never opened on this pane: it will use the new seat when it does.
        };
        cx.spawn(async move |_, cx| {
            if link.up().await {
                let _ = conn.update(cx, |c, cx| c.rebind(link, cx));
            }
        })
        .detach();
    }

    /// The active tab's focused pane follows keyboard focus into `view` (after a press the pane took itself).
    fn follow_pane_focus(
        &mut self,
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !view.focus_handle(cx).contains_focused(window, cx) {
            return;
        }
        let Some(ti) = self.tab_of_view(view).filter(|&ti| self.is_shown(ti)) else {
            return;
        };
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti)
            && let Some(pi) = t.panes.iter().position(|p| &p.view == view)
            && t.focused != pi
        {
            t.focused = pi;
            self.settle_dock(self.strip_of(ti), cx);
            cx.notify();
        }
    }

    /// "Duplicate as new tab" on a pane's reconnect bar: the same destination in a new tab (this pane stays).
    fn duplicate_pane(
        &mut self,
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = self.tabs.iter().enumerate().find_map(|(ti, t)| match t {
            Tab::Terminal(tt) => tt
                .panes
                .iter()
                .position(|p| &p.view == view)
                .map(|pi| (ti, pi)),
            _ => None,
        });
        let Some((ti, pi)) = found else { return };
        if let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) {
            t.focused = pi;
        }
        self.duplicate_tab(ti, window, cx);
    }

    /// "Reconnect" on a note of a live pane. It ends the connection as the tab menu's Disconnect does, with its question
    /// for PROD or a connection that others use, then presses the bar's Reconnect (PROD: that arms). After the question
    /// the bar waits for the user.
    fn reconnect_live(
        &mut self,
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ti) = self.tabs.iter().position(
            |t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| &p.view == view)),
        ) else {
            return;
        };
        if self.disconnect_targets(ti, cx).len() > 1 {
            // Disconnect is for the whole tab, and the other panes didn't ask for it.
            self.banner = Some(
                tr!("This tab has other live connections. Disconnect it in the tab menu, then press R in this pane.").into(),
            );
            cx.notify();
            return;
        }
        self.request_disconnect(ti, window, cx);
        if view.read(cx).link().is_down() {
            view.update(cx, |v, cx| v.press(crate::reconnect::Ask::Reconnect, cx));
        } else if self.pending_disconnect {
            self.reconnect_after = Some(view.clone());
        }
    }

    /// The panes of `t` that "Reconnect all dropped tabs" may connect again: the connection dropped or failed. Left as
    /// they are: PROD, sessions with a startup command (it would run again on many hosts at once), local shells, and
    /// sessions the user or the remote shell ended.
    fn dropped_panes(&self, t: &TermTab, cx: &App) -> Dropped {
        use myxterm_terminal::end::EndKind;
        let mut found = Dropped::default();
        for p in &t.panes {
            let v = p.view.read(cx);
            let over = matches!(v.end_kind(), Some(EndKind::Exited | EndKind::ByUser));
            if !v.link().is_down()
                || matches!(v.identity(), Identity::Local { .. })
                || (over && v.link().phase() == crate::reconnect::Phase::Dropped)
            {
                continue;
            }
            self.sort_dropped(p, &mut found, cx);
        }
        found
    }

    /// Where the pane `p`, which is down, belongs when many connect again at once.
    fn sort_dropped(&self, p: &Pane, found: &mut Dropped, cx: &App) {
        let v = p.view.read(cx);
        let command = match v.identity() {
            Identity::Ssh(target) => target.options.remote_command.as_deref(),
            _ => None,
        };
        let container = v.identity().container().is_some();
        let saved = (p.session.as_deref())
            .and_then(|id| self.entry_by_id(id))
            .and_then(|e| e.ssh.remote_command.as_deref());
        if self.pane_is_prod(p) || v.link().prod() {
            found.prod += 1;
        } else if container || command.or(saved).is_some_and(|c| !c.trim().is_empty()) {
            found.startup += 1;
        } else {
            found.views.push(p.view.clone());
        }
    }

    /// "Reconnect all dropped tabs", after a VPN or network change: the dropped panes of every window connect again in
    /// their place (usability review 2026-12-25, finding 8). Through the queue of Open all (Fable FEWER_STEPS_R1, B1):
    /// at most [`cold::MAX_CONCURRENT`] tabs sign in at once, and one that ends while signing in holds back the rest, so
    /// an expired password isn't tried on each. The least tried first.
    fn reconnect_all_dropped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut done = cold::Retried::default();
        let (mut startup, mut tabs) = (0, Vec::new());
        for t in &self.tabs {
            let Tab::Terminal(t) = t else { continue };
            let found = self.dropped_panes(t, cx);
            done.prod += found.prod;
            startup += found.startup;
            done.started += found.views.len();
            let tried = found.views.iter().map(|v| v.read(cx).link().attempts());
            if let Some(tried) = tried.max() {
                tabs.push((tried, t.uid));
            }
        }
        tabs.sort_by_key(|(tried, _)| *tried);
        if !tabs.is_empty() {
            self.wsp.queue.resume();
            self.wsp.queue.push(tabs.into_iter().map(|(_, uid)| uid));
            self.queue_run(window, cx);
        }
        let mut notes = vec![cold::open_many_notes(0, done, 0)];
        notes.extend(cold::startup_note(startup));
        notes.retain(|n| !n.is_empty());
        self.info = Some(if notes.is_empty() {
            tr!("No dropped connections.").to_owned()
        } else {
            notes.join(" ")
        });
        cx.notify();
    }

    /// The queue's turn for the terminal tab `key`: its dropped panes connect again. Looked at now, not when queued: a
    /// session that became PROD meanwhile stays down. Returns the panes that are connecting.
    fn reconnect_queued(&mut self, key: u64, cx: &mut Context<Self>) -> Vec<gpui::EntityId> {
        let Some(Tab::Terminal(t)) = self.tab_index(key).and_then(|i| self.tabs.get(i)) else {
            return Vec::new();
        };
        let views = match self.wsp.ended.get(&key) {
            Some(ids) => (ids.iter())
                .flat_map(|id| self.ended_panes(key, id, cx).views)
                .collect(),
            None => self.dropped_panes(t, cx).views,
        };
        self.wsp.ended.remove(&key);
        for view in &views {
            self.reconnect_one(view, cx);
        }
        views
            .iter()
            .filter(|v| !v.read(cx).link().is_down())
            .map(|v| v.entity_id())
            .collect()
    }

    /// "Reconnect this tab": every dropped pane of the active tab. PROD panes arm on the first run and
    /// reconnect on the second (or on R in the pane), like PROD multi-input.
    fn reconnect_dropped(&mut self, s: usize, cx: &mut Context<Self>) {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) else {
            self.banner = Some(tr!("Open a terminal tab first.").to_owned());
            cx.notify();
            return;
        };
        let down: Vec<Entity<TerminalView>> = t
            .panes
            .iter()
            .filter(|p| p.view.read(cx).link().is_down())
            .map(|p| p.view.clone())
            .collect();
        if down.is_empty() {
            self.info = Some(tr!("No dropped sessions in this tab.").to_owned());
            cx.notify();
            return;
        }
        let mut armed = 0;
        for v in down {
            let p = v.update(cx, |v, cx| v.press(crate::reconnect::Ask::Reconnect, cx));
            if matches!(p, crate::reconnect::Press::Armed(_)) {
                armed += 1;
            }
        }
        if armed > 0 {
            self.banner = Some(trn!(
                safety,
                n = armed,
                one = "{n} PROD pane not reconnected yet: run \"Reconnect this tab\" again, or press R in the pane.",
                other = "{n} PROD panes not reconnected yet: run \"Reconnect this tab\" again, or press R in the pane."
            ));
        }
        cx.notify();
    }
}

/// What [`Workspace::dropped_panes`] found in a tab.
#[derive(Default)]
struct Dropped {
    views: Vec<Entity<TerminalView>>,
    prod: usize,
    startup: usize,
}

/// How an RDP session opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RdpOpen {
    SystemClient,
    Tab,
    /// "As in Settings" with the switch off, but no system client is installed and the helper is: a tab rather
    /// than a "No RDP client found" error.
    TabNoSystemClient,
}

/// The session's own "Open in" choice wins; else Settings > RDP client: the built-in tab when the RDP engine is
/// installed (the system client when it isn't), or the system client when one is installed (a tab when none is and
/// the engine is; `system_client` is probed only then).
fn rdp_opens_in_tab(
    session: Option<bool>,
    setting: crate::app_settings::RdpClient,
    helper: bool,
    system_client: impl FnOnce() -> bool,
) -> RdpOpen {
    use crate::app_settings::RdpClient;
    match (session, setting) {
        (Some(true), _) => RdpOpen::Tab,
        (Some(false), _) => RdpOpen::SystemClient,
        (None, RdpClient::Builtin) if helper => RdpOpen::Tab,
        (None, RdpClient::Builtin) => RdpOpen::SystemClient,
        (None, RdpClient::System) if helper && !system_client() => RdpOpen::TabNoSystemClient,
        (None, RdpClient::System) => RdpOpen::SystemClient,
    }
}

/// Where a VNC session opens (PROTO-004, VNC-UI-R4 M7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VncOpen {
    Tab,
    SystemClient,
}

/// The tab only when Settings > VNC client is Built-in and the session doesn't choose the system app: a session's
/// own choice is never a way around the setting (review VNC-VIEW-R1 M5). The tab needs the VNC engine. A tunnelled
/// session opens in the tab too (it runs `ssh -W` itself); with the tab off it opens in the system app through a
/// local forward, as before.
fn vnc_opens_in_tab(
    session: Option<bool>,
    setting: crate::app_settings::VncClient,
    engine: bool,
) -> VncOpen {
    let tab = setting == crate::app_settings::VncClient::Builtin && session != Some(false);
    if tab && engine {
        VncOpen::Tab
    } else {
        VncOpen::SystemClient
    }
}

/// Whether an RDP session opens outside MyXterm: when its tab can't carry it (`tab_ok`: a tunnelled session) or
/// when the session or Settings choose the system client. Never probes for a client.
fn desktop_leaves_app(
    rdp: bool,
    session: Option<bool>,
    setting: crate::app_settings::RdpClient,
    helper: bool,
    tab_ok: bool,
) -> bool {
    !rdp || !tab_ok || rdp_opens_in_tab(session, setting, helper, || true) == RdpOpen::SystemClient
}

/// Whether a session no system RDP client could open goes to the built-in tab. `Err` carries the sentence to add to
/// the launcher's error (None: nothing to add).
fn no_client_fallback(
    session_exists: bool,
    helper: bool,
    tab_supported: Option<Result<(), String>>,
) -> Result<(), Option<String>> {
    if !session_exists {
        return Err(None);
    }
    if !helper {
        return Err(Some(tr!(
            "MyXterm's own RDP engine ({engine}) isn't installed next to the app either.",
            engine = myxterm_rdp::ENGINE_NAME
        )));
    }
    match tab_supported {
        Some(Ok(())) => Ok(()),
        Some(Err(m)) => Err(Some(m)),
        None => Err(None),
    }
}

/// Serializes the desktop tests that install environment labels (they are process-wide and tests run in parallel).
#[cfg(test)]
pub(crate) fn labels_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    /// Issue #391: every row of a pane's right-click menu is a real command (label, icon and shortcut come from it),
    /// the row ids are unique, and no separator is first, last or doubled.
    #[test]
    fn the_pane_menu_rows_are_real_commands() {
        let cmds = crate::palette::commands();
        let mut ids = std::collections::HashSet::new();
        for (cmd, row) in PANE_MENU.iter().flatten() {
            assert!(cmds.iter().any(|c| c.id == *cmd), "{cmd} is not a command");
            assert!(ids.insert(*row), "{row} twice");
        }
        assert!(PANE_MENU.first().is_some_and(Option::is_some));
        assert!(PANE_MENU.last().is_some_and(Option::is_some));
        // MENU_GROUPS_R1 M2: what ends or destroys something has no neighbour in its group.
        for (i, row) in PANE_MENU.iter().enumerate() {
            if row.is_some_and(|(id, _)| ["a-clear", "a-close"].contains(&id)) {
                assert!(i == 0 || PANE_MENU[i - 1].is_none());
                assert!(PANE_MENU.get(i + 1).is_none_or(Option::is_none));
            }
        }
        assert!(
            PANE_MENU
                .windows(2)
                .all(|w| w[0].is_some() || w[1].is_some())
        );
    }

    /// BUG-089: every kind of saved session counts for the credential it signs in with (the report: a Telnet
    /// session), and a proxy password is a use too; a session counts once per credential.
    #[test]
    fn credential_usage_counts_every_kind_and_the_proxy() {
        let with = |kind: Kind, cred: Option<&str>, proxy: Option<&str>| {
            let mut e = Entry {
                kind,
                credential: cred.map(str::to_string),
                ..Entry::default()
            };
            e.ssh.proxy = proxy.map(|p| myxterm_sessions::Proxy {
                kind: myxterm_sessions::ProxyKind::Socks5,
                host: "proxy.lab.example".into(),
                port: 1080,
                username: None,
                credential: Some(p.into()),
            });
            e
        };
        let mut behind = with(Kind::Rdp, Some("c-b"), None);
        behind.desktop.gateway = Some(myxterm_sessions::RdpGateway {
            credential: Some("c-g".into()),
            ..Default::default()
        });
        let entries = [
            behind,
            with(Kind::Telnet, Some("c-a"), None),
            with(Kind::Ssh, Some("c-a"), Some("c-p")),
            with(Kind::Serial, Some("c-a"), None),
            with(Kind::Rdp, Some("c-b"), None),
            with(Kind::Ssh, Some("c-p"), Some("c-p")),
            with(Kind::Local, None, None),
        ];
        let m = super::credential_usage_of(&entries);
        assert_eq!(m.get("c-a"), Some(&3));
        assert_eq!(m.get("c-b"), Some(&2));
        assert_eq!(m.get("c-g"), Some(&1));
        assert_eq!(m.get("c-p"), Some(&2), "once per session");
        assert_eq!(m.len(), 4);
        // The counts are taken again whenever the sessions file changes, before the next draw, and reach an open
        // Credentials tab as well as the sign-in cards.
        let src = include_str!("workspace.rs");
        let code = src.split("\n#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let sync = &code[code.find("fn sync_safety(").unwrap()..];
        assert!(
            sync[..sync.find("\n    }\n").unwrap()].contains("self.sync_credential_usage(cx);")
        );
        let usage = &code[code.find("fn sync_credential_usage(").unwrap()..];
        let usage = &usage[..usage.find("\n    }\n").unwrap()];
        assert!(usage.contains("s.revision()") && usage.contains("v.set_usage("));
    }

    /// REG-126 (BUG-072): open panes are looked at again exactly when something their PROD state derives from
    /// changed: the saved sessions' revision, or the installed labels (any install, even of equal labels), and the
    /// look happens after every workspace change and before every draw, for terminal panes, their file views and
    /// RDP tabs.
    #[test]
    fn open_panes_are_rebound_when_sessions_or_labels_change() {
        use myxterm_sessions::env_labels::{self, EnvLabels};
        let _labels = super::labels_test_lock();
        let seen = super::SafetySeen {
            store: 7,
            imported: 0,
            labels: env_labels::installed(),
        };
        assert!(seen.is(7, 0, &env_labels::installed()));
        assert!(
            !seen.is(8, 0, &env_labels::installed()),
            "a session was edited"
        );
        assert!(!seen.is(7, 1, &env_labels::installed()));
        env_labels::install(EnvLabels::default());
        assert!(
            !seen.is(7, 0, &env_labels::installed()),
            "labels were installed"
        );

        let src = include_str!("workspace.rs");
        let code = src.split("\n#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let body = |name: &str| -> &str {
            let start = code
                .find(&format!("fn {name}("))
                .unwrap_or_else(|| panic!("fn {name}"));
            &code[start..start + code[start..].find("\n    }\n").expect("end")]
        };
        // Issue #342 (M1, R4): after every change of the workspace, not while drawing it.
        assert!(code.contains("cx.observe_self(|ws, cx| ws.after_change(cx))"));
        let hooks = include_str!("hub_route.rs");
        let after = &hooks[hooks.find("fn after_change(").expect("after_change")..];
        assert!(after[..after.find("\n    }\n").expect("end")].contains("self.sync_safety(cx);"));
        assert!(
            include_str!("env_labels_page.rs").contains("self.sync_safety(cx);"),
            "a label change reaches open panes at once"
        );
        let sync = body("sync_safety");
        assert!(sync.contains("s.revision()") && sync.contains("env_labels::installed()"));
        assert!(sync.contains("self.rebind_open(cx);"));
        let rebind = body("rebind_open");
        for part in [
            "bound.now(entry.as_deref())",
            "v.rebind_safety(next.prod, next.env, cx);",
            "v.set_saved_password(saved);",
            "f.set_environment(env, cx)",
            "l.became_prod();",
            "Tab::Rdp(v)",
            "Tab::Vnc(v)",
            "v.set_entry(&entry, cx)",
        ] {
            assert!(rebind.contains(part), "{part}");
        }
        // Multi-input asks the saved session itself at every keystroke, so it never had a copy to go stale.
        assert!(body("pane_is_prod").contains("self.session_is_prod("));
        assert!(body("session_is_prod").contains("self.session_env("));
        assert!(body("session_env").contains("self.entry_by_id(id)"));
    }

    /// REG-126: an RDP tab's and a file connection's PROD rules follow the environment they are given.
    #[test]
    fn safety_is_the_sessions_state_now() {
        use super::Safety;
        use myxterm_sessions::Entry;
        let _labels = super::labels_test_lock();
        let mut e = Entry {
            id: "s-1".into(),
            environment: Some("staging".into()),
            ..Entry::default()
        };
        let bound = Safety::of(&e);
        assert_eq!(
            bound,
            Safety {
                prod: false,
                env: Some("staging".into())
            }
        );
        assert_eq!(bound.now(Some(&e)), None);
        e.environment = Some(" PROD ".into());
        let prod = bound.now(Some(&e)).expect("changed");
        assert!(prod.prod);
        // Only the name changed (staging to lab): the strip follows, the guards stay off.
        e.environment = Some("lab".into());
        assert_eq!(
            bound.now(Some(&e)),
            Some(Safety {
                prod: false,
                env: Some("lab".into())
            })
        );
        assert_eq!(prod.now(Some(&e)).map(|s| s.prod), Some(false), "and back");
        e.environment = None;
        assert_eq!(prod.now(Some(&e)), Some(Safety::default()));
        assert_eq!(prod.now(None), None, "a missing session keeps its guards");
    }

    /// REG-127 (BUG-073): which remote desktops would leave MyXterm, decided without looking for a client.
    #[test]
    fn remote_desktops_that_leave_the_app_are_known_without_probing() {
        use super::desktop_leaves_app;
        use crate::app_settings::RdpClient::{Builtin, System};
        // Not RDP: leaves (VNC is decided by `vnc_opens_in_tab`, below).
        assert!(desktop_leaves_app(false, None, Builtin, true, true));
        // RDP in a tab: the session says so, or Settings with the engine installed.
        assert!(!desktop_leaves_app(true, Some(true), System, true, true));
        assert!(!desktop_leaves_app(true, None, Builtin, true, true));
        // The session or Settings choose the system client, or there is no engine.
        assert!(desktop_leaves_app(true, Some(false), Builtin, true, true));
        assert!(desktop_leaves_app(true, None, System, true, true));
        assert!(desktop_leaves_app(true, None, Builtin, false, true));
        // A tunnelled session can't be dialled from a tab: the system client opens it.
        assert!(desktop_leaves_app(true, Some(true), Builtin, true, false));
    }

    /// VNC-UI-R4 M7, review VNC-VIEW-R1 M5: the tab only with Settings on Built-in and no session choosing the
    /// system app (a session's choice never gets around the setting); it needs the engine and a direct route.
    #[test]
    fn where_a_vnc_session_opens() {
        use super::{VncOpen, vnc_opens_in_tab};
        use crate::app_settings::VncClient::{Builtin, System};
        assert_eq!(
            vnc_opens_in_tab(None, System, true),
            VncOpen::SystemClient,
            "the default"
        );
        assert_eq!(vnc_opens_in_tab(None, Builtin, true), VncOpen::Tab);
        assert_eq!(vnc_opens_in_tab(Some(true), Builtin, true), VncOpen::Tab);
        assert_eq!(
            vnc_opens_in_tab(Some(true), System, true),
            VncOpen::SystemClient,
            "the session can't get around the setting"
        );
        assert_eq!(
            vnc_opens_in_tab(Some(false), Builtin, true),
            VncOpen::SystemClient
        );
        assert_eq!(
            vnc_opens_in_tab(Some(true), Builtin, false),
            VncOpen::SystemClient,
            "no engine"
        );
        // Step 6: a tunnelled session has no path of its own here any more; the tab runs its tunnel.
        let src = include_str!("workspace.rs");
        assert!(!src.contains(&["Tunnel", "NotYet"].concat()));
    }

    /// Discussion #86: a custom label is drawn in its own colour with the quiet list marker; a production-like one
    /// is PROD everywhere (red plate, red edge, the PROD test), and its own name is shown, never upper-cased.
    #[test]
    fn custom_labels_take_their_colour_and_production_like_ones_are_prod() {
        use myxterm_sessions::env_labels::{self, EnvColour, EnvLabel, EnvLabels};
        let _labels = super::labels_test_lock();
        // Names no other test uses (the installed labels are process-wide).
        let (calm, prodlike) = ("Zz Calm Label", "Zz Prod Label");
        let labels = EnvLabels::new(vec![
            EnvLabel {
                name: calm.into(),
                colour: EnvColour::Violet,
                production_like: false,
            },
            EnvLabel {
                name: prodlike.into(),
                colour: EnvColour::Orange,
                production_like: true,
            },
        ])
        .unwrap();
        assert_eq!(super::list_mark(Some(calm)), super::ListMark::Label);
        env_labels::install(labels);
        let style = super::env_style(Some(" zz calm label "));
        assert!(matches!(
            style,
            Some((color::ENV_VIOLET, super::Pattern::Dotted))
        ));
        assert_eq!(
            super::list_mark(Some(calm)),
            super::ListMark::Square(color::ENV_VIOLET)
        );
        assert_eq!(super::env_label("ZZ CALM LABEL"), calm);
        assert!(super::card_edge(Some(calm)).is_none());
        assert!(matches!(
            super::env_style(Some(prodlike)),
            Some((color::PROD, super::Pattern::Solid))
        ));
        assert_eq!(super::list_mark(Some(prodlike)), super::ListMark::Plate);
        assert_eq!(super::card_edge(Some(prodlike)), Some(color::PROD_MARK));
        assert!(myxterm_sessions::is_prod_env(prodlike));
        assert_eq!(
            super::most_severe_env(
                [Some(calm.to_string()), Some(prodlike.to_string())].into_iter()
            ),
            Some(prodlike.to_string())
        );
        env_labels::install(EnvLabels::default());
        assert_eq!(super::list_mark(Some(calm)), super::ListMark::Label);
        assert!(!myxterm_sessions::is_prod_env(prodlike));
    }

    /// RC1 S7.04: Tab / Shift+Tab are workspace bindings (FocusNextControl / FocusPrevControl) that run before key
    /// handlers, so the close sheet must take those actions itself to move between Cancel and Close.
    #[test]
    fn the_close_sheet_takes_tab_and_shift_tab() {
        let src = include_str!("workspace.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let sheet = code
            .split("fn close_box(&self")
            .nth(1)
            .and_then(|b| b.split("\n    fn ").next())
            .expect("fn close_box");
        assert!(sheet.contains("_: &FocusNextControl"));
        assert!(sheet.contains("_: &FocusPrevControl"));
        // Cancel is selected first; Enter presses the selected button only.
        assert!(sheet.contains("if ws.close_on_confirm {"));
    }

    /// REG-015: the note after a crash says where the report is and that nothing was sent; it promises nothing else.
    #[test]
    fn the_crash_note_names_the_report_and_says_nothing_was_sent() {
        let p = std::path::Path::new("/data/logs/crash-reports/crash-20261202T101112Z-1-0.txt");
        let t = super::crash_text(p);
        assert!(
            t.starts_with("MyXterm closed unexpectedly last time."),
            "{t}"
        );
        assert!(t.contains("crash-20261202T101112Z-1-0.txt"));
        assert!(t.contains("on this computer"));
        assert!(t.ends_with("Nothing was sent anywhere."));
    }

    #[test]
    fn rdp_open_rule() {
        use crate::app_settings::RdpClient::{Builtin, System};
        let never = || -> bool { panic!("system client probed") };
        // The session's own choice wins, whatever is installed.
        assert_eq!(
            rdp_opens_in_tab(Some(true), System, false, never),
            RdpOpen::Tab
        );
        assert_eq!(
            rdp_opens_in_tab(Some(false), Builtin, true, never),
            RdpOpen::SystemClient
        );
        // Settings > RDP client > Built-in (the default): a tab wherever the engine is installed, whatever system
        // client exists (never probed) ...
        assert_eq!(rdp_opens_in_tab(None, Builtin, true, never), RdpOpen::Tab);
        // ... and the system client where it isn't.
        assert_eq!(
            rdp_opens_in_tab(None, Builtin, false, never),
            RdpOpen::SystemClient
        );
        // System app: the system client if there is one ...
        assert_eq!(
            rdp_opens_in_tab(None, System, true, || true),
            RdpOpen::SystemClient
        );
        // ... else a tab, but only with the engine installed (else the launcher's "install ..." message).
        assert_eq!(
            rdp_opens_in_tab(None, System, true, || false),
            RdpOpen::TabNoSystemClient
        );
        assert_eq!(
            rdp_opens_in_tab(None, System, false, never),
            RdpOpen::SystemClient
        );
    }

    /// Discussion #89: "No app on this Mac opens .rdp files" is only the final answer when the built-in engine
    /// can't open the session either, and then the message says why.
    #[test]
    fn a_missing_system_rdp_client_falls_back_to_the_tab() {
        assert_eq!(no_client_fallback(true, true, Some(Ok(()))), Ok(()));
        let no_engine = no_client_fallback(true, false, Some(Ok(()))).unwrap_err();
        assert!(no_engine.is_some_and(|m| m.contains(myxterm_rdp::ENGINE_NAME)));
        // A tunnelled session can't use the tab yet: its reason is shown.
        assert_eq!(
            no_client_fallback(true, true, Some(Err("tunnel".into()))),
            Err(Some("tunnel".into()))
        );
        // The session was deleted meanwhile.
        assert_eq!(no_client_fallback(false, true, None), Err(None));
    }

    use super::*;

    /// VAULT_R1 §5: "Remember this password" writes the secret to the OS store only; the sessions file gets the
    /// credential id (one update) and no file under the data folder ever holds the secret.
    #[test]
    fn a_remembered_password_is_assigned_by_id_and_never_written_to_a_file() {
        const CANARY: &str = "CANARY-remember-7f3a-never-on-disk";
        let dir =
            std::env::temp_dir().join(format!("myxterm-remember-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let mut sessions = Store::load(dir.join("sessions.toml")).expect("sessions");
        let id = sessions
            .add(Entry {
                name: "db1".into(),
                host: "db1.lab.example".into(),
                user: Some("ops".into()),
                ..Entry::default()
            })
            .expect("add");
        let mut creds = myxterm_vault::CredentialStore::load(
            dir.join("credentials.toml"),
            myxterm_vault::MemoryStore::new(),
        )
        .expect("creds");
        let held = myxterm_vault::remember::Held::new(
            myxterm_vault::Secret::from_slice(CANARY.as_bytes()),
            Some("ops"),
            "db1.lab.example",
            "ops@db1.lab.example",
            false,
        );
        let (cred, _) = held.store(&mut creds).expect("store");
        crate::rdp_view::assign_credential(&mut sessions, &id, &cred).expect("assign");
        let reloaded = Store::load(dir.join("sessions.toml")).expect("reload");
        assert_eq!(
            reloaded.get(&id).and_then(|e| e.credential.clone()),
            Some(cred.clone())
        );
        // The secret is in the (memory) OS store only.
        assert_eq!(
            creds
                .release_for_host(&cred, "db1.lab.example")
                .expect("release")
                .secret
                .expose(),
            CANARY.as_bytes()
        );
        for f in std::fs::read_dir(&dir).expect("ls").flatten() {
            let bytes = std::fs::read(f.path()).expect("read");
            assert!(
                !bytes.windows(CANARY.len()).any(|w| w == CANARY.as_bytes()),
                "{} holds the secret",
                f.path().display()
            );
        }
        assert!(matches!(
            crate::rdp_view::assign_credential(&mut sessions, "missing", &cred),
            Err(e) if e.contains("no longer exists")
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Telnet / serial: "Send saved password" is offered only for a flagged, keychain-stored login password, and
    /// the scope host is the Telnet host or the serial device name.
    #[test]
    fn saved_password_offer_and_scope_host() {
        let telnet = Entry {
            kind: Kind::Telnet,
            host: " sw1.lab ".into(),
            ..Entry::default()
        };
        assert_eq!(
            crate::terminal_view::saved_password_host(&telnet).as_deref(),
            Some("sw1.lab")
        );
        let mut serial = Entry {
            kind: Kind::Serial,
            ..Entry::default()
        };
        serial.serial.port = "/dev/ttyUSB0".into();
        assert_eq!(
            crate::terminal_view::saved_password_host(&serial).as_deref(),
            Some("serial:ttyUSB0")
        );
        serial.serial.port = "COM3".into();
        assert_eq!(
            crate::terminal_view::saved_password_host(&serial).as_deref(),
            Some("serial:COM3")
        );
        let ssh = Entry {
            host: "db1".into(),
            ..Entry::default()
        };
        assert!(crate::terminal_view::saved_password_host(&ssh).is_none());
        assert_eq!(
            crate::terminal_view::saved_password_bytes(b"pw"),
            b"pw\r".to_vec()
        );
    }

    /// SSH_PROXIES_R1 B2: a proxy session that fails validation never becomes a direct target; other broken entries
    /// keep the old display fallback.
    #[test]
    fn an_invalid_proxy_session_never_opens_directly() {
        let mut e = myxterm_sessions::entry("db", "db.example", Some("ops"), None);
        e.ssh.engine = myxterm_sessions::Engine::System;
        let bad_proxy = |e: &mut Entry| {
            e.ssh.proxy = Some(myxterm_sessions::Proxy {
                kind: myxterm_sessions::ProxyKind::Socks5,
                host: "$(bad)".into(),
                port: 1080,
                username: None,
                credential: None,
            })
        };
        let cases: [fn(&mut Entry); 3] = [
            bad_proxy,
            |e| e.ssh.proxy_command = vec!["-oProxyCommand=x".into()],
            |e| {
                e.ssh.proxy_command = vec!["nc".into(), "%h".into()];
                e.jump = Some("bastion.example".into());
            },
        ];
        for f in cases {
            let mut x = e.clone();
            f(&mut x);
            // The App Store edition has the one engine that combines a proxy with jump hosts, and refuses the program.
            let err = target_from_entry(&x)
                .and_then(|t| {
                    assert!(crate::edition::STORE && t.has_proxy(), "{t:?}");
                    t.builtin(Some("me")).map(|_| ())
                })
                .unwrap_err();
            assert!(err.to_lowercase().contains("proxy"), "{err}");
        }
        // No proxy: the plain fallback stays (its error shows in the editor).
        let mut x = e.clone();
        x.ssh.keepalive_secs = Some(0);
        let t = target_from_entry(&x).unwrap();
        assert!(!t.has_proxy());
    }

    /// R3 T6: a local tab is named after its working directory, stably.
    #[test]
    fn local_tab_titles_use_the_last_directory_component() {
        let home = Some("/Users/ops");
        assert_eq!(dir_label("/Users/ops/src/myxterm", home), "myxterm");
        assert_eq!(dir_label("/Users/ops/src/myxterm/", home), "myxterm");
        assert_eq!(dir_label("/Users/ops", home), "~");
        assert_eq!(dir_label("/Users/ops/", home), "~");
        assert_eq!(dir_label("/", home), "/");
        assert_eq!(dir_label("/var/log", None), "log");
        assert_eq!(dir_label("/Users/ops", None), "ops");
    }

    #[test]
    fn every_kind_has_its_own_embedded_glyph() {
        use gpui::AssetSource;
        use myxterm_sessions::Kind::*;
        // Listing every variant through a match keeps this test exhaustive when a kind is added.
        let all = [Ssh, Local, Serial, Telnet, Rdp, Vnc, Mosh, Web, Ftp, S3];
        for k in all {
            match k {
                Ssh | Local | Serial | Telnet | Rdp | Vnc | Mosh | Web | Ftp | S3 => {}
            }
        }
        let names: Vec<&str> = all.iter().map(|k| kind_icon(*k)).collect();
        for (i, n) in names.iter().enumerate() {
            assert!(
                n.starts_with("kind-"),
                "{n}: kind glyphs are their own family"
            );
            assert!(!names[..i].contains(n), "{n} is shared by two kinds");
            assert!(
                crate::assets::Assets
                    .load(&format!("icons/{n}.svg"))
                    .expect("load")
                    .is_some(),
                "{n} is not embedded"
            );
        }
        assert_eq!(kind_note(Telnet), Some("Telnet · not encrypted"));
        assert_eq!(kind_note(Ssh), None);
    }

    #[test]
    fn a_split_tab_carries_its_most_severe_environment() {
        let envs = |v: &[Option<&str>]| v.iter().map(|e| e.map(str::to_string)).collect::<Vec<_>>();
        // Lab focused on the left, PROD unfocused on the right: the tab still says PROD (PREMIUM_R3 T2).
        assert_eq!(
            most_severe_env(envs(&[Some("lab"), Some("prod")]).into_iter()).as_deref(),
            Some("prod")
        );
        assert_eq!(
            most_severe_env(envs(&[None, Some("staging"), Some("lab")]).into_iter()).as_deref(),
            Some("staging")
        );
        assert_eq!(
            most_severe_env(envs(&[Some("dmz"), Some("lab")]).into_iter()).as_deref(),
            Some("lab")
        );
        assert_eq!(most_severe_env(envs(&[None, None]).into_iter()), None);
        assert_eq!(
            most_severe_env(envs(&[Some("production")]).into_iter()).as_deref(),
            Some("production")
        );
    }

    #[test]
    fn files_take_the_environment_of_their_own_pane_not_the_tab() {
        // APP_REVIEW_R1 #1: the tab's environment is the most severe across its panes, which is right for the tab bar
        // and wrong for one pane's Files connection.
        let src = code(include_str!("workspace.rs"));
        let start = src
            .find("fn ensure_files_for(")
            .expect("ensure_files_for exists");
        let body = &src[start..start + src[start..].find("\n    }\n").expect("end of fn")];
        assert!(
            !body.contains("tab_env("),
            "Files must not use the tab's aggregate environment"
        );
        assert!(
            body.contains("session_env(p.session"),
            "Files use the matching pane's own session"
        );
    }

    /// A source file without its test module (so a needle in a test never matches itself).
    fn code(src: &'static str) -> &'static str {
        src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src)
    }

    /// BUG-212: GPUI paints an outer shadow under the whole element, so the keyboard focus ring filled every control
    /// that has no background of its own (the tick row of the replace-key card: dark text on the accent). A control
    /// built with `focusable` sets its background in every state; all others use `focusable_flat`.
    #[test]
    fn the_focus_ring_never_fills_a_control_without_a_background() {
        assert!(crate::theme::focus_ring().iter().all(|s| !s.inset));
        assert!(crate::theme::focus_ring_inside().iter().all(|s| s.inset));

        fn files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    files(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let mut all = Vec::new();
        files(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut all,
        );
        // Where the outer ring is set by hand: on filled buttons, cards and selected rows only.
        const OUTER_BY_HAND: [(&str, usize); 8] = [
            ("theme.rs", 0),
            ("update_view.rs", 1),
            ("commander.rs", 1),
            ("sidebar_tree.rs", 5),
            ("workspace.rs", 5),
            ("workspaces_view.rs", 5),
            ("agents_grant.rs", 1),
            ("terminal_view.rs", 1),
        ];
        let indent = |l: &str| l.len() - l.trim_start().len();
        let (mut seen, mut bad) = (0, Vec::new());
        for p in all {
            let src = std::fs::read_to_string(&p).unwrap();
            let name = p.file_name().unwrap().to_str().unwrap();
            // The words are built in two parts, so this test doesn't find itself.
            let by_hand = src
                .matches(concat!("shadow(theme::focus_", "ring())"))
                .count()
                + src.matches(concat!("  theme::focus_", "ring()\n")).count();
            let known = OUTER_BY_HAND.iter().find(|(f, _)| *f == name);
            if name != "theme.rs" && by_hand > known.map_or(0, |(_, n)| *n) {
                bad.push(format!("{name}: {by_hand} outer rings set by hand"));
            }
            let lines: Vec<&str> = src.lines().collect();
            for (i, l) in lines.iter().enumerate() {
                if l.contains(concat!("focusable_", "flat(")) {
                    seen += 1;
                }
                // `focusable(base)`: button_kind and the command bar choose by the fill of that state.
                let call = concat!("focusable", "(");
                if !l.contains(call) || l.contains("(base)") || l.contains("contains(") {
                    continue;
                }
                let filled = lines[i + 1..]
                    .iter()
                    .take_while(|m| {
                        m.trim().is_empty()
                            || (indent(m) >= indent(l) && !m.trim_start().starts_with(".child"))
                    })
                    // The control's own chain, not a `.when` block inside it.
                    .any(|m| m.trim_start().starts_with(".bg(") && indent(m) <= indent(l) + 4);
                if !filled {
                    bad.push(format!("{}:{}: {}", p.display(), i + 1, l.trim()));
                }
            }
        }
        assert!(seen > 40, "the check still finds the controls: {seen}");
        assert!(bad.is_empty(), "use focusable_flat: {bad:#?}");
    }

    /// Issue #219 (BUG-104): GPUI draws text that sets no colour of its own in black, which vanished on the Dark and
    /// High contrast planes (the Tunnels page's type chips and autostart caption). The window root gives every text
    /// the theme's TEXT, each tool page sets it again on its own root, and no page draws a hard-coded colour: every
    /// colour is a theme role (`c`, `tint`) or a deliberate literal (`lit`).
    #[test]
    fn text_without_its_own_colour_follows_the_theme() {
        fn root_sets_text(src: &str, from: &str, what: &str) {
            let at = src
                .find(from)
                .unwrap_or_else(|| panic!("{what}: `{from}` not found"));
            let root = &src[at..];
            let root = &root[..root.find(".child(").expect("the root has children")];
            assert!(
                root.contains(".text_color(c(color::TEXT))"),
                "{what}: the root sets no text colour"
            );
        }
        let ws = code(include_str!("workspace.rs"));
        let render = &ws[ws.find("impl Render for Workspace").expect("render")..];
        root_sets_text(render, ".font_family(theme::UI_FONT)", "window root");
        let commander = code(include_str!("commander.rs"));
        let commander = &commander[commander
            .find("impl Render for CommanderView")
            .expect("render")..];
        root_sets_text(commander, ".font_family(theme::UI_FONT)", "commander.rs");
        let pages = [
            (
                "tunnels_view.rs",
                code(include_str!("tunnels_view.rs")),
                "\"tunnels\"",
            ),
            (
                "credentials_view.rs",
                code(include_str!("credentials_view.rs")),
                "\"credentials\"",
            ),
            (
                "keys_view.rs",
                code(include_str!("keys_view.rs")),
                "\"ssh-keys\"",
            ),
            (
                "nettools_view.rs",
                code(include_str!("nettools_view.rs")),
                "\"nettools\"",
            ),
            (
                "run_on_view.rs",
                code(include_str!("run_on_view.rs")),
                "\"run-on\"",
            ),
            ("about.rs", code(include_str!("about.rs")), "\"about-page\""),
        ];
        for (file, src, id) in pages {
            root_sets_text(src, &format!(".id({id})"), file);
        }
        // The Tunnels form's own labels (the regression of #219), in case the page root ever changes.
        let tunnels = code(include_str!("tunnels_view.rs"));
        let chip = &tunnels[tunnels.find("    fn chip(").expect("chip")..];
        let chip = &chip[..chip.find(".child(label.into())").expect("label")];
        assert!(
            chip.contains(".text_color(c(color::TEXT))"),
            "tunnel chips colour their label"
        );
        let others = [
            ("commander.rs", commander),
            ("settings_page.rs", code(include_str!("settings_page.rs"))),
            ("update_view.rs", code(include_str!("update_view.rs"))),
            (
                "workspaces_view.rs",
                code(include_str!("workspaces_view.rs")),
            ),
            (
                "env_labels_page.rs",
                code(include_str!("env_labels_page.rs")),
            ),
            ("import_view.rs", code(include_str!("import_view.rs"))),
            ("backup_page.rs", code(include_str!("backup_page.rs"))),
            ("session_editor.rs", code(include_str!("session_editor.rs"))),
            ("workspace.rs", ws),
        ];
        for (file, src) in pages.iter().map(|(f, s, _)| (*f, *s)).chain(others) {
            for literal in ["rgb(", "rgba(", "hsla(", "::black()", "::white()"] {
                assert!(
                    !src.contains(literal),
                    "{file}: a hard-coded colour (`{literal}`); use a theme role"
                );
            }
        }
    }

    /// The argument lists of every `env_plate(` call in `src`.
    fn env_plate_calls(src: &str) -> Vec<&str> {
        src.match_indices("env_plate(")
            .filter_map(|(at, _)| {
                let rest = &src[at + "env_plate(".len()..];
                rest.find(')').map(|end| &rest[..end])
            })
            .collect()
    }

    /// ENV_COLOUR_R1 §8.2: one list form per environment, chosen by one function every list uses.
    #[test]
    fn lists_draw_prod_as_a_plate_and_everything_else_quietly() {
        for v in ["prod", "production", "PROD", " Production "] {
            assert_eq!(list_mark(Some(v)), ListMark::Plate, "{v}");
        }
        for v in ["staging", "stage", "stg"] {
            assert_eq!(list_mark(Some(v)), ListMark::Square(color::STG_MARK), "{v}");
        }
        for v in ["lab", "dev", "test", "LAB"] {
            assert_eq!(list_mark(Some(v)), ListMark::Square(color::LAB_MARK), "{v}");
        }
        for v in ["dmz", "customer-a"] {
            assert_eq!(list_mark(Some(v)), ListMark::Label, "{v}");
        }
        assert_eq!(list_mark(None), ListMark::Nothing);
        assert_eq!(
            list_mark(Some("  ")),
            ListMark::Nothing,
            "blank = unclassified"
        );

        // Every list goes through `env_marker`; no list draws a tinted `env_plate` any more.
        let lists = [
            ("sidebar_tree.rs", code(include_str!("sidebar_tree.rs"))),
            ("tunnels_view.rs", code(include_str!("tunnels_view.rs"))),
            ("workspace.rs", code(include_str!("workspace.rs"))),
        ];
        for (file, src) in lists {
            assert!(src.contains("env_marker("), "{file} lists use env_marker");
            for args in env_plate_calls(src) {
                assert!(
                    !args.trim_end().ends_with("false"),
                    "{file}: tinted env_plate({args}) in a list; use env_marker"
                );
            }
        }
    }

    /// ENV_COLOUR_R1 §8.3: the filled PROD surfaces are unchanged (strip, tab, palette, confirmations, auth card,
    /// editor header, status bar).
    #[test]
    fn filled_environment_surfaces_are_unchanged() {
        let sites: [(&str, &str, &str); 9] = [
            (
                "identity strip",
                code(include_str!("terminal_view.rs")),
                "crate::workspace::env_plate(&env, true)",
            ),
            (
                "reconnect card",
                code(include_str!("terminal_view.rs")),
                "crate::workspace::env_plate(\"prod\", true)",
            ),
            // The tab's PROD plate was tinted before ENV_COLOUR_R1 and stays exactly as it was; only Tab width Compact
            // (issue #358, the owner's option) draws it as a dot instead.
            (
                "tab",
                code(include_str!("workspace.rs")),
                ".when(prod && !size.dot, |d| {\n                        d.child(plate(\"PROD\".into(), color::PROD, false))\n                    })",
            ),
            // Palette rows: filled for PROD (Enter would connect there).
            (
                "palette",
                code(include_str!("workspace.rs")),
                "env_plate(e, prod)",
            ),
            (
                "close confirmation",
                code(include_str!("workspace.rs")),
                ".when(prod, |d| d.child(env_plate(\"prod\", true)))",
            ),
            (
                "status bar",
                code(include_str!("workspace.rs")),
                "left.child(env_plate(&env, true))",
            ),
            (
                "tree confirmation",
                code(include_str!("sidebar_tree.rs")),
                ".when(prod, |d| d.child(env_plate(\"prod\", true)))",
            ),
            (
                "auth card",
                code(include_str!("auth_card.rs")),
                "crate::workspace::env_plate(\"prod\", true)",
            ),
            (
                "editor header",
                code(include_str!("session_editor.rs")),
                "self.env.as_deref().map(|e| env_plate(e, true))",
            ),
        ];
        for (what, src, needle) in sites {
            assert!(src.contains(needle), "{what}: expected `{needle}`");
        }
    }

    /// ENV_COLOUR_R1 §8.5: the card edge is PROD-only; the group summary lists PROD first.
    #[test]
    fn only_prod_cards_have_an_edge_and_the_summary_leads_with_prod() {
        assert_eq!(card_edge(Some("prod")), Some(color::PROD_MARK));
        assert_eq!(card_edge(Some("production")), Some(color::PROD_MARK));
        for v in [Some("staging"), Some("lab"), Some("dmz"), None] {
            assert_eq!(card_edge(v), None, "{v:?}");
        }
        let host = |name: &str, env: Option<&str>| {
            let mut e = myxterm_sessions::entry(name, "192.0.2.1", None, None);
            e.environment = env.map(str::to_string);
            e
        };
        // DC-West read "4 staging · 1 prod" before.
        let west = [
            host("api-gw-1", Some("staging")),
            host("api-gw-2", Some("staging")),
            host("dmz-1", Some("dmz")),
            host("k8s-node-04", Some("prod")),
            host("lab-1", Some("lab")),
            host("mosh-edge", Some("stg")),
            host("plain", None),
        ];
        let words: Vec<(String, usize)> = env_summary(&west)
            .into_iter()
            .map(|(w, _, n)| (w, n))
            .collect();
        assert_eq!(
            words,
            [
                ("prod".to_string(), 1),
                ("staging".to_string(), 3),
                ("lab".to_string(), 1),
                ("dmz".to_string(), 1)
            ]
        );
    }
}

/// Under the close sheet of a non-PROD close (issue #227).
fn close_setting_hint() -> &'static str {
    tr!(
        "To close without this question: Settings > Terminal > Confirm closing live sessions (PROD always asks)."
    )
}

/// The Hosts page as a user sees it: the real workspace in GPUI's test window, with saved sessions in a throw-away
/// profile (HOME and the config folders of the test process point at a temporary directory; nextest runs each test
/// in its own process).
#[cfg(test)]
pub(crate) mod hosts_ui_tests {
    use super::*;
    use gpui::{
        Modifiers, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase, VisualTestContext,
    };

    /// The environment variable that marks the child process running in a throw-away profile.
    const PROFILE: &str = "MYXTERM_TEST_PROFILE";

    /// Runs test `name` of this binary in a child process whose home and config folders are a fresh temporary
    /// directory, so the workspace reads nothing of the user's own profile and writes nothing into it.
    pub(crate) fn in_profile(name: &str) {
        in_profile_with(name, &[]);
    }

    /// [`in_profile`], with more variables for the child.
    pub(crate) fn in_profile_with(name: &str, vars: &[(&str, &str)]) {
        // Two tests of the same last name run side by side: each has a folder of its own.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let leaf = name.rsplit("::").next().unwrap_or(name);
        let dir = std::env::temp_dir().join(format!(
            "myxterm-hosts-ui-{}-{n}-{leaf}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp profile");
        // To a file: a pipe would also wait for every program the test started and left behind.
        let log = dir.with_extension("log");
        let file = std::fs::File::create(&log).expect("a log");
        let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"))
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
            .envs(vars.iter().copied())
            .stdin(std::process::Stdio::null())
            .stdout(file.try_clone().expect("the log twice"))
            .stderr(file)
            .spawn()
            .expect("run the test in a child process");
        let since = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().expect("the child's end") {
                break Ok(status);
            }
            if since.elapsed() > PROFILE_DEADLINE {
                let at = where_it_waits(child.id());
                let _ = child.kill();
                let _ = child.wait();
                break Err(at);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let text = std::fs::read(&log).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_dir_all(&dir);
        match status {
            Ok(status) => assert!(
                status.success() && text.contains("1 passed"),
                "{name} ({status:?}):\n{text}"
            ),
            Err(at) => panic!("{name} didn't end in {PROFILE_DEADLINE:?}:\n{at}\n{text}"),
        }
    }

    /// Longer than any of them takes on a busy runner.
    const PROFILE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

    /// What each thread of process `pid` waits for (Linux; elsewhere nothing).
    fn where_it_waits(pid: u32) -> String {
        let mut out = String::new();
        let tasks = std::fs::read_dir(format!("/proc/{pid}/task"));
        for t in tasks.into_iter().flatten().flatten() {
            for what in ["comm", "wchan", "syscall"] {
                let text = std::fs::read_to_string(t.path().join(what)).unwrap_or_default();
                out.push_str(text.trim());
                out.push(' ');
            }
            out.push('\n');
        }
        out
    }

    pub(super) fn profile(sessions: usize) {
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
        for i in 0..sessions {
            store
                .add(Entry {
                    name: format!("imported-{i:03}"),
                    host: format!("10.0.{}.{}", i / 200, i % 200 + 1),
                    folder: vec![format!("Imported {}", i / 100)],
                    ..Entry::default()
                })
                .expect("add");
        }
    }

    pub(crate) fn open(
        cx: &mut TestAppContext,
        sessions: usize,
    ) -> (Entity<Workspace>, &mut VisualTestContext) {
        profile(sessions);
        let (ws, cx) = cx.add_window_view(Workspace::new);
        cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
        cx.run_until_parked();
        (ws, cx)
    }

    #[test]
    fn demo_mode_starts_with_an_empty_folder() {
        in_profile_with(
            "workspace::hosts_ui_tests::demo_folder_child",
            &[("MYXTERM_DEMO", "1")],
        );
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by demo_mode_starts_with_an_empty_folder"]
    fn demo_folder_child(cx: &mut TestAppContext) {
        // What an earlier run with this process number can have left.
        let dir = std::env::temp_dir().join(format!("myxterm-demo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        std::fs::write(dir.join("sessions.toml.bak"), "version = 1").expect("leftover");
        let (ws, cx) = open(cx, 0);
        assert!(ws.read_with(cx, |ws, _| ws.store.is_some()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_empty_hosts_page_connects_and_imports() {
        in_profile("workspace::hosts_ui_tests::empty_page_child");
    }

    /// Usability review 2026-12-25, finding 7: with no session saved, the page starts with the box to type a host into,
    /// and one Import tile offers every program MyXterm reads.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_empty_hosts_page_connects_and_imports"]
    fn empty_page_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let click = |id: &'static str, cx: &mut VisualTestContext| {
            let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} drawn"));
            assert!(at.right() <= px(1024.0), "{id} inside the window");
            cx.simulate_click(at.center(), Modifiers::none());
            cx.run_until_parked();
        };
        click("first-connect", cx);
        ws.update(cx, |ws, cx| {
            assert!(ws.palette.is_some(), "the one box is open");
            ws.palette = None;
            cx.notify();
        });
        cx.run_until_parked();
        click("first-import", cx);
        ws.update(cx, |ws, _| {
            let menu = ws.menu.as_ref().expect("the import menu");
            assert!(matches!(menu.target, MenuTarget::Import));
        });
    }

    /// BUG-301, REG-305: a waiting VNC tab connects as VNC, never in the RDP view with its password card, and the other
    /// kinds on the same path open as what they are.
    #[test]
    fn a_waiting_tab_connects_in_its_own_protocol() {
        // Files that are there and can't be started: a tab is made and nothing is dialled.
        let engine = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        in_profile_with(
            "workspace::hosts_ui_tests::own_protocol_child",
            &[
                ("MYXTERM_VNC_ENGINE", engine),
                ("MYXTERM_RDP_ENGINE", engine),
            ],
        );
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_waiting_tab_connects_in_its_own_protocol"]
    fn own_protocol_child(cx: &mut TestAppContext) {
        use myxterm_sessions::workspaces::{SavedPane, SavedTab, SavedWorkspace};
        let (ws, cx) = open(cx, 0);
        cx.executor().allow_parking();
        let kinds = [
            ("vnc", Kind::Vnc),
            ("rdp", Kind::Rdp),
            ("telnet", Kind::Telnet),
            ("serial", Kind::Serial),
            ("ftp", Kind::Ftp),
            ("s3", Kind::S3),
            ("web", Kind::Web),
        ];
        ws.update(cx, |ws, _| {
            let store = ws.store.as_mut().expect("store");
            for (name, kind) in kinds {
                let mut e = Entry {
                    name: name.into(),
                    host: "127.0.0.1".into(),
                    port: Some(1),
                    kind,
                    ..Entry::default()
                };
                match kind {
                    Kind::Rdp => e.desktop.embed = Some(true),
                    Kind::Serial => {
                        e.port = None;
                        e.host = String::new();
                        e.serial.port = "/dev/myxterm-no-such-port".into();
                    }
                    Kind::S3 => {
                        e.user = Some("KEYID".into());
                        e.s3.service = myxterm_sessions::s3::S3Service::Custom;
                        e.s3.region = "lab".into();
                    }
                    Kind::Web => {
                        e.port = None;
                        e.web.url = "http://127.0.0.1:1/".into();
                    }
                    Kind::Ssh | Kind::Local | Kind::Telnet | Kind::Mosh | Kind::Vnc | Kind::Ftp => {
                    }
                }
                store.add(e).expect(name);
            }
        });
        let shown = |t: &Tab| match t {
            Tab::Vnc(_) => "vnc",
            Tab::Rdp(_) => "rdp",
            Tab::Terminal(_) => "terminal",
            Tab::Commander(_) => "files",
            Tab::Web(_) => "web",
            Tab::Cold(_) => "waiting",
            _ => "another",
        };
        let want = [
            "vnc", "rdp", "terminal", "terminal", "files", "files", "web",
        ];
        let settle = |cx: &mut VisualTestContext| {
            for _ in 0..4 {
                cx.executor()
                    .advance_clock(std::time::Duration::from_secs(11));
                cx.run_until_parked();
            }
        };
        let of_session = |cx: &mut VisualTestContext, id: &str| -> Vec<&'static str> {
            ws.read_with(cx, |ws, cx| {
                (ws.tabs.iter())
                    .filter(|t| {
                        ws.saved_tab_of(t, true, cx)
                            .is_some_and(|s| s.panes[0].session.as_deref() == Some(id))
                    })
                    .map(shown)
                    .collect()
            })
        };
        let clear = |cx: &mut VisualTestContext| {
            ws.update_in(cx, |ws, window, cx| {
                while ws.tabs.len() > 1 {
                    let key = ws.tabs[1].key();
                    ws.remove_tab(1);
                    ws.forget_tab(key);
                }
                ws.wsp.queue = Default::default();
                ws.activate(0, window, cx);
            });
            cx.run_until_parked();
        };
        let ids: Vec<String> = ws.read_with(cx, |ws, _| {
            (kinds.iter())
                .map(|(name, _)| {
                    (ws.saved_entries().iter())
                        .find(|e| e.name == *name)
                        .expect("saved")
                        .id
                        .clone()
                })
                .collect()
        });
        let check = |route: &str, cx: &mut VisualTestContext| {
            settle(cx);
            for ((id, want), (name, _)) in ids.iter().zip(want).zip(kinds) {
                assert_eq!(of_session(cx, id), [want], "{route}: {name}");
            }
        };

        // The VNC tab in front has started, without another click.
        let front_vnc_dialled = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                (ws.tabs.iter()).any(|t| match t {
                    Tab::Vnc(v) => v.read(cx).shown_and_dialled(),
                    _ => false,
                })
            })
        };
        // `--session`, each on its own.
        for (name, _) in kinds {
            let r = crate::cli::parse(["--session".to_string(), name.to_string()]);
            ws.update_in(cx, |ws, window, cx| ws.open_asked(&r, window, cx));
            settle(cx);
            if name == "vnc" {
                assert!(front_vnc_dialled(cx), "--session");
            }
        }
        check("--session", cx);
        clear(cx);

        // A workspace whose tabs wait: "Connect all", then the card's own Connect.
        let saved = SavedWorkspace {
            tabs: (ids.iter().zip(kinds))
                .map(|(id, (name, _))| SavedTab {
                    panes: vec![SavedPane::session(id, name, None)],
                    ..SavedTab::default()
                })
                .collect(),
            ..SavedWorkspace::default()
        };
        ws.update_in(cx, |ws, window, cx| {
            ws.add_cold_tabs(&saved, true, false, window, cx);
        });
        assert_eq!(of_session(cx, &ids[0]), ["waiting"]);
        ws.update_in(cx, |ws, window, cx| ws.connect_all_eligible(window, cx));
        check("Connect all", cx);
        clear(cx);
        ws.update_in(cx, |ws, window, cx| {
            ws.add_cold_tabs(&saved, true, false, window, cx);
        });
        for id in ids[..2].iter().rev() {
            ws.update_in(cx, |ws, window, cx| {
                let i = (ws.tabs.iter())
                    .position(|t| matches!(t, Tab::Cold(c) if c.has_session(id)))
                    .expect("waits");
                ws.activate(i, window, cx);
                ws.connect_cold(i, crate::workspace::workspaces_view::Why::Asked, window, cx);
            });
        }
        settle(cx);
        assert_eq!(of_session(cx, &ids[0]), ["vnc"], "its own Connect");
        assert!(front_vnc_dialled(cx), "its own Connect");
        assert_eq!(of_session(cx, &ids[1]), ["rdp"], "its own Connect");
        clear(cx);

        // Connected at once when it is opened, as a restored window can be.
        ws.update_in(cx, |ws, window, cx| {
            ws.add_cold_tabs(&saved, true, true, window, cx);
        });
        check("restored", cx);
    }

    #[test]
    fn the_command_line_opens_what_it_names() {
        in_profile("workspace::hosts_ui_tests::command_line_child");
    }

    /// Discussion #464: a named session opens and connects like a click, PROD waits for Connect, nothing is guessed,
    /// and such a MyXterm leaves the last session alone. The Hosts page lists workspaces; Recent can be taken away.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_command_line_opens_what_it_names"]
    fn command_line_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 12);
        cx.executor().allow_parking();
        ws.update(cx, |ws, _| {
            let store = ws.store.as_mut().expect("store");
            for (folder, name, env) in [
                ("Lab", "web", None),
                ("Prod", "web", Some("prod")),
                ("Prod", "db", Some("prod")),
            ] {
                store
                    .add(Entry {
                        name: name.into(),
                        host: "127.0.0.1".into(),
                        port: Some(1),
                        user: Some("u".into()),
                        folder: vec![folder.into()],
                        environment: env.map(Into::into),
                        ..Entry::default()
                    })
                    .expect("add");
            }
        });
        let ask = |args: &[&str], cx: &mut VisualTestContext| {
            let r = crate::cli::parse(args.iter().map(|s| s.to_string()));
            ws.update_in(cx, |ws, window, cx| {
                ws.banner = None;
                ws.open_asked(&r, window, cx);
                (ws.banner.clone(), ws.tabs.len())
            })
        };
        // Two are called web, no one is called nope, and one option has no name: said, nothing opens.
        let (said, tabs) = ask(
            &["--session", "web", "--session", "nope", "--workspace"],
            cx,
        );
        let said = said.expect("a banner");
        assert_eq!(tabs, 1, "only Hosts");
        assert!(
            ["Lab/web", "nope", "--workspace"]
                .iter()
                .all(|w| said.contains(w)),
            "{said}"
        );
        // The path tells them apart; the PROD one stays unconnected.
        let (said, tabs) = ask(&["--session=Prod/web"], cx);
        assert_eq!((said, tabs), (None, 2));
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            assert!(
                matches!(&ws.tabs[1], Tab::Cold(t) if t.prod),
                "waits for Connect"
            )
        });
        let (said, tabs) = ask(&["--session", "Lab/web"], cx);
        assert_eq!((said, tabs), (None, 3));
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            assert!(!matches!(&ws.tabs[2], Tab::Cold(_)), "connects")
        });

        // A workspace by name, and its place on the Hosts page.
        ws.update_in(cx, |ws, window, cx| {
            let w = ws.snapshot(false, cx);
            let saved = ws.saved_workspaces().expect("file");
            saved.create("Night shift", w.tabs, 0).expect("create");
            ws.activate(0, window, cx);
        });
        cx.run_until_parked();
        let before = ws.read_with(cx, |ws, _| ws.tabs.len());
        let chip = cx.debug_bounds("home-ws-0").expect("on the Hosts page");
        cx.simulate_click(chip.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let after = ws.read_with(cx, |ws, _| ws.tabs.len());
        assert!(after > before, "the click opened it");
        let (said, tabs) = ask(&["--workspace", "Night shift"], cx);
        assert!(said.is_none() && tabs > after);

        // "Open at start" on the Workspaces page: kept, one at a time, and gone with the workspace.
        let id = ws.update(cx, |ws, cx| {
            let id = ws.saved_workspaces().expect("file").workspaces()[0]
                .id
                .clone();
            ws.toggle_start_workspace(&id, cx);
            id
        });
        assert_eq!(
            crate::app_settings::load().0.start_workspace,
            Some(id.clone())
        );
        let before = ws.read_with(cx, |ws, _| ws.tabs.len());
        assert!(ws.update_in(cx, |ws, window, cx| ws.open_start_workspace(window, cx)));
        assert!(ws.read_with(cx, |ws, _| ws.tabs.len()) > before);
        ws.update_in(cx, |ws, window, cx| ws.delete_workspace(&id, window, cx));
        assert_eq!(crate::app_settings::load().0.start_workspace, None);
        assert!(!ws.update_in(cx, |ws, window, cx| ws.open_start_workspace(window, cx)));

        // Apart: this one's tabs are never written as the last session.
        ws.update(cx, |ws, cx| {
            ws.restore_last = true;
            ws.wsp.apart = true;
            ws.write_last_session_now(cx);
        });
        let last = myxterm_sessions::data_dir()
            .expect("dir")
            .join("last-session.toml");
        assert!(!last.exists());
        ws.update(cx, |ws, cx| {
            ws.wsp.apart = false;
            ws.write_last_session_now(cx);
        });
        assert!(last.exists(), "a normal one writes it");
    }

    #[test]
    fn names_from_another_start_only_add_tabs_that_wait() {
        in_profile("workspace::hosts_ui_tests::handed_child");
    }

    /// Discussion #464, review M1, S1, S4, S6: a request from another process adds cold tabs behind the one in front,
    /// whatever the settings say. Nothing connects, the tab in front and the keyboard stay, what is open already adds
    /// nothing, one toast tells it, and only its Show goes there.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by names_from_another_start_only_add_tabs_that_wait"]
    fn handed_child(cx: &mut TestAppContext) {
        use myxterm_open_running::Item;
        let (ws, cx) = open(cx, 60);
        cx.executor().allow_parking();
        // The start's own note, such as "running as administrator" on the Windows runners, isn't what is tested.
        ws.update(cx, |ws, _| ws.banner = None);
        let hand = |items: Vec<Item>, cx: &mut VisualTestContext| {
            ws.update_in(cx, |ws, window, cx| {
                let focus = window.focused(cx);
                let front = ws.tabs[ws.active_in(window)].key();
                ws.open_handed(&items, window, cx);
                assert_eq!(
                    ws.tabs[ws.active_in(window)].key(),
                    front,
                    "the tab in front stays"
                );
                assert_eq!(window.focused(cx), focus, "and the keyboard");
            });
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(2));
            cx.run_until_parked();
            ws.read_with(cx, |ws, _| {
                for t in &ws.tabs[1..] {
                    assert!(matches!(t, Tab::Cold(_)), "nothing connects");
                }
                assert!(!ws.wsp.queue.is_active(), "nothing waits to connect");
                assert!(
                    !ws.wsp.bar && ws.banner.is_none(),
                    "nothing moves the terminal in front"
                );
                (
                    ws.tabs.len() - 1,
                    ws.toasts
                        .iter()
                        .filter(|t| !t.disclosure && !t.lasting)
                        .map(|t| t.text.clone())
                        .collect::<Vec<_>>(),
                    ws.lasting_toast().map(str::to_owned),
                )
            })
        };
        let session = |n: &str| Item::Session(n.into());
        // Both settings that connect new tabs by themselves are on.
        ws.update(cx, |ws, _| {
            ws.connect_restored = true;
            ws.open_many_cold = false;
        });
        let (tabs, toasts, banner) = hand(vec![session("imported-001")], cx);
        assert_eq!((tabs, banner), (1, None));
        assert!(
            toasts.len() == 1 && toasts[0].contains("Imported 0/imported-001"),
            "{toasts:?}"
        );
        // The same again adds nothing; a second name updates the toast.
        assert_eq!(hand(vec![session("imported-001")], cx).0, 1);
        let two = vec![session("imported-002"), session("imported-002")];
        let (tabs, toasts, _) = hand(two, cx);
        assert_eq!(tabs, 2);
        let told: Vec<_> = toasts
            .iter()
            .filter(|t| t.contains("imported-00"))
            .collect();
        assert!(
            told.len() == 1 && told[0].contains("imported-001") && told[0].contains("imported-002"),
            "{toasts:?}"
        );
        // An unknown name is said once and stays; the others still open.
        let some = vec![session("nope"), session("imported-003"), session("nope")];
        let (tabs, _, banner) = hand(some.clone(), cx);
        let said = banner.expect("a toast that stays");
        assert_eq!((tabs, said.matches("nope").count()), (3, 1), "{said}");
        assert_eq!(hand(some, cx).2, Some(said));

        // Review R2 S5: the message waits for whoever typed the command somewhere else.
        let shown = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                ws.toasts
                    .iter()
                    .any(|t| matches!(t.actions[..], [toasts::ToastAction::ShowTab(_)]))
            })
        };
        let wait = |s: u64, cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(s));
            cx.run_until_parked();
        };
        ws.update(cx, |ws, cx| ws.toast_window_active(false, cx));
        wait(60, cx);
        assert!(shown(cx), "nobody was there");
        ws.update(cx, |ws, cx| ws.toast_window_active(true, cx));
        wait(5, cx);
        assert!(shown(cx), "its time starts now");

        // Show, and only Show, goes to the first of them.
        ws.update_in(cx, |ws, window, cx| {
            let t = ws
                .toasts
                .iter()
                .find(|t| !t.actions.is_empty() && !t.disclosure)
                .expect("a toast");
            let (id, action) = (t.id, t.actions[0]);
            assert_eq!(action, toasts::ToastAction::ShowTab(ws.tabs[1].key()));
            ws.run_toast_action(id, action, window, cx);
            assert_eq!(ws.tabs[ws.active_in(window)].key(), ws.tabs[1].key());
            ws.activate(0, window, cx);
        });

        // A workspace adds its tabs, and nothing when they are there already. No more than Open all takes at once.
        ws.update(cx, |ws, cx| {
            let tabs = ws.snapshot(false, cx).tabs;
            let mut one = tabs[0].clone();
            one.title = Some("Mine".into());
            one.panes
                .push(myxterm_sessions::workspaces::SavedPane::default());
            let saved = ws.saved_workspaces().expect("file");
            saved.create("Night shift", vec![one], 0).expect("create");
        });
        let shift = || vec![Item::Workspace("night shift".into())];
        assert_eq!(hand(shift(), cx).0, 4);
        assert_eq!(hand(shift(), cx).0, 4);
        let all: Vec<Item> = (0..60)
            .map(|i| session(&format!("imported-{i:03}")))
            .collect();
        let (tabs, _, banner) = hand(all, cx);
        assert_eq!(tabs, sidebar_tree::OPEN_ALL_MAX, "all that may wait");
        assert!(banner.expect("said").contains("50"));

        // Review R2 S1, S2: whoever looks at a tab of local shells starts nothing, and the last session, which connects
        // by itself, doesn't get any of them. Tabs a person opens later are remembered as before.
        ws.update_in(cx, |ws, window, cx| {
            assert!(ws.snapshot(true, cx).tabs.is_empty());
            assert_eq!(
                ws.snapshot(false, cx).tabs.len(),
                sidebar_tree::OPEN_ALL_MAX,
                "a saved workspace has them"
            );
            let Tab::Cold(t) = &mut ws.tabs[2] else {
                panic!("cold");
            };
            t.local_only = true;
            assert!(t.handed && !t.starts_at_a_look());
            ws.activate(2, window, cx);
            assert!(matches!(ws.tabs[2], Tab::Cold(_)), "still waits");
        });
    }

    #[test]
    fn the_hosts_view_is_remembered() {
        in_profile("workspace::hosts_ui_tests::view_remembered");
    }

    /// REG-191 (BUG-133, issue #212 item 4): the Hosts page's List / Cards choice is saved, so the next start opens
    /// in the view the user picked.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_hosts_view_is_remembered"]
    fn view_remembered(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        assert!(
            !ws.read_with(cx, |ws, _| ws.home_list_mode()),
            "3 hosts: cards"
        );
        assert_eq!(
            crate::app_settings::load().0.home_list,
            None,
            "nothing picked yet"
        );
        cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
        let list = cx.debug_bounds("view-list").expect("the List view button");
        cx.simulate_click(list.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.home_list_mode()), "list now");
        assert_eq!(crate::app_settings::load().0.home_list, Some(true), "saved");
        let cards = cx.debug_bounds("view-cards").expect("the Card view button");
        cx.simulate_click(cards.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(!ws.read_with(cx, |ws, _| ws.home_list_mode()));
        assert_eq!(
            crate::app_settings::load().0.home_list,
            Some(false),
            "saved"
        );
    }

    #[test]
    fn the_sidebar_is_resized_moved_and_scrolled() {
        in_profile("workspace::hosts_ui_tests::sidebar_size_side_and_bars");
    }

    /// Issue #448: the sidebar's edge is dragged, the width and the side are kept, and the tree has both scrollbars
    /// when it doesn't fit.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_sidebar_is_resized_moved_and_scrolled"]
    fn sidebar_size_side_and_bars(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 60);
        cx.simulate_resize(gpui::size(px(1400.0), px(600.0)));
        cx.run_until_parked();
        let width =
            |cx: &mut VisualTestContext| ws.update_in(cx, |ws, window, _| ws.sidebar_w(window));
        let drag = |cx: &mut VisualTestContext, by: f32| {
            let from = cx.debug_bounds("sidebar-edge").expect("edge").center();
            let to = from + gpui::point(px(by), px(0.0));
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            for f in [0.2, 0.6, 1.0] {
                let at = from + gpui::point(px(by * f), px(0.0));
                cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
                cx.run_until_parked();
            }
            assert!(ws.read_with(cx, |ws, _| ws.sidebar_drag));
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
            assert!(!ws.read_with(cx, |ws, _| ws.sidebar_drag), "settled");
        };
        assert_eq!(width(cx), 260.0);
        drag(cx, 140.0);
        let wide = width(cx);
        assert!((398.0..=404.0).contains(&wide), "{wide}");
        assert_eq!(
            crate::app_settings::load().0.sidebar_width,
            Some(wide as u16),
            "kept"
        );
        // The other side: dragging toward the middle widens it there too.
        ws.update(cx, |ws, cx| {
            ws.sidebar_right = true;
            ws.save_settings();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(crate::app_settings::load().0.sidebar_right);
        let edge = cx.debug_bounds("sidebar-edge").expect("edge").center();
        assert!(edge.x > px(900.0), "{edge:?}");
        drag(cx, -60.0);
        assert!((wide + 56.0..=wide + 66.0).contains(&width(cx)));
        // A double-click: the default again.
        let edge = cx.debug_bounds("sidebar-edge").expect("edge").center();
        cx.simulate_event(MouseDownEvent {
            position: edge,
            button: MouseButton::Left,
            click_count: 2,
            ..Default::default()
        });
        cx.simulate_mouse_up(edge, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(width(cx), 260.0);
        assert_eq!(crate::app_settings::load().0.sidebar_width, None);

        // 60 rows: the list has its bar. Every name fits: no bar under it.
        assert!(ws.read_with(cx, |ws, _| ws.tree.bar.thumb_centre().is_some()));
        assert!(cx.debug_bounds("tree-shift").is_none());
        ws.update(cx, |ws, cx| {
            ws.store
                .as_mut()
                .expect("store")
                .add(Entry {
                    name: "a-very-long-session-name-that-can-not-fit-in-the-sidebar-01".into(),
                    host: "192.0.2.7".into(),
                    environment: Some("prod".into()),
                    ..Entry::default()
                })
                .expect("add");
            cx.notify();
        });
        cx.run_until_parked();
        cx.run_until_parked();
        let bar = cx.debug_bounds("tree-shift").expect("a bar under the list");
        let top = ws.read_with(cx, |ws, _| ws.tree.bar.handle.offset().y);
        let over_list = gpui::point(bar.center().x, px(300.0));
        cx.simulate_mouse_move(over_list, None, Modifiers::none());
        cx.simulate_event(ScrollEvent {
            position: over_list,
            delta: ScrollDelta::Pixels(gpui::point(px(-30.0), px(0.0))),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.tree_shift(), 30.0);
            assert_eq!(ws.tree.bar.handle.offset().y, top, "not up or down");
        });
        // The keyboard moves the names too, and stops at the ends.
        ws.update_in(cx, |ws, window, cx| window.focus(&ws.tree.focus, cx));
        cx.simulate_keystrokes("shift-right");
        assert_eq!(ws.read_with(cx, |ws, _| ws.tree_shift()), 70.0);
        cx.simulate_keystrokes("shift-left shift-left shift-left");
        assert_eq!(ws.read_with(cx, |ws, _| ws.tree_shift()), 0.0);
        // A toast is beside the sidebar, not over its rows.
        ws.update(cx, |ws, cx| {
            ws.push_toast("Moved.".into(), cx);
            cx.notify();
        });
        cx.run_until_parked();
        let toast = cx.debug_bounds("toasts").expect("a toast");
        let left = ws.update_in(cx, |ws, window, _| ws.sidebar_x(window));
        assert!(toast.right() < left, "{toast:?} {left:?}");
        // Its thumb, dragged to the end.
        let from = gpui::point(bar.left() + px(40.0), bar.center().y);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for x in [60.0, 600.0] {
            let at = gpui::point(from.x + px(x), from.y);
            cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        }
        cx.simulate_mouse_up(from, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.tree_shift(), ws.tree.shift.max);
            assert!(ws.tree.shift.max > 30.0);
        });
        // Wide enough: nothing to scroll sideways, and the names are back at their place.
        ws.update(cx, |ws, cx| ws.set_sidebar_width(Some(720.0), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tree-shift").is_none());
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.tree_shift(), 0.0);
            assert!(
                !ws.tree.shift.addresses,
                "an address would cut the long name"
            );
        });
    }

    #[test]
    fn a_hidden_sidebar_stays_hidden() {
        in_profile("workspace::hosts_ui_tests::sidebar_remembered");
    }

    /// REG-195 (BUG-137, issue #212 item 6): hiding the Sessions sidebar is saved, so the next start opens without
    /// it; showing it again is saved too.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_hidden_sidebar_stays_hidden"]
    fn sidebar_remembered(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        assert!(
            ws.read_with(cx, |ws, _| ws.sidebar_open),
            "shown at first start"
        );
        assert!(!crate::app_settings::load().0.sidebar_hidden);
        cx.dispatch_action(ToggleSidebar);
        cx.run_until_parked();
        assert!(!ws.read_with(cx, |ws, _| ws.sidebar_open), "hidden");
        assert!(crate::app_settings::load().0.sidebar_hidden, "saved");
        // The next start (a new workspace on the same profile) opens without the sidebar.
        let next = cx.update(|_, app| {
            app.open_window(gpui::WindowOptions::default(), |window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            })
            .expect("second window")
        });
        cx.run_until_parked();
        let shown = cx.update(|_, app| {
            next.update(app, |ws, _, _| ws.sidebar_open)
                .expect("read the second workspace")
        });
        assert!(!shown, "the next start keeps it hidden");
        cx.dispatch_action(ToggleSidebar);
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.sidebar_open));
        assert!(
            !crate::app_settings::load().0.sidebar_hidden,
            "shown again: saved"
        );
    }

    #[test]
    fn the_hosts_cards_scroll_with_the_wheel() {
        in_profile("workspace::hosts_ui_tests::cards_scroll");
    }

    /// REG-134 (BUG-080), B14: 300 saved sessions in Cards view (200 cards drawn): the wheel over the cards moves
    /// them. QA saw them stay put over RDP on Windows; drawn here by the real workspace, they scroll.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_hosts_cards_scroll_with_the_wheel"]
    fn cards_scroll(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 300);
        ws.update(cx, |ws, cx| {
            ws.home_list = Some(false);
            cx.notify();
        });
        cx.run_until_parked();
        let at = gpui::point(px(640.0), px(400.0));
        cx.simulate_mouse_move(at, None, Modifiers::none());
        let (offset, max, bounds) = ws.read_with(cx, |ws, _| {
            (
                ws.home_scroll.offset(),
                ws.home_scroll.max_offset(),
                ws.home_scroll.bounds(),
            )
        });
        eprintln!("before: offset {offset:?} max {max:?} bounds {bounds:?}");
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Lines(gpui::point(0.0, -5.0)),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        });
        cx.run_until_parked();
        let after = ws.read_with(cx, |ws, _| ws.home_scroll.offset());
        eprintln!("after wheel: {after:?}");
        assert!(after.y < px(0.0), "the wheel moves the cards");
    }

    /// The scroll position of the Hosts page's cards (or of its list), its end, and the visible height.
    fn scrolled(ws: &Entity<Workspace>, cx: &mut VisualTestContext, list: bool) -> (f32, f32, f32) {
        ws.read_with(cx, |ws, _| {
            let h = if list {
                ws.home_list_scroll.0.borrow().base_handle.clone()
            } else {
                ws.home_scroll.clone()
            };
            (
                f32::from(h.offset().y),
                f32::from(h.max_offset().y),
                f32::from(h.bounds().size.height),
            )
        })
    }

    fn press(cx: &mut VisualTestContext, key: &str) {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
    }

    /// REG-134 (BUG-080), B14: with 300 imported sessions in Cards view, PageDown did nothing (the search box has the
    /// keyboard on the Hosts page and nothing paged). The wheel moves the cards (QA saw it stay put over RDP on
    /// Windows; here it scrolls), and PageDown / PageUp in the search box move the cards, or the list, by a page,
    /// never past either end. End and Home stay the search box's caret keys.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_hosts_page_keys_page_the_cards_and_the_list"]
    fn cards_page_keys(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 300);
        for list in [false, true] {
            ws.update_in(cx, |ws, window, cx| {
                ws.home_list = Some(list);
                window.focus(&ws.home_focus, cx);
                cx.notify();
            });
            cx.run_until_parked();
            let (top, max, page) = scrolled(&ws, cx, list);
            assert!(
                top == 0.0 && max > page && page > 100.0,
                "{list}: {top} {max} {page}"
            );
            press(cx, "pagedown");
            let (one, _, _) = scrolled(&ws, cx, list);
            assert_eq!(one, -(page - ROW_H), "{list}: one page less a row");
            press(cx, "pageup");
            assert_eq!(scrolled(&ws, cx, list).0, 0.0, "{list}: back at the top");
            for _ in 0..200 {
                cx.simulate_keystrokes("pagedown");
            }
            cx.run_until_parked();
            assert_eq!(scrolled(&ws, cx, list).0, -max, "{list}: stops at the end");
            press(cx, "pageup");
            assert!(scrolled(&ws, cx, list).0 > -max, "{list}");
        }
        assert!(
            ws.read_with(cx, |ws, cx| ws.home_filter.read(cx).text().is_empty()),
            "the page keys type nothing into the search"
        );
    }

    #[test]
    fn the_credentials_tab_counts_follow_the_sessions_file() {
        in_profile("workspace::hosts_ui_tests::usage_follows_the_sessions_file");
    }

    /// BUG-089: with the Credentials tab open, a Telnet session saved with a credential left its row at "used by 0
    /// sessions" (the counts were taken only when the tab was opened from the menu). Every change of the sessions
    /// file now reaches the open tab and the sign-in cards' count.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_credentials_tab_counts_follow_the_sessions_file"]
    fn usage_follows_the_sessions_file(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        ws.update_in(cx, |ws, window, cx| ws.open_credentials(window, cx));
        cx.run_until_parked();
        let shown = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                ws.tabs
                    .iter()
                    .find_map(|t| match t {
                        Tab::Credentials(v) => Some(v.read(cx).used_by("c-telnet")),
                        _ => None,
                    })
                    .expect("the Credentials tab")
            })
        };
        assert_eq!(shown(cx), 0);
        let id = ws.update(cx, |ws, cx| {
            let e = Entry {
                name: "sw1".into(),
                host: "192.0.2.7".into(),
                kind: Kind::Telnet,
                credential: Some("c-telnet".into()),
                ..Entry::default()
            };
            let id = ws.store.as_mut().expect("store").add(e).expect("add");
            cx.notify();
            id
        });
        cx.run_until_parked();
        assert_eq!(shown(cx), 1, "the open tab counts the Telnet session");
        assert_eq!(crate::vault_io::sessions_using("c-telnet"), 1);
        ws.update(cx, |ws, cx| {
            let store = ws.store.as_mut().expect("store");
            let mut e = store.get(&id).expect("saved").clone();
            e.credential = None;
            store.update(e).expect("update");
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            shown(cx),
            0,
            "and forgets it when the session stops using it"
        );
        assert_eq!(crate::vault_io::sessions_using("c-telnet"), 0);
    }

    #[test]
    fn the_hosts_page_keys_page_the_cards_and_the_list() {
        in_profile("workspace::hosts_ui_tests::cards_page_keys");
    }

    #[test]
    fn page_offsets_stay_within_the_column() {
        assert_eq!(paged_offset(0.0, 1000.0, 400.0, true), -(400.0 - ROW_H));
        assert_eq!(paged_offset(-900.0, 1000.0, 400.0, true), -1000.0);
        assert_eq!(paged_offset(-100.0, 1000.0, 400.0, false), 0.0);
        assert_eq!(
            paged_offset(0.0, 0.0, 400.0, true),
            0.0,
            "nothing to scroll"
        );
        assert_eq!(
            paged_offset(0.0, 1000.0, 10.0, true),
            -ROW_H,
            "a tiny window still moves"
        );
    }
}

/// SESS-104 (issue #259): a middle-click on a saved session opens it in a new tab, like a link in a browser, from the
/// Hosts list, the Hosts cards and the Sessions sidebar; a second middle-click opens another tab even though the
/// session is open. The real workspace in GPUI's test window, in a throw-away profile; the session is Telnet to a
/// TEST-NET address, so its stream never opens.
#[cfg(test)]
mod middle_click_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};

    #[test]
    fn a_middle_click_on_a_saved_session_opens_a_new_tab() {
        in_profile("workspace::middle_click_ui_tests::middle_click_opens");
    }

    fn terminals(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        ws.read_with(cx, |ws, _| {
            ws.tabs
                .iter()
                .filter(|t| matches!(t, Tab::Terminal(_)))
                .count()
        })
    }

    fn middle_click(cx: &mut VisualTestContext, selector: &str) {
        // `debug_bounds` takes a 'static name; a test leaks a few bytes per click.
        let selector: &'static str = Box::leak(selector.to_string().into_boxed_str());
        let at = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} on screen"))
            .center();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
    }

    /// Back to the Hosts page (tab 0), as a user would click it.
    fn hosts(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
        ws.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
        cx.run_until_parked();
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_middle_click_on_a_saved_session_opens_a_new_tab"]
    fn middle_click_opens(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let id = ws.update(cx, |ws, cx| {
            let e = Entry {
                name: "sw1".into(),
                host: "192.0.2.7".into(),
                kind: Kind::Telnet,
                ..Entry::default()
            };
            let id = ws.store.as_mut().expect("store").add(e).expect("add");
            ws.home_list = Some(true);
            cx.notify();
            id
        });
        cx.run_until_parked();
        assert_eq!(terminals(&ws, cx), 0);

        // The Hosts list.
        middle_click(cx, "home-row-0");
        assert_eq!(terminals(&ws, cx), 1, "the list row opened a tab");
        let (active_is_new, open) = ws.read_with(cx, |ws, _| {
            (
                ws.active_of(MAIN_STRIP) == ws.tabs.len() - 1,
                ws.is_open(&id),
            )
        });
        assert!(
            active_is_new && open,
            "the new tab is in front and is the session's"
        );

        // Again, while that session is open: another tab, not the first one focused.
        hosts(&ws, cx);
        middle_click(cx, "home-row-0");
        assert_eq!(terminals(&ws, cx), 2, "a second tab for the open session");

        // The Hosts cards.
        ws.update(cx, |ws, cx| {
            ws.home_list = Some(false);
            cx.notify();
        });
        hosts(&ws, cx);
        middle_click(cx, "host-card-0");
        assert_eq!(terminals(&ws, cx), 3, "the card opened a tab");

        // The Sessions sidebar.
        hosts(&ws, cx);
        let row = ws
            .read_with(cx, |ws, _| {
                (0..ws.tree.rows.len())
                    .find(|&i| ws.key_at(i) == Some(crate::session_tree::Key::Session(id.clone())))
            })
            .expect("the session's sidebar row");
        middle_click(cx, &format!("session-row-{row}"));
        assert_eq!(terminals(&ws, cx), 4, "the sidebar row opened a tab");
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.selected.clone()),
            Some(id),
            "and the row is the selected one"
        );

        // A left single click still only selects (owner decision D2).
        hosts(&ws, cx);
        let at = cx.debug_bounds("host-card-0").expect("card").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(terminals(&ws, cx), 4, "a single click opens nothing");
    }
}

/// Issue #327 (BUG-140): opening a session again while its tab is dropped ("Connection lost") reconnects that tab in
/// place instead of only showing it; a live tab is only shown; a PROD session asks twice, as the Reconnect bar does.
#[cfg(test)]
mod reopen_dropped_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    #[test]
    fn opening_a_dropped_session_again_reconnects_it() {
        in_profile("workspace::reopen_dropped_ui_tests::reopen_reconnects");
    }

    fn pane(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<TerminalView> {
        ws.read_with(cx, |ws, _| match &ws.tabs[ws.active_of(MAIN_STRIP)] {
            Tab::Terminal(t) => t.pane().view.clone(),
            _ => panic!("a terminal tab in front"),
        })
    }

    fn terminals(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        ws.read_with(cx, |ws, _| {
            ws.tabs
                .iter()
                .filter(|t| matches!(t, Tab::Terminal(_)))
                .count()
        })
    }

    fn reopen(ws: &Entity<Workspace>, id: &str, cx: &mut VisualTestContext) {
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(id).cloned().expect("entry");
            ws.activate(0, window, cx);
            ws.open_entry(&e, false, window, cx);
        });
        cx.run_until_parked();
    }

    fn down(v: &Entity<TerminalView>, cx: &mut VisualTestContext) -> (bool, u32) {
        v.read_with(cx, |v, _| (v.link().is_down(), v.link().attempts()))
    }

    #[test]
    fn all_dropped_tabs_reconnect_but_prod_and_ended_ones() {
        in_profile("workspace::reopen_dropped_ui_tests::reconnect_all_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by all_dropped_tabs_reconnect_but_prod_and_ended_ones"]
    fn reconnect_all_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let mut open_one = |name: String, env: Option<&str>, command: bool| {
            let mut e = Entry {
                name,
                host: "192.0.2.7".into(),
                kind: Kind::Telnet,
                environment: env.map(Into::into),
                ..Entry::default()
            };
            if command {
                e.ssh.remote_command = Some("reboot".into());
            }
            let id = ws.update(cx, |ws, _| {
                ws.store.as_mut().expect("store").add(e).expect("add")
            });
            reopen(&ws, &id, cx);
            pane(&ws, cx)
        };
        let prod = open_one("core1".into(), Some("PROD"), false);
        let command = open_one("cmd".into(), None, true);
        let live = open_one("live".into(), None, false);
        let ended = open_one("ended".into(), None, false);
        let many: Vec<_> = (0..12)
            .map(|i| open_one(format!("sw{i}"), None, false))
            .collect();
        let run = |cx: &mut VisualTestContext| {
            // Read at once: the note moves to the window's note list afterwards.
            let said = ws.update_in(cx, |ws, window, cx| {
                ws.reconnect_all_dropped(window, cx);
                ws.info.clone().unwrap_or_default()
            });
            cx.run_until_parked();
            said
        };
        assert_eq!(run(cx), "No dropped connections.");
        for v in many.iter().chain([&prod, &command]) {
            v.update(cx, |v, cx| v.drop_for_test(cx));
        }
        ended.update(cx, |v, cx| v.exit_for_test(cx));
        let front = pane(&ws, cx);
        let said = run(cx);
        assert!(said.contains("12 ended tabs connect again"), "{said}");
        assert!(
            said.contains("1 ended PROD tab was not reconnected"),
            "{said}"
        );
        assert!(said.contains("startup command: 1."), "{said}");
        // Four at a time, like Open all (Fable FEWER_STEPS_R1, B1).
        let left = |cx: &mut VisualTestContext| many.iter().filter(|v| down(v, cx).0).count();
        assert_eq!(left(cx), 8);
        assert_eq!(ws.read_with(cx, |ws, _| ws.wsp.queue.waiting()), 8);
        assert_eq!(down(&prod, cx), (true, 0));
        assert!(!prod.read_with(cx, |v, _| v.link().armed().is_some()));
        assert_eq!(down(&command, cx), (true, 0));
        assert_eq!(down(&ended, cx), (true, 0), "the user left that shell");
        assert_eq!(down(&live, cx), (false, 0));
        assert_eq!(pane(&ws, cx), front, "no tab comes to the front");
        // Again: nothing is started twice, and no place is free.
        run(cx);
        assert_eq!(left(cx), 8);
        // One ends while signing in: the rest wait, and the bar says so although no tab is cold.
        let first = many.iter().find(|v| !down(v, cx).0).expect("one started");
        first.update(cx, |v, cx| v.drop_for_test(cx));
        ws.update_in(cx, |ws, window, cx| ws.queue_run(window, cx));
        cx.run_until_parked();
        assert_eq!(left(cx), 9);
        ws.read_with(cx, |ws, _| {
            assert!(ws.wsp.queue.paused().is_some());
            assert_eq!(ws.wsp.queue.waiting(), 8);
        });
        assert!(cx.debug_bounds("cold-resume").is_some());
        // Resume: the next one takes the free place. A tab that became PROD while it waited doesn't connect.
        ws.update_in(cx, |ws, window, cx| {
            ws.wsp.queue.resume();
            ws.queue_run(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(left(cx), 8);
        assert_eq!(down(&prod, cx), (true, 0));
    }

    #[test]
    fn a_way_through_prod_makes_the_tab_prod() {
        in_profile("workspace::reopen_dropped_ui_tests::way_through_prod_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_way_through_prod_makes_the_tab_prod"]
    fn way_through_prod_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let add = |cx: &mut VisualTestContext, e: Entry| {
            ws.update(cx, |ws, _| {
                ws.store.as_mut().expect("store").add(e).expect("add")
            })
        };
        let session = |name: &str, kind, env: Option<&str>| Entry {
            name: name.into(),
            host: "192.0.2.7".into(),
            kind,
            environment: env.map(Into::into),
            ..Entry::default()
        };
        let bastion = add(cx, session("bastion", Kind::Ssh, Some("prod")));
        let quiet = add(cx, session("jump", Kind::Ssh, None));
        let mut ids = Vec::new();
        for (name, via, env) in [
            ("sw1", Some(&bastion), None),
            ("sw2", Some(&bastion), Some("lab")),
            ("sw3", Some(&quiet), Some("lab")),
            ("sw4", None, None),
        ] {
            let mut e = session(name, Kind::Telnet, env);
            e.desktop.tunnel_via = via.cloned();
            ids.push(add(cx, e));
        }
        ws.read_with(cx, |ws, _| {
            let env = |i: usize| ws.session_env(Some(&ids[i]));
            assert_eq!(env(0).as_deref(), Some("prod"));
            assert_eq!(env(1).as_deref(), Some("prod"));
            assert_eq!(env(2).as_deref(), Some("lab"));
            assert_eq!(env(3), None);
            let prod: Vec<bool> = (ids.iter())
                .map(|id| ws.session_is_prod(Some(id)))
                .collect();
            assert_eq!(prod, [true, true, false, false]);
        });
        // The pane itself.
        reopen(&ws, &ids[0], cx);
        let v = pane(&ws, cx);
        assert!(v.read_with(cx, |v, _| v.link().prod()));
    }

    #[test]
    fn open_all_connects_ended_tabs_in_turn() {
        in_profile("workspace::reopen_dropped_ui_tests::open_all_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by open_all_connects_ended_tabs_in_turn"]
    fn open_all_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let mut open_one = |name: String, env: Option<&str>, command: bool| {
            let mut e = Entry {
                name,
                host: "192.0.2.7".into(),
                kind: Kind::Telnet,
                environment: env.map(Into::into),
                ..Entry::default()
            };
            if command {
                e.ssh.remote_command = Some("reboot".into());
            }
            let id = ws.update(cx, |ws, _| {
                ws.store.as_mut().expect("store").add(e).expect("add")
            });
            reopen(&ws, &id, cx);
            (id, pane(&ws, cx))
        };
        let prod = open_one("core1".into(), Some("PROD"), false);
        let command = open_one("cmd".into(), None, true);
        let other = open_one("other".into(), None, false);
        let many: Vec<_> = (0..7)
            .map(|i| open_one(format!("sw{i}"), None, false))
            .collect();
        for (_, v) in many.iter().chain([&prod, &command, &other]) {
            v.update(cx, |v, cx| v.drop_for_test(cx));
        }
        // The user left this one's shell: Open all is for it too, unlike "Reconnect all dropped tabs".
        many[0].1.update(cx, |v, cx| v.exit_for_test(cx));
        let ids: Vec<String> = (many.iter().chain([&prod, &command]))
            .map(|(id, _)| id.clone())
            .collect();
        let said = ws.update_in(cx, |ws, window, cx| {
            ws.open_many(&ids, window, cx);
            ws.info.clone().unwrap_or_default()
        });
        cx.run_until_parked();
        assert!(said.contains("7 ended tabs connect again"), "{said}");
        assert!(said.contains("1 ended PROD tab"), "{said}");
        assert!(said.contains("startup command: 1."), "{said}");
        let left = |cx: &mut VisualTestContext| many.iter().filter(|(_, v)| down(v, cx).0).count();
        assert_eq!(left(cx), 3, "four at a time");
        // One ends while signing in: the password isn't tried on the rest.
        let first = many.iter().find(|(_, v)| !down(v, cx).0).expect("started");
        first.1.update(cx, |v, cx| v.drop_for_test(cx));
        ws.update_in(cx, |ws, window, cx| ws.queue_run(window, cx));
        cx.run_until_parked();
        assert_eq!(left(cx), 4);
        assert!(ws.read_with(cx, |ws, _| ws.wsp.queue.paused().is_some()));
        ws.update_in(cx, |ws, window, cx| {
            ws.wsp.queue.resume();
            ws.queue_run(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(left(cx), 3);
        for (_, v) in [&prod, &command, &other] {
            assert_eq!(down(v, cx), (true, 0));
        }
        // Nothing is remembered for a queue that was cancelled.
        ws.update_in(cx, |ws, window, cx| {
            ws.wsp.queue.cancel();
            ws.queue_run(window, cx);
            assert!(ws.wsp.ended.keys().all(|k| ws.wsp.queue.holds(*k)));
        });
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by opening_a_dropped_session_again_reconnects_it"]
    fn reopen_reconnects(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let add =
            |ws: &Entity<Workspace>, name: &str, env: Option<&str>, cx: &mut VisualTestContext| {
                ws.update(cx, |ws, _| {
                    let e = Entry {
                        name: name.into(),
                        host: "192.0.2.7".into(),
                        kind: Kind::Telnet,
                        environment: env.map(Into::into),
                        ..Entry::default()
                    };
                    ws.store.as_mut().expect("store").add(e).expect("add")
                })
            };
        let id = add(&ws, "sw1", None, cx);
        reopen(&ws, &id, cx);
        assert_eq!(terminals(&ws, cx), 1);
        let v = pane(&ws, cx);
        assert_eq!(down(&v, cx), (false, 0), "live after opening");

        // Live: opening it again only shows it.
        reopen(&ws, &id, cx);
        assert_eq!(terminals(&ws, cx), 1);
        assert_eq!(down(&v, cx), (false, 0), "a live tab is not reconnected");

        // Dropped: opening it again shows the same tab and reconnects it there.
        v.update(cx, |v, cx| v.drop_for_test(cx));
        assert!(down(&v, cx).0, "dropped");
        reopen(&ws, &id, cx);
        assert_eq!(terminals(&ws, cx), 1, "no second tab");
        assert_eq!(pane(&ws, cx), v, "the dropped tab is in front");
        assert_eq!(down(&v, cx), (false, 1), "and reconnecting");

        // PROD: the first open arms and says so; the second reconnects.
        let prod = add(&ws, "core1", Some("PROD"), cx);
        reopen(&ws, &prod, cx);
        let p = pane(&ws, cx);
        assert!(p.read_with(cx, |v, _| v.link().prod()), "a PROD pane");
        p.update(cx, |v, cx| v.drop_for_test(cx));
        reopen(&ws, &prod, cx);
        assert_eq!(pane(&ws, cx), p);
        assert_eq!(down(&p, cx), (true, 0), "PROD: not on the first open");
        assert!(
            ws.read_with(cx, |ws, _| ws.banner.clone())
                .is_some_and(|b| b.contains("PROD")),
            "the banner says why"
        );
        reopen(&ws, &prod, cx);
        assert_eq!(down(&p, cx), (false, 1), "PROD: the second open reconnects");
        assert_eq!(terminals(&ws, cx), 2);
    }
}

/// REG-146 (BUG-091): the close sheet names, and closes, exactly the tabs the user asked to close, whatever happens to
/// the other tabs while it is open. The real workspace in GPUI's test window, in a throw-away profile; the live tabs
/// are SSH panes whose stream never opens (no network).
/// BUG-101 review F1: a right press that a split pane reports to its program (tmux, mc) makes that pane the tab's
/// focused pane, keyboard focus included, as a left press does: the next key and pane action go to the same host.
#[cfg(test)]
mod mouse_focus_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, MouseButton, TestAppContext};

    #[test]
    fn a_reported_right_press_focuses_its_split_pane() {
        in_profile("workspace::mouse_focus_ui_tests::right_press_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_reported_right_press_focuses_its_split_pane"]
    fn right_press_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, b) = ws.update_in(cx, |ws, window, cx| {
            // Streams that never open (see scrollbar_ui_tests): only the seeded output is shown. B runs a program
            // with the mouse on.
            let pane = |out: &[u8], cx: &mut Context<Workspace>| {
                let spec = StreamSpec {
                    connecting: None,
                    connect: Box::new(|| {
                        loop {
                            std::thread::park();
                        }
                    }),
                };
                let view = TerminalView::open_stream_seeded(
                    spec,
                    Identity::Telnet {
                        host: "127.0.0.1".into(),
                        port: 23,
                        via: None,
                    },
                    out,
                    cx,
                )
                .expect("view");
                Pane {
                    view,
                    session: None,
                    files: None,
                    conn: None,
                    link: None,
                    dock: Some(false),
                    auto_dock: false,
                    member: Member::IDLE,
                    guard: Guard::None,
                    prod_cluster: false,
                }
            };
            let a = pane(b"", cx);
            let b = pane(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h", cx);
            let views = (a.view.clone(), b.view.clone());
            let uid = next_tab_uid(cx);
            ws.push_tab(
                MAIN_STRIP,
                Tab::Terminal(TermTab::new(uid, vec![a, b], 0, Layout::Columns)),
            );
            let i = ws.tabs.len() - 1;
            ws.activate(i, window, cx);
            views
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let focused_pane = |ws: &Entity<Workspace>, cx: &mut gpui::VisualTestContext| {
            ws.read_with(cx, |ws, _| match ws.tabs.get(ws.active_of(MAIN_STRIP)) {
                Some(Tab::Terminal(t)) => t.focused,
                _ => usize::MAX,
            })
        };
        assert_eq!(focused_pane(&ws, cx), 0);
        let p = b
            .read_with(cx, |t, _| t.cell_centre(1, 1))
            .expect("pane B laid out");
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(focused_pane(&ws, cx), 1, "the tab's focused pane follows");
        let (fa, fb) = cx.update(|window, cx| {
            (
                a.focus_handle(cx).is_focused(window),
                b.focus_handle(cx).is_focused(window),
            )
        });
        assert!(fb && !fa, "keyboard focus is in pane B");
    }
}

/// PR #274 review: the "update checks are on" disclosure is a toast bottom-right. It never covers a pane's identity
/// strip (CLAUDE.md §5), takes no focus, and OK or Turn off ends it. The real workspace in GPUI's test window, in a
/// fresh throw-away profile (where the disclosure shows); the pane's stream never opens (no network). Not in the
/// Flatpak build: it has no checker, so nothing to disclose.
#[cfg(all(test, feature = "update-checker"))]
mod update_disclosure_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use myxterm_update::schedule::{Consent, DISCLOSURE_SHOWS};

    #[test]
    fn the_disclosure_toast_never_covers_the_identity_strip_and_ok_ends_it() {
        in_profile("workspace::update_disclosure_ui_tests::strip_and_ok_child");
    }

    #[test]
    fn the_disclosure_toast_turns_checks_off() {
        in_profile("workspace::update_disclosure_ui_tests::turn_off_child");
    }

    #[test]
    fn an_automatic_update_check_draws_only_the_updates_page() {
        in_profile("workspace::update_disclosure_ui_tests::auto_check_frames_child");
    }

    fn terminal_tab(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<TerminalView> {
        let term = ws.update_in(cx, |ws, window, cx| {
            let spec = StreamSpec {
                connecting: None,
                connect: Box::new(|| {
                    loop {
                        std::thread::park();
                    }
                }),
            };
            let view = TerminalView::open_stream_seeded(
                spec,
                Identity::Telnet {
                    host: "127.0.0.1".into(),
                    port: 23,
                    via: None,
                },
                b"",
                cx,
            )
            .expect("view");
            let pane = Pane {
                view: view.clone(),
                session: None,
                files: None,
                conn: None,
                link: None,
                dock: Some(false),
                auto_dock: false,
                member: Member::IDLE,
                guard: Guard::None,
                prod_cluster: false,
            };
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
            let i = ws.tabs.len() - 1;
            ws.activate(i, window, cx);
            view
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        term
    }

    fn disclosure_shows(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        ws.read_with(cx, |ws, _| ws.toasts.iter().any(|t| t.disclosure))
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        // Any input draws a dirty window first: then the bounds are this frame's.
        cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
        let b = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(b.center(), Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_disclosure_toast_never_covers_the_identity_strip_and_ok_ends_it"]
    fn strip_and_ok_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        assert!(
            ws.read_with(cx, |ws, _| ws.upd.strip),
            "a fresh profile is told that checks are on"
        );
        let term = terminal_tab(&ws, cx);
        assert!(disclosure_shows(&ws, cx), "the disclosure is a toast");
        for (w, h) in [(1024.0, 700.0), (720.0, 450.0)] {
            cx.simulate_resize(gpui::size(px(w), px(h)));
            cx.run_until_parked();
            cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
            let strip = cx.debug_bounds("strip-row").expect("identity strip");
            let toast = cx.debug_bounds("upd-disclosure").expect("disclosure toast");
            assert!(
                !strip.intersects(&toast),
                "{w}x{h}: strip {strip:?} toast {toast:?}"
            );
            assert!(
                toast.top() >= strip.bottom() && toast.left() >= px(w / 2.0),
                "{w}x{h}: bottom-right, {toast:?}"
            );
            for action in [
                "toast-action-Turn off",
                "toast-action-OK",
                "toast-action-Details",
            ] {
                let b = cx.debug_bounds(action).expect(action);
                assert!(
                    !strip.intersects(&b),
                    "{w}x{h}: {action} {b:?} strip {strip:?}"
                );
            }
        }
        let focused = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| term.focus_handle(cx).is_focused(window))
        };
        let before = focused(cx);
        click(cx, "toast-action-OK");
        assert_eq!(focused(cx), before, "the toast never moves keyboard focus");
        assert!(!disclosure_shows(&ws, cx), "OK ends it");
        ws.read_with(cx, |ws, _| {
            assert!(!ws.upd.strip);
            assert_eq!(
                ws.upd.state.disclosure_shown, DISCLOSURE_SHOWS,
                "it doesn't come back"
            );
            assert_eq!(
                ws.upd.state.consent,
                Consent::Undecided,
                "OK answers nothing"
            );
            assert_eq!(ws.upd.consent(), Consent::On, "checks stay on by default");
        });
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_disclosure_toast_turns_checks_off"]
    fn turn_off_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let _term = terminal_tab(&ws, cx);
        assert!(disclosure_shows(&ws, cx));
        // Tests arm no launch check of their own; one that waits stands in for it.
        ws.update(cx, |ws, cx| {
            ws.upd_timer = Some(cx.spawn(async |_, _| std::future::pending::<()>().await));
        });
        click(cx, "toast-action-Turn off");
        assert!(!disclosure_shows(&ws, cx), "Turn off ends it");
        ws.read_with(cx, |ws, _| {
            assert_eq!(ws.upd.state.consent, Consent::Off);
            assert_eq!(ws.upd.consent(), Consent::Off);
            assert!(!ws.upd.strip);
            assert!(
                ws.upd_timer.is_none(),
                "the pending launch check is dropped"
            );
        });
    }

    /// Idle = no frames without damage: the launch or daily check, started or not due, changes only the Updates
    /// page. With that page closed it draws no frame (it used to draw one at a pid-seeded 10-60 s after launch,
    /// which made the two-window idle test fail at random); with the page open it redraws it. Checks are off here,
    /// so nothing reaches the network.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by an_automatic_update_check_draws_only_the_updates_page"]
    fn auto_check_frames_child(cx: &mut TestAppContext) {
        use myxterm_update::schedule::Trigger;
        let (ws, cx) = open(cx, 0);
        let _term = terminal_tab(&ws, cx);
        click(cx, "toast-action-Turn off");
        let main = ws.read_with(cx, |ws, _| ws.main.window_id());
        let frames = || super::tab_window::hooks::renders(main);
        let before = frames();
        ws.update(cx, |ws, cx| ws.updates_run(Trigger::Timer, cx));
        cx.run_until_parked();
        assert_eq!(frames(), before, "no frame: nothing on screen changed");
        ws.update_in(cx, |ws, window, cx| ws.open_updates(window, cx));
        cx.run_until_parked();
        let before = frames();
        ws.update(cx, |ws, cx| ws.updates_run(Trigger::Timer, cx));
        cx.run_until_parked();
        assert!(frames() > before, "the open Updates page is redrawn");
    }
}

/// QA (build 6704788): dragging the scrollbar thumb of a terminal tab in the real workspace.
#[cfg(test)]
mod scrollbar_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, MouseButton, TestAppContext};

    #[test]
    fn the_thumb_drags_in_a_workspace_tab() {
        in_profile("workspace::scrollbar_ui_tests::thumb_drag_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_thumb_drags_in_a_workspace_tab"]
    fn thumb_drag_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let out: Vec<u8> = (1..=500)
            .map(|i| format!("{i}\r\n"))
            .collect::<String>()
            .into_bytes();
        let term = ws.update_in(cx, |ws, window, cx| {
            // A stream that never opens (see close_guard_ui_tests::live_tab): only the seeded output is shown.
            let spec = StreamSpec {
                connecting: None,
                connect: Box::new(|| {
                    loop {
                        std::thread::park();
                    }
                }),
            };
            let view = TerminalView::open_stream_seeded(
                spec,
                Identity::Telnet {
                    host: "127.0.0.1".into(),
                    port: 23,
                    via: None,
                },
                &out,
                cx,
            )
            .expect("view");
            let pane = Pane {
                view: view.clone(),
                session: None,
                files: None,
                conn: None,
                link: None,
                dock: Some(false),
                auto_dock: false,
                member: Member::IDLE,
                guard: Guard::None,
                prod_cluster: false,
            };
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
            let i = ws.tabs.len() - 1;
            ws.activate(i, window, cx);
            view
        });
        cx.run_until_parked();
        let (offset, thumb, _) = term.read_with(cx, |t, _| t.scrollbar_probe());
        assert_eq!(offset, 0);
        let thumb = thumb.expect("a thumb: the tab has history");
        cx.simulate_mouse_move(thumb, None, Modifiers::none());
        cx.simulate_mouse_down(thumb, MouseButton::Left, Modifiers::none());
        assert!(
            term.read_with(cx, |t, _| t.scrollbar_probe().2),
            "the press grabs the thumb"
        );
        let mut y = thumb.y;
        let mut last = 0;
        for step in 0..5 {
            y -= px(20.0);
            cx.simulate_mouse_move(
                gpui::point(thumb.x, y),
                MouseButton::Left,
                Modifiers::none(),
            );
            let now = term.read_with(cx, |t, _| t.scrollbar_probe().0);
            assert!(now > last, "step {step} up: {last} -> {now}");
            last = now;
        }
        for step in 0..3 {
            y += px(20.0);
            cx.simulate_mouse_move(
                gpui::point(thumb.x, y),
                MouseButton::Left,
                Modifiers::none(),
            );
            let now = term.read_with(cx, |t, _| t.scrollbar_probe().0);
            assert!(now < last, "step {step} down: {last} -> {now}");
            last = now;
        }
        cx.simulate_mouse_up(
            gpui::point(thumb.x, y),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(
            !term.read_with(cx, |t, _| t.scrollbar_probe().2),
            "released"
        );
        cx.simulate_mouse_move(gpui::point(thumb.x, y - px(100.0)), None, Modifiers::none());
        assert_eq!(term.read_with(cx, |t, _| t.scrollbar_probe().0), last);
    }
}

/// Issue #466: clicks on a session that is already open.
#[cfg(test)]
mod open_session_click_ui_tests {
    use super::close_guard_ui_tests::live_tab;
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, MouseUpEvent, TestAppContext, VisualTestContext};

    fn id_of(ws: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) -> String {
        ws.read_with(cx, |ws, _| {
            let all = ws.saved_entries();
            all.iter()
                .find(|e| e.name == name)
                .expect("saved")
                .id
                .clone()
        })
    }

    /// `n` quick clicks on the sidebar row of session `name`.
    fn click(
        ws: &Entity<Workspace>,
        name: &str,
        n: usize,
        m: Modifiers,
        cx: &mut VisualTestContext,
    ) {
        let row = ws.update(cx, |ws, cx| {
            ws.refresh_tree();
            // Saved straight to the store above: draw the new rows.
            cx.notify();
            (0..ws.tree.rows.len())
                .find(|i| {
                    matches!(ws.tree.rows[*i], crate::session_tree::Row::Session { entry, .. }
                        if ws.saved_entries()[entry as usize].name == name)
                })
                .expect("a row")
        });
        cx.run_until_parked();
        let selector: &'static str = Box::leak(format!("session-row-{row}").into_boxed_str());
        let at = cx.debug_bounds(selector).expect(selector).center();
        for k in 1..=n {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: m,
                click_count: k,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: m,
                click_count: k,
            });
        }
        cx.run_until_parked();
    }

    fn active_key(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> u64 {
        ws.read_with(cx, |ws, _| ws.tabs[ws.active_of(MAIN_STRIP)].key())
    }

    #[test]
    fn one_click_shows_the_open_tab_and_never_connects() {
        in_profile("workspace::open_session_click_ui_tests::one_click_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by one_click_shows_the_open_tab_and_never_connects"]
    fn one_click_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, b) = ws.update(cx, |ws, cx| {
            let a = live_tab(ws, "alpha", None, cx);
            let b = live_tab(ws, "beta", Some("prod"), cx);
            let idle = Entry {
                name: "idle".into(),
                host: "idle.example.test".into(),
                ..Entry::default()
            };
            ws.store.as_mut().expect("store").add(idle).expect("add");
            (a, b)
        });
        let tabs = ws.read_with(cx, |ws, _| ws.tabs.len());
        click(&ws, "alpha", 1, Modifiers::none(), cx);
        assert_eq!(active_key(&ws, cx), a);
        click(&ws, "beta", 1, Modifiers::none(), cx);
        assert_eq!(active_key(&ws, cx), b);
        assert!(
            ws.update_in(cx, |ws, window, _| ws.tree.focus.is_focused(window)),
            "the keyboard stays in the list, not in the PROD terminal"
        );
        // Not open: selected only, nothing opens.
        click(&ws, "idle", 1, Modifiers::none(), cx);
        assert_eq!(active_key(&ws, cx), b);
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.selected.clone()),
            Some(id_of(&ws, "idle", cx))
        );
        // A selecting click only selects.
        click(&ws, "alpha", 1, Modifiers::shift(), cx);
        assert_eq!(active_key(&ws, cx), b);
        // Off: a click only selects, as before.
        ws.update(cx, |ws, _| {
            ws.click_goes_to_tab = false;
            ws.save_settings();
        });
        assert!(!crate::app_settings::load().0.click_goes_to_tab, "saved");
        click(&ws, "alpha", 1, Modifiers::none(), cx);
        assert_eq!(active_key(&ws, cx), b);
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.tabs.len()),
            tabs,
            "no click opened a tab"
        );
    }

    #[test]
    fn the_last_used_tab_wins_when_a_session_is_open_twice() {
        in_profile("workspace::open_session_click_ui_tests::last_used_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_last_used_tab_wins_when_a_session_is_open_twice"]
    fn last_used_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (first, second, other) = ws.update(cx, |ws, cx| {
            let first = live_tab(ws, "alpha", None, cx);
            let second = live_tab(ws, "tmp", None, cx);
            let other = live_tab(ws, "other", None, cx);
            let id = ws.saved_entries()[0].id.clone();
            let i = ws.tab_index(second).expect("open");
            if let Tab::Terminal(t) = &mut ws.tabs[i] {
                t.panes[0].session = Some(id);
            }
            (first, second, other)
        });
        for (used, want) in [(second, second), (first, first)] {
            ws.update_in(cx, |ws, window, cx| {
                for key in [used, other] {
                    let i = ws.tab_index(key).expect("open");
                    ws.activate(i, window, cx);
                }
            });
            cx.run_until_parked();
            click(&ws, "alpha", 1, Modifiers::none(), cx);
            assert_eq!(active_key(&ws, cx), want);
        }
    }

    #[test]
    fn a_double_click_doubles_only_a_live_terminal_session() {
        in_profile("workspace::open_session_click_ui_tests::doubles_child");
    }

    /// The decision only: really opening a tab here would start a connection.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_double_click_doubles_only_a_live_terminal_session"]
    fn doubles_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        ws.update(cx, |ws, cx| {
            live_tab(ws, "alpha", None, cx);
            let live = ws.saved_entries()[0].clone();
            for kind in [Kind::Ssh, Kind::Telnet, Kind::Mosh, Kind::Local] {
                assert!(
                    ws.doubles(
                        &Entry {
                            kind,
                            ..live.clone()
                        },
                        cx
                    ),
                    "{kind:?}"
                );
            }
            for kind in [
                Kind::Rdp,
                Kind::Vnc,
                Kind::Serial,
                Kind::Web,
                Kind::Ftp,
                Kind::S3,
            ] {
                assert!(
                    !ws.doubles(
                        &Entry {
                            kind,
                            ..live.clone()
                        },
                        cx
                    ),
                    "{kind:?}"
                );
            }
            let idle = Entry {
                id: "not-open".into(),
                ..live.clone()
            };
            assert!(!ws.doubles(&idle, cx), "no tab: a plain connect");
        });
    }
}

#[cfg(test)]
pub(crate) mod close_guard_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    /// Opens a live SSH tab for a new saved session `name` (environment `env`) at the end; returns its key.
    pub(super) fn live_tab(
        ws: &mut Workspace,
        name: &str,
        env: Option<&str>,
        cx: &mut Context<Workspace>,
    ) -> u64 {
        live_tab_in(ws, name, env, None, cx)
    }

    /// The same, in a container of that host (PROTO-104).
    pub(super) fn live_tab_in(
        ws: &mut Workspace,
        name: &str,
        env: Option<&str>,
        container: Option<myxterm_containers::Place>,
        cx: &mut Context<Workspace>,
    ) -> u64 {
        let host = format!("{name}.example.test");
        let id = ws
            .store
            .as_mut()
            .expect("store")
            .add(Entry {
                name: name.into(),
                host: host.clone(),
                environment: env.map(str::to_string),
                ..Entry::default()
            })
            .expect("add");
        // A stream that never opens: the session's reader thread waits in `connect` for good, so it never posts a
        // notice. A notice (output, or the end of stream once the tab closes) would wake the view's task from a
        // thread GPUI's test scheduler doesn't own, which it rejects as non-deterministic. The pane stays live (not
        // exited) until the tab closes; the parked thread ends with this child test process.
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(|| {
                loop {
                    std::thread::park();
                }
            }),
        };
        let mut target = crate::connect::parse(&format!("ops@{host}")).expect("target");
        target.container = container.map(Box::new);
        let view = TerminalView::open_stream(spec, Identity::Ssh(target), cx).expect("view");
        let pane = Pane {
            view,
            session: Some(id),
            files: None,
            conn: None,
            link: None,
            dock: Some(false),
            auto_dock: false,
            member: Member::IDLE,
            guard: Guard::None,
            prod_cluster: false,
        };
        let tab = TermTab::single(pane, cx);
        let key = tab.uid;
        ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
        key
    }

    fn index(ws: &Entity<Workspace>, cx: &mut VisualTestContext, key: u64) -> Option<usize> {
        ws.read_with(cx, |ws, _| ws.tab_index(key))
    }

    /// The open sheet's title and whether it is a PROD sheet; `None`: no sheet is shown.
    fn sheet(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<(String, bool)> {
        ws.read_with(cx, |ws, cx| {
            let tabs = ws.pending_tabs()?;
            let s = ws.close_sheet_text(&tabs, cx);
            Some((s.title, s.prod))
        })
    }

    fn keys(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<u64> {
        ws.read_with(cx, |ws, _| ws.tabs.iter().map(Tab::key).collect())
    }

    fn close_at(ws: &Entity<Workspace>, cx: &mut VisualTestContext, key: u64) {
        let i = index(ws, cx, key).expect("open");
        ws.update_in(cx, |ws, window, cx| ws.request_close(vec![i], window, cx));
        cx.run_until_parked();
    }

    fn confirm(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
        ws.update_in(cx, |ws, window, cx| ws.confirm_pending(window, cx));
        cx.run_until_parked();
    }

    /// A tab that goes by itself (its shell exited, closed from elsewhere): `Workspace::close`.
    fn gone_by_itself(ws: &Entity<Workspace>, cx: &mut VisualTestContext, key: u64) {
        let i = index(ws, cx, key).expect("open");
        ws.update_in(cx, |ws, window, cx| ws.close(i, window, cx));
        cx.run_until_parked();
    }

    #[test]
    fn confirm_close_off_skips_the_sheet_except_for_prod() {
        in_profile("workspace::close_guard_ui_tests::confirm_close_off_child");
    }

    /// Issue #227 (TERM-105): with "Confirm closing live sessions" on (the default) a live tab asks; turned off, a
    /// live non-PROD tab closes at once, a live PROD tab still asks (UI_SPEC §5), and the choice is saved.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by confirm_close_off_skips_the_sheet_except_for_prod"]
    fn confirm_close_off_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (lab, lab2, prod) = ws.update(cx, |ws, cx| {
            (
                live_tab(ws, "lab-1", Some("lab"), cx),
                live_tab(ws, "lab-2", None, cx),
                live_tab(ws, "db-1", Some("prod"), cx),
            )
        });
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.confirm_close), "on by default");
        close_at(&ws, cx, lab);
        assert!(sheet(&ws, cx).is_some(), "on: a live tab asks");
        ws.update_in(cx, |ws, window, cx| {
            ws.pending_close = None;
            ws.activate(ws.active_in(window), window, cx);
            // The Settings switch's own handler.
            ws.confirm_close = false;
            ws.save_settings();
        });
        cx.run_until_parked();
        assert!(
            !crate::app_settings::load().0.confirm_close_live,
            "the choice is saved"
        );
        close_at(&ws, cx, lab);
        assert!(sheet(&ws, cx).is_none(), "off: no sheet");
        assert_eq!(index(&ws, cx, lab), None, "the live LAB tab closed at once");
        close_at(&ws, cx, lab2);
        assert_eq!(index(&ws, cx, lab2), None, "and an untagged one");
        close_at(&ws, cx, prod);
        let (_, is_prod) = sheet(&ws, cx).expect("PROD always asks");
        assert!(is_prod);
        assert!(index(&ws, cx, prod).is_some(), "not closed before Close");
        confirm(&ws, cx);
        assert_eq!(index(&ws, cx, prod), None);
    }

    #[test]
    fn no_two_tabs_share_a_key() {
        in_profile("workspace::close_guard_ui_tests::keys_child");
    }

    /// QA (Linux): About was opened first (to read the build), later terminal tabs; closing the live PROD tab showed
    /// "Close “About MyXterm”?" with no live session. The fifth terminal tab's key used to be About's.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by no_two_tabs_share_a_key"]
    fn keys_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        ws.update_in(cx, |ws, window, cx| ws.open_about(window, cx));
        let mut prod = Vec::new();
        for n in 0..12 {
            ws.update_in(cx, |ws, window, cx| {
                prod.push(live_tab(ws, &format!("prod-{n}"), Some("prod"), cx));
                if n == 3 {
                    ws.open_credentials(window, cx);
                }
                if n == 7 {
                    ws.open_keys(window, cx);
                }
            });
        }
        cx.run_until_parked();
        let all = keys(&ws, cx);
        let mut unique = all.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            unique.len(),
            all.len(),
            "every tab has its own key: {all:x?}"
        );
        // A key handed out later is never one of an open tab's.
        let later: Vec<u64> = ws.update(cx, |_, cx| (0..500).map(|_| next_tab_uid(cx)).collect());
        assert!(later.iter().all(|k| !all.contains(k)));
        for (n, key) in prod.into_iter().enumerate() {
            close_at(&ws, cx, key);
            let (title, is_prod) = sheet(&ws, cx).expect("a live tab asks first");
            assert!(title.contains(&format!("prod-{n}")), "{n}: {title}");
            assert!(is_prod, "{n}");
            confirm(&ws, cx);
            assert_eq!(index(&ws, cx, key), None, "{n}: the PROD tab closed");
            assert!(
                ws.read_with(cx, |ws, _| ws
                    .tabs
                    .iter()
                    .any(|t| matches!(t, Tab::About(_)))),
                "{n}: About stays"
            );
        }
    }

    #[test]
    fn the_sheet_closes_its_tab_after_other_tabs_change() {
        in_profile("workspace::close_guard_ui_tests::others_change_child");
    }

    /// Sheet open for the PROD tab; meanwhile a tab before it closes by itself (indices shift), a live tab opens and
    /// the PROD tab is dragged to another place. The sheet still names the PROD tab; confirming closes it and only it.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_sheet_closes_its_tab_after_other_tabs_change"]
    fn others_change_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (stg, quiet, prod) = ws.update_in(cx, |ws, window, cx| {
            ws.open_about(window, cx);
            let stg = live_tab(ws, "stg-web", Some("staging"), cx);
            let quiet = live_tab(ws, "lab-sw", Some("lab"), cx);
            let prod = live_tab(ws, "prod-db", Some("prod"), cx);
            (stg, quiet, prod)
        });
        cx.run_until_parked();
        close_at(&ws, cx, prod);
        assert!(sheet(&ws, cx).expect("asks").0.contains("prod-db"));
        // A tab before it goes by itself: every index after it shifts.
        gone_by_itself(&ws, cx, quiet);
        let (title, is_prod) = sheet(&ws, cx).expect("still asks");
        assert!(title.contains("prod-db") && is_prod, "{title}");
        // A live tab opens, and the PROD tab is dragged to the front.
        let new = ws.update(cx, |ws, cx| live_tab(ws, "prod-new", Some("prod"), cx));
        let from = index(&ws, cx, prod).expect("open");
        ws.update(cx, |ws, cx| ws.move_tab(from, 1, cx));
        cx.run_until_parked();
        let (title, _) = sheet(&ws, cx).expect("still asks");
        assert!(title.contains("prod-db"), "{title}");
        confirm(&ws, cx);
        assert_eq!(
            index(&ws, cx, prod),
            None,
            "the PROD tab asked about closed"
        );
        assert!(index(&ws, cx, stg).is_some(), "the other live tab stays");
        assert!(
            index(&ws, cx, new).is_some(),
            "a tab opened meanwhile stays"
        );
        assert!(ws.read_with(cx, |ws, _| {
            ws.tabs.iter().any(|t| matches!(t, Tab::About(_)))
        }));
        assert!(sheet(&ws, cx).is_none());

        // "Close other tabs" style: two tabs asked; one goes by itself, the sheet now names the other and closes it.
        let a = ws.update(cx, |ws, cx| live_tab(ws, "prod-a", Some("prod"), cx));
        let (ia, inew) = (index(&ws, cx, a).unwrap(), index(&ws, cx, new).unwrap());
        ws.update_in(cx, |ws, window, cx| {
            ws.request_close(vec![ia, inew], window, cx)
        });
        cx.run_until_parked();
        gone_by_itself(&ws, cx, a);
        let (title, _) = sheet(&ws, cx).expect("still asks for the other one");
        assert!(title.contains("prod-new"), "{title}");
        confirm(&ws, cx);
        assert_eq!(index(&ws, cx, new), None);
        assert!(index(&ws, cx, stg).is_some(), "never closed: not asked");
    }

    #[test]
    fn the_sheet_goes_away_when_its_tab_is_gone() {
        in_profile("workspace::close_guard_ui_tests::target_gone_child");
    }

    /// Sheet open for the PROD tab; the PROD tab goes by itself. The sheet goes away, and a confirm that still
    /// arrives (a click already on its way) closes nothing.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_sheet_goes_away_when_its_tab_is_gone"]
    fn target_gone_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (stg, prod) = ws.update_in(cx, |ws, window, cx| {
            let stg = live_tab(ws, "stg-web", Some("staging"), cx);
            let prod = live_tab(ws, "prod-db", Some("prod"), cx);
            ws.open_about(window, cx);
            (stg, prod)
        });
        cx.run_until_parked();
        close_at(&ws, cx, prod);
        assert!(sheet(&ws, cx).is_some());
        gone_by_itself(&ws, cx, prod);
        assert!(sheet(&ws, cx).is_none(), "nothing left to ask about");
        assert!(ws.read_with(cx, |ws, _| ws.pending_close.is_none()));
        let before = keys(&ws, cx);
        confirm(&ws, cx);
        assert_eq!(keys(&ws, cx), before, "nothing closes");
        assert!(index(&ws, cx, stg).is_some());

        // A quit's sheet counts the tabs open now, a PROD tab opened after the question included.
        let ok = ws.update_in(cx, |ws, window, cx| ws.request_quit(window, cx));
        assert!(!ok, "a live tab asks before quitting");
        let p2 = ws.update(cx, |ws, cx| live_tab(ws, "prod-late", Some("prod"), cx));
        cx.run_until_parked();
        let hosts = ws.read_with(cx, |ws, cx| {
            let s = ws.close_sheet_text(&ws.pending_tabs().expect("quit sheet"), cx);
            assert!(s.prod, "the PROD tab opened meanwhile is counted");
            s.hosts.len()
        });
        assert_eq!(hosts, 2);
        // The PROD tab goes again: the quit stays a quit (Cancel / Quit), never silently dropped.
        gone_by_itself(&ws, cx, p2);
        assert!(sheet(&ws, cx).is_some());
        assert!(ws.read_with(cx, |ws, _| ws.pending_quit));
    }
}

#[cfg(test)]
mod settings_scroll_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use crate::page_scroll::PageScroll;
    use gpui::{
        Modifiers, MouseButton, Pixels, ScrollDelta, ScrollEvent, TestAppContext, TouchPhase,
        VisualTestContext,
    };

    #[test]
    fn the_settings_page_scrolls() {
        in_profile("workspace::settings_scroll_ui_tests::settings_scroll_child");
    }

    /// REG-161 (BUG-098): in a 1024x700 window the Settings page is taller than the window; the wheel moves it.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_settings_page_scrolls"]
    fn settings_scroll_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        ws.update_in(cx, |ws, window, cx| ws.open_settings(window, cx));
        cx.run_until_parked();
        let s = ws.read_with(cx, |ws, _| ws.settings_scroll.clone());
        assert!(
            s.handle.max_offset().y > px(0.0),
            "the page is taller than the window"
        );
        wheel(cx, &s, -5.0);
        assert!(
            s.handle.offset().y < px(0.0),
            "the wheel moves the settings page"
        );
    }

    #[test]
    fn settings_show_one_section_and_fold_long_help() {
        in_profile("workspace::settings_scroll_ui_tests::settings_sections_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by settings_show_one_section_and_fold_long_help"]
    fn settings_sections_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        cx.simulate_resize(gpui::size(px(1280.0), px(1000.0)));
        ws.update_in(cx, |ws, window, cx| ws.open_settings(window, cx));
        cx.run_until_parked();
        let click = |cx: &mut VisualTestContext, what: &'static str| {
            let b = cx.debug_bounds(what).unwrap_or_else(|| panic!("{what}"));
            cx.simulate_click(b.center(), Modifiers::none());
            cx.run_until_parked();
        };
        assert!(cx.debug_bounds("setting-row-theme").is_some());
        // The long help of Interface size: one sentence, all of it, one sentence again.
        let text = |cx: &mut VisualTestContext| {
            cx.debug_bounds("setting-text-ui_scale")
                .expect("row")
                .size
                .height
        };
        let short = text(cx);
        click(cx, "setting-more-ui_scale");
        assert!(text(cx) > short, "More shows the rest");
        click(cx, "setting-more-ui_scale");
        assert_eq!(text(cx), short);
        // One section: only its rows.
        click(cx, "settings-section-Terminal");
        assert!(cx.debug_bounds("setting-row-theme").is_none());
        assert!(cx.debug_bounds("setting-row-terminal_font").is_some());
        // Help > Keyboard shortcuts: all commands with keys, moved by the wheel, filtered by keys.
        ws.update_in(cx, |ws, window, cx| ws.open_shortcuts(window, cx));
        cx.run_until_parked();
        let rows = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                let p = ws.palette.as_ref().expect("the list");
                (
                    ws.palette_items(&p.input.read(cx).text(), cx).0.len(),
                    p.selected,
                )
            })
        };
        let (all, chosen) = rows(cx);
        assert!(all > 25 && chosen.is_none(), "{all} {chosen:?}");
        let at = cx.debug_bounds("palette-list").expect("drawn").center();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_event(gpui::ScrollEvent {
            position: at,
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, -500.0)),
            modifiers: Default::default(),
            touch_phase: gpui::TouchPhase::Moved,
            ..Default::default()
        });
        cx.run_until_parked();
        assert_eq!(rows(cx).1, None, "the wheel chooses nothing");
        let scrolled = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                let s = &ws.palette.as_ref().expect("the list").scroll;
                (s.offset().y, s.max_offset().y)
            })
        };
        let (at, max) = scrolled(cx);
        assert!(max > px(0.0) && at == -max, "at the end: {at:?} of {max:?}");
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert_eq!(
            scrolled(cx).0,
            px(0.0),
            "the first row is chosen and in view"
        );
        for _ in 1..all {
            cx.simulate_keystrokes("down");
        }
        cx.run_until_parked();
        assert_eq!(rows(cx).1, Some(all - 1));
        cx.run_until_parked();
        let (at, max) = scrolled(cx);
        assert!(
            at <= -max + px(7.0),
            "the last row is in view: {at:?} of {max:?}"
        );
        cx.simulate_input("new session");
        cx.run_until_parked();
        assert_eq!(rows(cx), (1, Some(0)));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        // From the search box: Settings opens at that row.
        let i = settings_page::SETTINGS
            .iter()
            .position(|d| d.id == "tab_width")
            .expect("a setting");
        ws.update_in(cx, |ws, window, cx| {
            ws.run_palette_item(PaletteItem::Setting(i), false, false, window, cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("setting-row-tab_width").is_some());
        assert!(cx.debug_bounds("setting-row-theme").is_none());
        // A search looks in every section and shows the help whole; choosing a section ends it.
        ws.update(cx, |ws, cx| {
            let search = ws.settings_search.clone().expect("the search field");
            search.update(cx, |i, cx| i.set_text("interface size", cx));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("setting-row-ui_scale").is_some());
        assert!(cx.debug_bounds("setting-more-ui_scale").is_none());
        click(cx, "settings-section-Terminal");
        assert!(
            cx.debug_bounds("setting-row-ui_scale").is_none(),
            "the search is cleared"
        );
    }

    #[test]
    fn right_click_paste_in_prod_is_allowed_only_after_the_question() {
        in_profile("workspace::settings_scroll_ui_tests::prod_right_paste_child");
    }

    /// Issue #467: the switch only asks; "Allow" turns the setting on and saves it, Cancel and leaving the page don't.
    /// Turning it off asks nothing.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by right_click_paste_in_prod_is_allowed_only_after_the_question"]
    fn prod_right_paste_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        cx.simulate_resize(gpui::size(px(1280.0), px(1000.0)));
        ws.update_in(cx, |ws, window, cx| ws.open_settings(window, cx));
        cx.run_until_parked();
        // Only this row, so it is on screen.
        let find = |cx: &mut VisualTestContext| {
            ws.update(cx, |ws, cx| {
                let search = ws.settings_search.clone().expect("the search field");
                search.update(cx, |i, cx| i.set_text("right-click paste in PROD", cx));
                cx.notify();
            });
            cx.run_until_parked();
        };
        find(cx);
        // Where the switch is (and then Cancel), or on Allow.
        let click = |allow: bool, cx: &mut VisualTestContext| {
            let at = if allow {
                cx.debug_bounds("prod-right-paste-allow")
                    .expect("Allow")
                    .center()
            } else {
                let b = cx
                    .debug_bounds("setting-control-prod_right_paste")
                    .expect("the row");
                gpui::point(b.right() - px(16.0), b.center().y)
            };
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
        };
        let wait = |ms: u64, cx: &mut VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(ms));
            cx.run_until_parked();
        };
        let state = |cx: &mut VisualTestContext| {
            let (on, ask) = ws.read_with(cx, |ws, _| {
                (ws.prod_right_paste, ws.prod_right_paste_ask.is_some())
            });
            (on, ask, crate::app_settings::load().0.prod_right_paste)
        };
        assert_eq!(state(cx), (false, false, false));
        click(false, cx);
        assert_eq!(state(cx), (false, true, false), "asks first");
        assert!(
            cx.update(|window, cx| ws.read(cx).prod_right_paste_focus.is_focused(window)),
            "the keyboard is on Cancel"
        );
        click(false, cx);
        assert_eq!(
            state(cx),
            (false, false, false),
            "a double click asks and cancels"
        );
        click(false, cx);
        click(true, cx);
        assert_eq!(
            state(cx),
            (false, true, false),
            "too soon after the question to be an answer"
        );
        wait(31_000, cx);
        assert_eq!(
            state(cx),
            (false, false, false),
            "the question doesn't wait for a stray click"
        );
        click(false, cx);
        ws.update_in(cx, |ws, window, cx| ws.open_settings(window, cx));
        cx.run_until_parked();
        assert_eq!(state(cx), (false, false, false), "a new visit starts over");
        find(cx);
        click(false, cx);
        wait(600, cx);
        click(true, cx);
        assert_eq!(state(cx), (true, false, true), "Allow");
        click(false, cx);
        assert_eq!(state(cx), (false, false, false), "off at once");
    }

    #[test]
    fn custom_terminal_colours_apply_from_the_settings_field() {
        in_profile("workspace::settings_scroll_ui_tests::custom_colours_child");
    }

    /// Issue #238: the reporter's palette script pasted into Settings > Terminal > Custom colours and Enter: every
    /// pane's palette gets the colours (foreground, background and cursor too) and they are saved. A list that isn't
    /// 16 to 19 colours keeps the colours in use and says why; an empty field goes back to the scheme's colours.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by custom_terminal_colours_apply_from_the_settings_field"]
    fn custom_colours_child(cx: &mut TestAppContext) {
        use myxterm_terminal::{CLASSIC_COLORS, ColorOverrides};
        let (ws, cx) = open(cx, 0);
        ws.update_in(cx, |ws, window, cx| ws.open_settings(window, cx));
        cx.run_until_parked();
        ws.update(cx, |ws, cx| ws.show_settings_section("Terminal", cx));
        cx.run_until_parked();
        let input = ws
            .read_with(cx, |ws, _| ws.term_ui.colors_input.clone())
            .expect("the colours field");
        let enter = |text: &str, cx: &mut VisualTestContext| {
            input.update_in(cx, |i, window, cx| {
                i.set_text(text, cx);
                window.focus(&i.focus_handle(cx), cx);
            });
            cx.run_until_parked();
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
        };
        let script = "colors=( '#000000' '#BB0000' '#00BB00' '#BBBB00' '#0000BB' '#BB00BB' '#00BBBB' '#BBBBBB' \
                      '#555555' '#FF5555' '#55FF55' '#FFFF55' '#5555FF' '#FF55FF' '#55FFFF' '#FFFFFF' ) \
                      printf '\\033]10;#BBBBBB\\007' printf '\\033]11;#000000\\007' printf '\\033]12;#00FF00\\007'";
        enter(script, cx);
        let classic = ColorOverrides::from_list(&CLASSIC_COLORS);
        let look = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |_, cx| crate::theme::terminal_look(cx).colors)
        };
        assert_eq!(look(cx), Some(classic), "applied to the panes' look");
        let p = ws.read_with(cx, |_, cx| {
            crate::theme::terminal_look(cx).palette_for(crate::theme::theme())
        });
        assert_eq!(
            (p.ansi[4], p.background, p.cursor),
            (0x0000BB, 0x000000, 0x00FF00)
        );
        assert_eq!(
            crate::app_settings::load().0.terminal_colors.len(),
            19,
            "saved"
        );
        // Two colours: refused with a reason, the colours in use stay.
        enter("#112233 #445566", cx);
        assert_eq!(look(cx), Some(classic));
        assert!(
            ws.read_with(cx, |ws, _| ws.term_ui.colors_error.clone())
                .is_some_and(|e| e.contains("Found 2 colours")),
        );
        // Empty: the scheme's own colours again, and the error is gone.
        enter("", cx);
        assert_eq!(look(cx), None);
        assert!(ws.read_with(cx, |ws, _| ws.term_ui.colors_error.is_none()));
        assert!(crate::app_settings::load().0.terminal_colors.is_empty());
    }

    #[test]
    fn every_tool_page_scrolls_to_its_end_with_the_wheel_and_the_scrollbar() {
        in_profile("workspace::settings_scroll_ui_tests::every_page_child");
    }

    #[test]
    fn tab_never_leaves_the_focus_out_of_sight() {
        in_profile("workspace::settings_scroll_ui_tests::tab_child");
    }

    /// WCAG 2.2 "focus not obscured": Tab through every tool page in a small window; each control it stops at says
    /// where it is ([`crate::reveal::mark`]), and that is inside the window and, for one of the page's, in its view.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by tab_never_leaves_the_focus_out_of_sight"]
    fn tab_child(cx: &mut TestAppContext) {
        use crate::reveal::tests::SHOWN;
        type Open = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
        let pages: [Open; 11] = [
            |_, _, _| {}, // the Hosts page, open already
            |ws, w, cx| ws.open_settings(w, cx),
            |ws, w, cx| ws.open_updates(w, cx),
            |ws, w, cx| ws.open_about(w, cx),
            |ws, w, cx| ws.open_help(HelpAt::Pages, w, cx),
            |ws, w, cx| ws.open_workspaces_page(w, cx),
            |ws, w, cx| ws.open_credentials(w, cx),
            |ws, w, cx| ws.open_tunnels(w, cx),
            |ws, w, cx| ws.open_nettools(w, cx),
            |ws, w, cx| ws.open_keys(w, cx),
            |ws, w, cx| ws.open_run_on(w, cx),
        ];
        let (ws, cx) = open(cx, 40);
        cx.update(|_, cx| {
            crate::bindings(cx);
            crate::text_input::bind_keys(cx);
            crate::reveal::watch_keys(cx);
        });
        cx.simulate_resize(gpui::size(px(800.0), px(500.0)));
        let mut wrong = Vec::new();
        let mut seen = Vec::new();
        for open_page in pages {
            ws.update_in(cx, open_page);
            cx.run_until_parked();
            let (name, s) = ws.read_with(cx, |ws, cx| match ws.tabs[ws.active_of(MAIN_STRIP)] {
                Tab::Home => ("Hosts", ws.home_scroll.clone()),
                _ => {
                    let (name, s) = active_page(ws, cx);
                    (name, s.handle)
                }
            });
            let mut scrolled = false;
            let mut stops = 0;
            for n in 0..180 {
                let before = cx.update(|window, cx| window.focused(cx));
                SHOWN.set(None);
                cx.simulate_keystrokes("tab");
                cx.run_until_parked();
                let now = cx.update(|window, cx| window.focused(cx));
                if now == before {
                    continue;
                }
                stops += 1;
                scrolled |= s.offset().y < px(0.0);
                let view = s.bounds();
                match SHOWN.get() {
                    None => wrong.push(format!("{name}, Tab {n}: doesn't say where it is")),
                    Some(b) if b.top() < px(0.0) || b.bottom() > px(500.0) => {
                        wrong.push(format!("{name}, Tab {n}: {b:?} is outside the window"))
                    }
                    Some(b)
                        if b.left() >= view.left()
                            && b.right() <= view.right()
                            && b.bottom() > view.top()
                            && b.top() < view.bottom()
                            && (b.top() < view.top() || b.bottom() > view.bottom()) =>
                    {
                        wrong.push(format!("{name}, Tab {n}: {b:?} is cut off by {view:?}"))
                    }
                    Some(_) => {}
                }
            }
            // A page that is only a little too long may have nothing but text below its last control; how much that is
            // depends on the system's font. A control that is cut off is found above.
            let long = s.max_offset().y > s.bounds().size.height * 0.25;
            if stops < 5 || (long && !scrolled) {
                wrong.push(format!(
                    "{name}: {stops} stops, scrolled: {scrolled}, of {:?}",
                    s.max_offset().y
                ));
            }
            seen.push(format!("{name} {stops} {scrolled} {:?}", s.max_offset().y));
        }
        assert!(wrong.is_empty(), "{seen:#?}\n{}", wrong.join("\n"));
    }

    /// The page shown in the active tab, and its scroll position.
    fn active_page(ws: &Workspace, cx: &App) -> (&'static str, PageScroll) {
        match &ws.tabs[ws.active_of(MAIN_STRIP)] {
            Tab::Settings => ("Settings", ws.settings_scroll.clone()),
            Tab::Updates => ("Updates", ws.updates_scroll.clone()),
            Tab::Workspaces => ("Workspaces", ws.workspaces_scroll.clone()),
            Tab::About(v) => ("About", v.read(cx).scroll.clone()),
            Tab::Help(v) => ("Help", v.read(cx).scroll.clone()),
            Tab::Credentials(v) => ("Credentials", v.read(cx).scroll.clone()),
            Tab::Tunnels(v) => ("Tunnels", v.read(cx).scroll.clone()),
            Tab::NetTools(v) => ("Network tools", v.read(cx).scroll.clone()),
            Tab::Keys(v) => ("SSH keys", v.read(cx).scroll.clone()),
            Tab::RunOn(v) => ("Run on hosts", v.read(cx).scroll.clone()),
            _ => panic!("not a tool page"),
        }
    }

    /// One wheel event of `lines` lines over the middle of the page.
    fn wheel(cx: &mut VisualTestContext, s: &PageScroll, lines: f32) {
        wheel_at(cx, s.handle.bounds().center(), lines);
    }

    /// One wheel event of `lines` lines at `at` (window px), the pointer moved there first.
    fn wheel_at(cx: &mut VisualTestContext, at: gpui::Point<Pixels>, lines: f32) {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Lines(gpui::point(0.0, lines)),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    /// REG-166 (BUG-110, QA B27): in an 800x500 window (QA's size) and in a 1024x700 one every tool
    /// page that is taller than its area scrolls with the wheel to its very end, shows a scrollbar thumb, and
    /// dragging the thumb moves the page. QA saw the Updates page stay at the top on Windows and Linux; Settings,
    /// Updates and About must be taller than an 800x500 window.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by every_tool_page_scrolls_to_its_end_with_the_wheel_and_the_scrollbar"]
    fn every_page_child(cx: &mut TestAppContext) {
        type Open = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
        let pages: [(Open, bool); 10] = [
            (|ws, w, cx| ws.open_settings(w, cx), true),
            (|ws, w, cx| ws.open_updates(w, cx), true),
            (|ws, w, cx| ws.open_about(w, cx), true),
            (|ws, w, cx| ws.open_help(HelpAt::Pages, w, cx), true),
            (|ws, w, cx| ws.open_tunnels(w, cx), false),
            (|ws, w, cx| ws.open_credentials(w, cx), false),
            (|ws, w, cx| ws.open_keys(w, cx), false),
            (|ws, w, cx| ws.open_nettools(w, cx), false),
            (|ws, w, cx| ws.open_run_on(w, cx), false),
            (|ws, w, cx| ws.open_workspaces_page(w, cx), false),
        ];
        let (ws, cx) = open(cx, 0);
        let mut scrolled = Vec::new();
        for (w, h) in [(800.0, 500.0), (1024.0, 700.0)] {
            cx.simulate_resize(gpui::size(px(w), px(h)));
            cx.run_until_parked();
            for (open_page, tall) in pages {
                ws.update_in(cx, open_page);
                cx.run_until_parked();
                let (name, s) = ws.read_with(cx, active_page);
                s.handle.set_offset(gpui::point(px(0.0), px(0.0)));
                cx.update(|window, _| window.refresh());
                cx.run_until_parked();
                let max = s.handle.max_offset().y;
                eprintln!(
                    "{w}x{h} {name}: max offset {max:?}, area {:?}",
                    s.handle.bounds()
                );
                if max <= px(1.0) {
                    assert!(!tall || w > 800.0, "{name} fits an {w}x{h} window?");
                    assert!(
                        s.thumb_centre().is_none(),
                        "{name}: no scrollbar when nothing scrolls"
                    );
                    continue;
                }
                scrolled.push(format!("{w}x{h} {name}"));
                // The wheel, a little and then far: down to the very end, never past it.
                wheel(cx, &s, -3.0);
                let y = s.handle.offset().y;
                assert!(
                    y < px(0.0),
                    "{w}x{h} {name}: the wheel moves the page ({y:?})"
                );
                wheel(cx, &s, -10_000.0);
                let y = s.handle.offset().y;
                assert!(
                    (y + max).abs() < px(1.0),
                    "{w}x{h} {name}: the wheel reaches the end ({y:?} of {max:?})"
                );
                wheel(cx, &s, 10_000.0);
                assert_eq!(
                    s.handle.offset().y,
                    px(0.0),
                    "{w}x{h} {name}: and back to the top"
                );
                // The scrollbar: a thumb at the right edge; dragging it down moves the page down.
                let thumb = s
                    .thumb_centre()
                    .unwrap_or_else(|| panic!("{w}x{h} {name}: a scrollbar thumb"));
                cx.simulate_mouse_move(thumb, None, Modifiers::none());
                cx.simulate_mouse_down(thumb, MouseButton::Left, Modifiers::none());
                let to = gpui::point(thumb.x, thumb.y + px(60.0));
                cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
                cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
                cx.run_until_parked();
                let y = s.handle.offset().y;
                assert!(
                    y < px(0.0),
                    "{w}x{h} {name}: dragging the thumb moves the page ({y:?})"
                );
                // A press on the track below the thumb moves a screen further.
                let thumb = s.thumb_centre().expect("thumb");
                let below = gpui::point(thumb.x, s.handle.bounds().bottom() - px(4.0));
                let before = s.handle.offset().y;
                cx.simulate_mouse_move(below, None, Modifiers::none());
                cx.simulate_click(below, Modifiers::none());
                cx.run_until_parked();
                assert!(
                    s.handle.offset().y < before || (before + max).abs() < px(1.0),
                    "{w}x{h} {name}: the track pages down"
                );
            }
        }
        eprintln!("scrolled: {scrolled:?}");
        assert!(scrolled.len() >= 8, "{scrolled:?}");
    }

    #[test]
    fn a_narrow_workspaces_page_keeps_names_readable() {
        in_profile("workspace::settings_scroll_ui_tests::narrow_workspaces_child");
    }

    /// QA task 28 at 150 %: the row's buttons took the whole width and the text beside them went down one letter wide.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_narrow_workspaces_page_keeps_names_readable"]
    fn narrow_workspaces_child(cx: &mut TestAppContext) {
        use myxterm_sessions::workspaces::{SavedPane, SavedTab};
        let (ws, cx) = open(cx, 1);
        ws.update_in(cx, |ws, w, cx| ws.open_workspaces_page(w, cx));
        ws.update(cx, |ws, cx| {
            let tab = SavedTab {
                panes: vec![SavedPane::local(None)],
                ..Default::default()
            };
            let saved = ws.saved_workspaces().expect("workspaces");
            saved.create("Night shift", vec![tab], 0).expect("create");
            cx.notify();
        });
        for w in [1200.0, 760.0, 620.0, 480.0] {
            cx.simulate_resize(gpui::size(px(w), px(500.0)));
            cx.run_until_parked();
            let text = cx.debug_bounds("wsp-row-text-0").expect("the row");
            assert!(text.size.width >= px(120.0), "{w}: {text:?}");
            assert!(text.size.height <= px(80.0), "{w}: {text:?}");
        }
    }

    #[test]
    fn the_wheel_anywhere_over_a_tool_page_scrolls_it() {
        in_profile("workspace::settings_scroll_ui_tests::wheel_anywhere_child");
    }

    /// REG-179 (BUG-123, QA B28): the wheel turned anywhere over a tool page moves it, not only over its middle:
    /// over the header, an empty state, body text, cards and inner lists. For each page taller than its area, at 795x526
    /// (QA's window), 800x500 and 1024x700, a grid of points over the page (all but the scrollbar strip): from the top
    /// a turn down moves the page, and from the end a turn up does.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_wheel_anywhere_over_a_tool_page_scrolls_it"]
    fn wheel_anywhere_child(cx: &mut TestAppContext) {
        type Open = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
        let pages: [Open; 9] = [
            |ws, w, cx| ws.open_settings(w, cx),
            |ws, w, cx| ws.open_updates(w, cx),
            |ws, w, cx| ws.open_about(w, cx),
            |ws, w, cx| ws.open_tunnels(w, cx),
            |ws, w, cx| ws.open_credentials(w, cx),
            |ws, w, cx| ws.open_keys(w, cx),
            |ws, w, cx| ws.open_nettools(w, cx),
            |ws, w, cx| ws.open_run_on(w, cx),
            |ws, w, cx| ws.open_workspaces_page(w, cx),
        ];
        const XS: [f32; 6] = [0.02, 0.2, 0.4, 0.5, 0.7, 0.95];
        const YS: [f32; 9] = [0.01, 0.06, 0.12, 0.2, 0.35, 0.5, 0.65, 0.8, 0.97];
        let (ws, cx) = open(cx, 30);
        // A fresh profile shows the "update checks are on" toast bottom-right; a toast takes the wheel over its own
        // area, and this test is about the pages. OK, as the user would.
        ws.update(cx, |ws, _| ws.upd.acknowledge());
        cx.run_until_parked();
        let mut missed = Vec::new();
        let mut checked = Vec::new();
        // 720x450 as well: the first-run update question used to take a row above the content, which made more pages
        // taller than their area; the notice that replaced it is a toast, so a smaller window keeps the coverage.
        for (w, h) in [
            (720.0, 450.0),
            (795.0, 526.0),
            (800.0, 500.0),
            (1024.0, 700.0),
        ] {
            cx.simulate_resize(gpui::size(px(w), px(h)));
            cx.run_until_parked();
            for open_page in pages {
                ws.update_in(cx, open_page);
                cx.run_until_parked();
                let (name, s) = ws.read_with(cx, active_page);
                let set = |cx: &mut VisualTestContext, y: Pixels| {
                    s.handle.set_offset(gpui::point(px(0.0), y));
                    cx.update(|window, _| window.refresh());
                    cx.run_until_parked();
                };
                set(cx, px(0.0));
                let max = s.handle.max_offset().y;
                if max <= px(1.0) {
                    continue;
                }
                checked.push(format!(
                    "{w}x{h} {name} max {max:?} area {:?}",
                    s.handle.bounds().size
                ));
                let b = s.handle.bounds();
                let width = f32::from(b.size.width) - 16.0;
                let height = f32::from(b.size.height);
                for fy in YS {
                    for fx in XS {
                        let at = gpui::point(
                            b.left() + px((width * fx).round()),
                            b.top() + px((height * fy).round()),
                        );
                        set(cx, px(0.0));
                        wheel_at(cx, at, -3.0);
                        if s.handle.offset().y >= px(0.0) {
                            missed.push(format!("{w}x{h} {name} down at {fx},{fy} {at:?}"));
                        }
                        set(cx, -max);
                        wheel_at(cx, at, 3.0);
                        if s.handle.offset().y <= -max {
                            missed.push(format!("{w}x{h} {name} up at {fx},{fy} {at:?}"));
                        }
                    }
                }
            }
        }
        eprintln!("checked: {checked:?}");
        assert!(
            missed.is_empty(),
            "the wheel did nothing at:\n{}",
            missed.join("\n")
        );
        assert!(checked.len() >= 20, "{checked:?}");
    }
}

/// QA B27 (BUG-109): the window's size and place are written to window.toml, by the delayed save and when the window
/// closes with its own button.
#[cfg(test)]
mod window_geometry_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::TestAppContext;

    fn saved() -> Option<crate::window_geometry::Saved> {
        let dir = std::path::PathBuf::from(
            std::env::var_os("MYXTERM_TEST_PROFILE").expect("run by in_profile"),
        );
        let path = myxterm_paths::config_dir()
            .expect("config dir")
            .join("window.toml");
        assert!(
            path.starts_with(&dir),
            "not the throw-away profile: {path:?}"
        );
        let text = std::fs::read_to_string(&path).ok()?;
        crate::window_geometry::parse(&text)
    }

    #[test]
    fn the_window_size_is_written_once_the_window_is_still() {
        in_profile("workspace::window_geometry_ui_tests::still_child");
    }

    /// REG-165: resized to 900x600, nothing else: a moment later window.toml holds 900x600. Before the fix the
    /// delayed save dropped its own task and with it the write; the file was never written.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_window_size_is_written_once_the_window_is_still"]
    fn still_child(cx: &mut TestAppContext) {
        let (_ws, cx) = open(cx, 0);
        cx.simulate_resize(gpui::size(px(900.0), px(600.0)));
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        cx.run_until_parked();
        let s = saved().expect("window.toml written");
        assert_eq!((s.width, s.height), (900.0, 600.0), "{s:?}");
    }

    #[test]
    fn the_window_size_is_written_when_its_close_button_closes_it() {
        in_profile("workspace::window_geometry_ui_tests::close_child");
    }

    /// REG-165: resized, then closed at once with the title-bar button (the window and the workspace are gone
    /// before the app's quit handlers run): window.toml holds the new size.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_window_size_is_written_when_its_close_button_closes_it"]
    fn close_child(cx: &mut TestAppContext) {
        let (_ws, cx) = open(cx, 0);
        cx.simulate_resize(gpui::size(px(910.0), px(610.0)));
        cx.run_until_parked();
        assert!(cx.simulate_close(), "no live sessions: the window closes");
        let s = saved().expect("window.toml written at close");
        assert_eq!((s.width, s.height), (910.0, 610.0), "{s:?}");
    }
}

/// BUG-111: the app's end-of-run work (`Workspace::shutdown`: session logs to the end, the staged update, RDP
/// staging, the crash note, the last tabs and the window's place) runs once when the app ends, whichever way it ends:
/// Quit, or the last window closed with its own button. Closing one of several windows ends nothing app-wide.
#[cfg(test)]
pub(crate) mod quit_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use gpui::TestAppContext;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// How many times `shutdown` did its work in this process (each test runs in its own child process).
    pub(crate) static SHUTDOWNS: AtomicUsize = AtomicUsize::new(0);
    /// How many times the workspace quit the app (`quit_app`; GPUI's quit does nothing in tests).
    pub(crate) static QUITS: AtomicUsize = AtomicUsize::new(0);

    /// How many times `shutdown` would have started MyXterm again.
    pub(crate) static RELAUNCHES: AtomicUsize = AtomicUsize::new(0);

    fn shutdowns() -> usize {
        SHUTDOWNS.load(Ordering::SeqCst)
    }

    /// The app quits (`cx.quit()` from Quit): GPUI's shutdown runs every `on_app_quit` handler. Not
    /// `TestAppContext::quit`, which also frees this test's window context.
    fn quit(cx: &mut gpui::VisualTestContext) {
        cx.cx.update(|app| app.shutdown());
    }

    /// A session log, as a pane would write it, kept open (the pane is still there when the app ends), holding
    /// 20,000 lines and a last line without its newline. Returns the logger (alive) and the file.
    fn session_log() -> (myxterm_sessionlog::Logger, std::path::PathBuf) {
        use myxterm_sessionlog::{Config, Event, Format, IfExists, Names, Timestamps, start};
        let root = std::path::PathBuf::from(
            std::env::var_os("MYXTERM_TEST_PROFILE").expect("run by in_profile"),
        )
        .join("logs");
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let logger = start(
            Config {
                root,
                template: "{host}.log".into(),
                format: Format::Plain,
                timestamps: Timestamps::Off,
                rotate_bytes: None,
                input_lock: None,
                if_exists: IfExists::New,
                header: true,
                resume: None,
            },
            Names {
                folder: String::new(),
                host: "core-sw".into(),
                user: "ops".into(),
                session: "core-sw".into(),
                port: "22".into(),
            },
            move |e| {
                let _ = tx.lock().map(|t| t.send(e));
            },
        )
        .expect("start");
        let path = loop {
            match rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("event")
            {
                Event::Opened { path } => break path,
                Event::Failed(f) => panic!("{f}"),
                _ => {}
            }
        };
        let mut tap = logger.tap();
        for i in 0..20_000u32 {
            tap.observe(format!("line {i}\n").as_bytes());
        }
        tap.observe(b"the last line");
        (logger, path)
    }

    /// The log ends with what was received and its footer.
    fn written_to_the_end(path: &std::path::Path) -> bool {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        lines.len() == 20_000 + 3
            && lines[lines.len() - 2] == "the last line"
            && lines[lines.len() - 1].starts_with("=== MyXterm log · ended ")
    }

    #[test]
    fn closing_the_last_window_with_its_button_ends_the_run_like_quit() {
        in_profile("workspace::quit_tests::close_last_child");
    }

    /// REG-167: the last window closed with its title-bar button (no live sessions: it closes at once), then what
    /// GPUI does next: the window goes, the workspace with it, and the app quits. The session log is written to the
    /// end and the end-of-run work ran, once. Before the fix it ran only from the workspace's `on_app_quit`, which is
    /// gone by the time the app quits after this close: the log kept no end, and no staged update was installed.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by closing_the_last_window_with_its_button_ends_the_run_like_quit"]
    fn close_last_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (logger, path) = session_log();
        let gone = ws.downgrade();
        assert_eq!(shutdowns(), 0);
        assert!(cx.simulate_close(), "no live sessions: the window closes");
        cx.update(|window, _| window.remove_window());
        drop(ws);
        cx.run_until_parked();
        assert!(
            gone.upgrade().is_none(),
            "the workspace went with its window"
        );
        quit(cx);
        assert_eq!(shutdowns(), 1, "the end-of-run work ran, once");
        assert!(
            written_to_the_end(&path),
            "the session log has its end and footer"
        );
        drop(logger);
    }

    #[test]
    fn quit_ends_the_run_once() {
        in_profile("workspace::quit_tests::quit_child");
    }

    /// REG-167: Quit (menu, keys, the drawn close button) runs the same work, once.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by quit_ends_the_run_once"]
    fn quit_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (logger, path) = session_log();
        quit(cx);
        assert_eq!(shutdowns(), 1);
        assert!(
            written_to_the_end(&path),
            "the session log has its end and footer"
        );
        // Asked again (the close handler after a quit already began): nothing runs twice.
        cx.cx.update(|app| ws.update(app, |ws, cx| ws.shutdown(cx)));
        assert_eq!(shutdowns(), 1, "once");
        drop(logger);
    }

    #[test]
    fn closing_one_of_two_windows_ends_nothing_app_wide() {
        in_profile("workspace::quit_tests::one_of_two_child");
    }

    /// REG-167: another window is still open: closing this one leaves session logs running and installs nothing.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by closing_one_of_two_windows_ends_nothing_app_wide"]
    fn one_of_two_child(cx: &mut TestAppContext) {
        let (_ws, cx) = open(cx, 0);
        let (logger, path) = session_log();
        cx.add_empty_window();
        assert!(cx.simulate_close(), "no live sessions: the window closes");
        assert_eq!(shutdowns(), 0, "another window is open");
        assert!(!written_to_the_end(&path), "the session log keeps running");
        quit(cx);
        assert_eq!(shutdowns(), 1, "the quit ends the run");
        assert!(written_to_the_end(&path));
        drop(logger);
    }
}

#[cfg(test)]
mod window_drag_ui_tests {
    use super::hosts_ui_tests::{in_profile, in_profile_with, open};
    use gpui::{Modifiers, TestAppContext, px};

    /// The command bar's MIN_DRAG: the least empty space kept for grabbing the window.
    const MIN_DRAG: f32 = 48.0;

    /// The last button stays whole at every width, and in a language with long words.
    #[test]
    fn the_command_bar_never_runs_out_of_the_window() {
        for lang in ["en", "ru", "de"] {
            in_profile_with(
                "workspace::window_drag_ui_tests::bar_width_child",
                &[("MYXTERM_TEST_LANG", lang)],
            );
        }
    }

    #[gpui::test]
    #[ignore = "started by the_command_bar_never_runs_out_of_the_window"]
    fn bar_width_child(cx: &mut TestAppContext) {
        let lang = std::env::var("MYXTERM_TEST_LANG").expect("a language");
        myxterm_l10n::install(myxterm_l10n::Lang::from_code(&lang).expect("a language"));
        let (_ws, cx) = open(cx, 0);
        for w in (480..1700).step_by(20) {
            cx.simulate_resize(gpui::size(px(w as f32), px(600.0)));
            cx.run_until_parked();
            let pin = cx.debug_bounds("cb-pin").expect("the pin");
            assert!(pin.right() <= px(w as f32), "{lang} at {w}: {pin:?}");
        }
    }

    #[test]
    fn the_window_can_be_grabbed_with_the_command_bar_unpinned() {
        in_profile("workspace::window_drag_ui_tests::grab_child");
    }

    /// REG-186 (BUG-129, Habr report): with the command bar unpinned ("Menus and commands" hidden), macOS and
    /// client-side-decorated Linux windows had nothing left to drag the window by. The tab bar's empty end now
    /// moves the window, and keeps at least MIN_DRAG of room for it, also in a narrow window.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_window_can_be_grabbed_with_the_command_bar_unpinned"]
    fn grab_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
        let bar = cx
            .debug_bounds("cb-drag")
            .expect("pinned: the command bar's drag space");
        assert!(bar.size.width >= px(MIN_DRAG), "pinned: {bar:?}");

        ws.update(cx, |ws, cx| {
            ws.bar_pinned = false;
            cx.notify();
        });
        cx.run_until_parked();
        for (w, h) in [(1024.0, 700.0), (720.0, 450.0)] {
            cx.simulate_resize(gpui::size(px(w), px(h)));
            cx.run_until_parked();
            cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
            assert!(
                cx.debug_bounds("cb-drag").is_none(),
                "{w}x{h}: the command bar is hidden"
            );
            let strip = cx
                .debug_bounds("tb-drag")
                .expect("unpinned: the tab bar's drag space");
            assert!(
                strip.size.width >= px(MIN_DRAG) && strip.size.height > px(0.0),
                "{w}x{h}: {strip:?}"
            );
        }
    }
}

/// Issue #356: what "+" opens, and its menu (right click on "+", or its arrow).
#[cfg(test)]
mod plus_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    #[test]
    fn plus_follows_its_setting_and_its_menu_lists_recent_sessions() {
        in_profile("workspace::plus_ui_tests::plus_menu");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by plus_follows_its_setting_and_its_menu_lists_recent_sessions"]
    fn plus_menu(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        let ids: Vec<String> = ws.read_with(cx, |ws, _| {
            ws.store
                .as_ref()
                .expect("store")
                .entries()
                .iter()
                .map(|e| e.id.clone())
                .collect()
        });
        assert_eq!(ids.len(), 3);
        // Two recent saved sessions and one that was deleted since.
        ws.update(cx, |ws, _| {
            ws.recent = vec![ids[2].clone(), "deleted-id".into(), ids[0].clone()];
        });
        cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
        let plus = cx.debug_bounds("new-tab").expect("the + button").center();
        let target = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.menu.as_ref().map(|m| m.target.clone()))
        };
        // A right click on "+": the three commands and the two saved sessions, newest first.
        cx.simulate_mouse_down(plus, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(plus, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        let t = target(&ws, cx).expect("the + menu");
        assert!(
            matches!(&t, MenuTarget::Plus(v) if *v == vec![ids[2].clone(), ids[0].clone()]),
            "recent saved sessions only"
        );
        let labels: Vec<String> = ws.read_with(cx, |ws, cx| {
            ws.menu_rows(&t, cx).into_iter().map(|r| r.label).collect()
        });
        // Issue #360: on Windows "New terminal as administrator" sits under "New local terminal".
        let mut expected = vec!["New local terminal"];
        if crate::edition::STORE {
            expected.clear();
        }
        if cfg!(windows) {
            expected.push("New terminal as administrator");
        }
        expected.extend(["New session…", "Connect…"]);
        if crate::edition::STORE {
            expected.push("Where is the local terminal?");
        }
        expected.extend(["imported-002", "imported-000"]);
        assert_eq!(labels, expected);
        // It owns the keyboard: Esc closes it.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(target(&ws, cx).is_none());
        // The arrow next to "+" opens the same menu, and its keys work: C is Connect….
        let arrow = cx.debug_bounds("new-tab-menu").expect("the arrow").center();
        cx.simulate_click(arrow, Modifiers::none());
        cx.run_until_parked();
        assert!(matches!(target(&ws, cx), Some(MenuTarget::Plus(_))));
        cx.simulate_keystrokes("c");
        cx.run_until_parked();
        assert!(target(&ws, cx).is_none());
        assert!(ws.read_with(cx, |ws, _| ws.palette.is_some()), "Connect…");
        ws.update(cx, |ws, cx| {
            ws.palette = None;
            cx.notify();
        });
        // A click on "+" does what the setting says.
        let click = |ws: &Entity<Workspace>,
                     cx: &mut VisualTestContext,
                     opens: crate::app_settings::PlusOpens,
                     session: Option<String>| {
            ws.update(cx, |ws, cx| {
                ws.plus_opens = opens;
                ws.plus_session = session;
                ws.palette = None;
                ws.editor = None;
                ws.toasts.clear();
                cx.notify();
            });
            cx.run_until_parked();
            cx.simulate_click(plus, Modifiers::none());
            cx.run_until_parked();
            // The note shows as a toast.
            ws.read_with(cx, |ws, _| {
                (
                    ws.palette.is_some(),
                    ws.editor.is_some(),
                    ws.toasts.last().map(|t| t.text.clone()),
                )
            })
        };
        use crate::app_settings::PlusOpens;
        assert_eq!(
            click(&ws, cx, PlusOpens::Connect, None),
            (true, false, None)
        );
        assert_eq!(
            click(&ws, cx, PlusOpens::NewSession, None),
            (false, true, None)
        );
        // A saved session that is gone: the host picker and a note, nothing opened in its place.
        let tabs = ws.read_with(cx, |ws, _| ws.tabs.len());
        let (palette, editor, info) = click(&ws, cx, PlusOpens::Saved, Some("deleted-id".into()));
        assert!(palette && !editor);
        assert!(info.is_some_and(|i| i.contains("no longer exists")));
        assert_eq!(ws.read_with(cx, |ws, _| ws.tabs.len()), tabs);
        let (palette, _, info) = click(&ws, cx, PlusOpens::Saved, None);
        assert!(palette);
        assert!(info.is_some_and(|i| i.contains("No saved session is chosen")));
        // "Menu": a plain click opens the menu, and the arrow that would do the same is gone.
        assert!(cx.debug_bounds("new-tab-menu").is_some());
        click(&ws, cx, PlusOpens::Menu, None);
        assert!(matches!(target(&ws, cx), Some(MenuTarget::Plus(_))));
        assert!(cx.debug_bounds("new-tab-menu").is_none());
        assert_eq!(ws.read_with(cx, |ws, _| ws.tabs.len()), tabs);
    }
}

/// Issue #358: Settings › Tab width sizes the tabs, and Compact draws a PROD tab's label as a dot.
#[cfg(test)]
mod tab_width_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use crate::app_settings::TabWidth;
    use gpui::{Modifiers, TestAppContext};
    use myxterm_sessions::workspaces::{SavedPane, SavedTab};

    #[test]
    fn tab_width_sizes_tabs_and_compact_shows_prod_as_a_dot() {
        in_profile("workspace::tab_width_ui_tests::tab_width");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by tab_width_sizes_tabs_and_compact_shows_prod_as_a_dot"]
    fn tab_width(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 1);
        // A PROD session's tab, waiting for Connect (nothing is started). The session is no longer saved, so the
        // environment it was saved with counts.
        ws.update_in(cx, |ws, window, cx| {
            ws.wsp.closed.push(
                SavedTab {
                    panes: vec![SavedPane::session("gone-id", "db-primary", Some("prod"))],
                    ..SavedTab::default()
                }
                .into(),
            );
            ws.reopen_closed_tab(window, cx);
        });
        cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
        let i = ws.read_with(cx, |ws, _| ws.tabs.len() - 1);
        // debug_bounds takes a 'static selector (a test leaks two short strings).
        let pill: &'static str = Box::leak(format!("tab-pill-{i}").into_boxed_str());
        let dot: &'static str = Box::leak(format!("tab-prod-dot-{i}").into_boxed_str());
        let mut widths = Vec::new();
        for w in TabWidth::ALL {
            ws.update(cx, |ws, cx| {
                ws.tab_width = w;
                cx.notify();
            });
            cx.run_until_parked();
            let b = cx.debug_bounds(pill).expect("the tab");
            widths.push(f32::from(b.size.width));
            let has_dot = cx.debug_bounds(dot).is_some();
            assert_eq!(has_dot, w == TabWidth::Compact, "{w:?}");
        }
        assert_eq!(widths, [140.0, 180.0, 300.0]);
    }
}

/// Issue #360 (ADR-0015 Amendment 1): ADMIN panes in the real workspace, with a fake token (the token is read on
/// Windows only), in a throw-away profile.
#[cfg(test)]
mod admin_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{ClipboardItem, TestAppContext, VisualTestContext};

    /// A local pane whose token says `admin`. Its stream never opens (no thread posts to the test scheduler).
    pub(super) fn local_pane(
        ws: &mut Workspace,
        admin: bool,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Pane {
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(|| {
                loop {
                    std::thread::park();
                }
            }),
        };
        let identity = Identity::Local {
            shell: "cmd".into(),
        };
        let view = TerminalView::open_stream(spec, identity, cx).expect("view");
        view.update(cx, |v, _| v.set_admin_for_test(admin));
        ws.wire_pane(view, None, window, cx)
    }

    fn shown(cx: &mut VisualTestContext, selector: String) -> bool {
        let s: &'static str = Box::leak(selector.into_boxed_str());
        cx.debug_bounds(s).is_some()
    }

    fn receives(ws: &Entity<Workspace>, ti: usize, cx: &mut VisualTestContext) -> (bool, bool) {
        ws.read_with(cx, |ws, cx| {
            let Some(Tab::Terminal(t)) = ws.tabs.get(ti) else {
                panic!("terminal tab");
            };
            (
                ws.pane_receives(t, &t.panes[0], cx),
                ws.pane_receives(t, &t.panes[1], cx),
            )
        })
    }

    /// REG-205 (BUG-146, QA on Windows 10 at 200 %): in a crowded tab bar a split tab with an ADMIN shell shrinks to
    /// its badges and never past them: the ADMIN plate is whole inside the pill (the title is what gives way), and
    /// the pill inside the window. A 200 % interface halves the logical window; a narrower window is that layout.
    #[test]
    fn a_split_admin_tab_keeps_its_plate_whole() {
        in_profile("workspace::admin_ui_tests::admin_tab_badge_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_split_admin_tab_keeps_its_plate_whole"]
    fn admin_tab_badge_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let ti = ws.update_in(cx, |ws, window, cx| {
            // Plain tabs before it fill the bar, so every pill is down to its minimum.
            for _ in 0..8 {
                let p = local_pane(ws, false, window, cx);
                ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(p, cx)));
            }
            let a = local_pane(ws, true, window, cx);
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(a, cx)));
            let ti = ws.tabs.len() - 1;
            let b = local_pane(ws, false, window, cx);
            ws.insert_pane(ti, 1, b, Some(Layout::Columns), cx);
            ws.activate(ti, window, cx);
            ti
        });
        cx.run_until_parked();
        let selector = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        for width in [1024.0, 800.0, 640.0, 512.0] {
            cx.simulate_resize(gpui::size(px(width), px(700.0)));
            cx.run_until_parked();
            cx.simulate_mouse_move(
                gpui::point(px(width / 2.0), px(400.0)),
                None,
                gpui::Modifiers::none(),
            );
            let pill = cx
                .debug_bounds(selector(format!("tab-pill-{ti}")))
                .expect("the active tab is drawn");
            let plate = cx
                .debug_bounds(selector(format!("tab-admin-{ti}")))
                .expect("the ADMIN plate is drawn");
            assert!(
                plate.left() >= pill.left() && plate.right() <= pill.right() - px(18.0),
                "{width} px: the plate and the close button inside the pill: plate {plate:?} pill {pill:?}"
            );
            assert!(pill.right() <= px(width), "{width} px: pill {pill:?}");
            // Every other drawn tab is inside the window too: the bar planned for the wider pill.
            for i in 0..ti {
                if let Some(b) = cx.debug_bounds(selector(format!("tab-pill-{i}"))) {
                    assert!(
                        b.right() <= pill.left() || b.left() >= pill.right(),
                        "{width} px: tab {i} overlaps"
                    );
                }
            }
        }
    }

    /// Issue #322: output in a background tab marks its pill (dot on the icon, a line in the tooltip) until the tab is
    /// shown; the shown tab is never marked; a split marks once for all its panes; a flood is one event; a closed
    /// tab's mark goes with it; the pill keeps its width.
    #[test]
    fn background_output_marks_the_tab_until_shown() {
        in_profile("workspace::admin_ui_tests::background_output_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by background_output_marks_the_tab_until_shown"]
    fn background_output_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, b, b2, c_view) = ws.update_in(cx, |ws, window, cx| {
            let pa = local_pane(ws, false, window, cx);
            let a = pa.view.clone();
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pa, cx)));
            let pb = local_pane(ws, false, window, cx);
            let b = pb.view.clone();
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pb, cx)));
            let tb = ws.tabs.len() - 1;
            let pb2 = local_pane(ws, false, window, cx);
            let b2 = pb2.view.clone();
            ws.insert_pane(tb, 1, pb2, Some(Layout::Columns), cx);
            let pc = local_pane(ws, false, window, cx);
            let c_view = pc.view.clone();
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pc, cx)));
            ws.activate(ws.tabs.len() - 3, window, cx); // tab A shown
            (a, b, b2, c_view)
        });
        cx.run_until_parked();
        let idx = |ws: &Entity<Workspace>, v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                ws.tabs
                    .iter()
                    .position(
                        |t| matches!(t, Tab::Terminal(tt) if tt.panes.iter().any(|p| &p.view == v)),
                    )
                    .expect("tab")
            })
        };
        let (ta, tb, tc) = (idx(&ws, &a, cx), idx(&ws, &b, cx), idx(&ws, &c_view, cx));
        let marked =
            |cx: &mut VisualTestContext, i: usize| shown(cx, format!("tab-new-output-{i}"));
        let width = |cx: &mut VisualTestContext, i: usize| {
            let s: &'static str = Box::leak(format!("tab-pill-{i}").into_boxed_str());
            cx.debug_bounds(s).expect("pill").size.width
        };
        assert!(
            !marked(cx, ta) && !marked(cx, tb) && !marked(cx, tc),
            "nothing yet"
        );
        let before = width(cx, tb);

        // Output in the shown tab: no mark.
        a.update(cx, |v, cx| v.output_for_test(cx));
        cx.run_until_parked();
        assert!(!marked(cx, ta), "the shown tab is never marked");

        // Output in either pane of the background split, many times: one mark, one event.
        let events = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = events.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&b, move |_, ev: &TerminalEvent, _| {
                if matches!(ev, TerminalEvent::Output) {
                    counted.set(counted.get() + 1);
                }
            })
        });
        for _ in 0..50 {
            b.update(cx, |v, cx| v.output_for_test(cx));
            b2.update(cx, |v, cx| v.output_for_test(cx));
            cx.run_until_parked();
        }
        assert_eq!(events.get(), 1, "a flood is one event per background stay");
        assert!(marked(cx, tb), "background split marked");
        assert!(!marked(cx, tc), "a quiet tab is not");
        assert_eq!(
            width(cx, tb),
            before,
            "the mark never changes the pill's width"
        );
        assert!(
            ws.read_with(cx, |ws, _| ws.new_output.contains(&ws.tabs[tb].key())),
            "the mark is kept (the tooltip says it in words)"
        );

        // Showing the tab clears it; leaving again and new output marks again.
        ws.update_in(cx, |ws, window, cx| ws.activate(tb, window, cx));
        cx.run_until_parked();
        assert!(!marked(cx, tb), "shown: cleared");
        b.update(cx, |v, cx| v.output_for_test(cx));
        cx.run_until_parked();
        assert!(!marked(cx, tb), "output while shown: still clear");
        ws.update_in(cx, |ws, window, cx| ws.activate(ta, window, cx));
        cx.run_until_parked();
        b.update(cx, |v, cx| v.output_for_test(cx));
        cx.run_until_parked();
        assert!(marked(cx, tb), "back in the background: marked again");
        assert_eq!(events.get(), 2);

        // Closing the marked tab drops its mark.
        let key_b = ws.read_with(cx, |ws, _| ws.tabs[tb].key());
        ws.update_in(cx, |ws, window, cx| {
            ws.remove_tab(tb);
            ws.activate(0, window, cx);
        });
        cx.run_until_parked();
        assert!(
            !ws.read_with(cx, |ws, _| ws.new_output.contains(&key_b)),
            "closed: forgotten"
        );
    }

    #[test]
    fn admin_panes_are_marked_guarded_and_confirmed() {
        in_profile("workspace::admin_ui_tests::admin_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by admin_panes_are_marked_guarded_and_confirmed"]
    fn admin_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (ti, admin, plain) = ws.update_in(cx, |ws, window, cx| {
            let a = local_pane(ws, true, window, cx);
            let admin = a.view.clone();
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(a, cx)));
            let ti = ws.tabs.len() - 1;
            let b = local_pane(ws, false, window, cx);
            let plain = b.view.clone();
            ws.insert_pane(ti, 1, b, Some(Layout::Columns), cx);
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ti) {
                t.focused = 0;
            }
            ws.activate(ti, window, cx);
            (ti, admin, plain)
        });
        cx.run_until_parked();

        // T8: the tag in the identity strip, the tab and the status bar (the focused pane is the ADMIN one).
        assert!(shown(cx, "strip-admin".into()), "identity strip");
        assert!(shown(cx, format!("tab-admin-{ti}")), "tab");
        assert!(shown(cx, "status-admin".into()), "status bar");
        assert!(ws.read_with(cx, |_, cx| admin.read(cx).admin()));
        assert!(
            !ws.read_with(cx, |_, cx| plain.read(cx).admin()),
            "a plain shell is never ADMIN"
        );

        // T2 / T5: one line ending in Enter waits in ADMIN, and the card holds the text that was checked even when
        // the clipboard changes meanwhile; a plain local pane keeps the general rule.
        admin.update(cx, |v, cx| v.paste_for_test("del /s /q C:\\x\r\n", cx));
        cx.write_to_clipboard(ClipboardItem::new_string("echo other\r\n".into()));
        assert_eq!(
            admin.read_with(cx, |v, _| v.pending_paste_for_test()),
            Some(("del /s /q C:\\x\r\n".to_string(), false, true))
        );
        plain.update(cx, |v, cx| v.paste_for_test("dir\n", cx));
        assert_eq!(plain.read_with(cx, |v, _| v.pending_paste_for_test()), None);

        // T6: multi-input leaves the ADMIN pane out until it is included (a second, deliberate click).
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        assert_eq!(receives(&ws, ti, cx), (false, true), "ADMIN excluded");
        let t0 = std::time::Instant::now();
        let all = multi_input::Target::AllGuarded;
        let click = multi_input::Press::CLICK;
        ws.update(cx, |ws, cx| {
            ws.include_press(MAIN_STRIP, all, click, t0, cx)
        });
        assert_eq!(receives(&ws, ti, cx), (false, true), "armed only");
        let later = t0 + std::time::Duration::from_millis(600);
        ws.update(cx, |ws, cx| {
            ws.include_press(MAIN_STRIP, all, click, later, cx)
        });
        assert_eq!(receives(&ws, ti, cx), (true, true), "included");
        // A paste mirrored to the included ADMIN pane asks there (once its first card is answered: a waiting card is
        // never replaced, issue #302 M4).
        admin.update(cx, |v, _| v.cancel_paste_for_test());
        plain.update(cx, |v, cx| v.paste_for_test("whoami\n", cx));
        cx.run_until_parked();
        assert_eq!(
            admin.read_with(cx, |v, _| v.pending_paste_for_test()),
            Some(("whoami\n".to_string(), false, true))
        );
        // While it waits, later typing and another paste never reach the ADMIN pane ahead of it (review S1).
        plain.update(cx, |v, cx| v.type_for_test(b"rm x\r", cx));
        plain.update(cx, |v, cx| v.paste_for_test("id\n", cx));
        cx.run_until_parked();
        assert!(
            admin.read_with(cx, |v, _| v.mirrored_for_test().is_empty()),
            "nothing written to the ADMIN pane"
        );
        assert_eq!(
            admin.read_with(cx, |v, _| v.pending_paste_for_test()),
            Some(("whoami\n".to_string(), false, true)),
            "the card keeps the first paste"
        );
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        cx.run_until_parked();
        // Stopping drops the waiting paste, and the pane says so (Fable A1 review S5).
        assert_eq!(admin.read_with(cx, |v, _| v.pending_paste_for_test()), None);
        assert!(
            admin
                .read_with(cx, |v, _| v.strip_note_for_test())
                .is_some_and(|n| n.contains("dropped")),
            "the dropped paste is said in the pane"
        );

        // T8 / T10: the close sheet names the ADMIN shell; it is not a PROD sheet.
        ws.update_in(cx, |ws, window, cx| ws.request_close(vec![ti], window, cx));
        cx.run_until_parked();
        let sheet = ws.read_with(cx, |ws, cx| {
            ws.pending_tabs().map(|tabs| ws.close_sheet_text(&tabs, cx))
        });
        let sheet = sheet.expect("live local shells ask");
        assert_eq!((sheet.admin, sheet.prod), (1, false));
        assert!(shown(cx, "close-admin".into()), "the tag on the sheet");
    }
}

/// Issue #342 item 3, PR A1 (MULTI_HOST_SPLIT.md §2, Fable M1, M3, M4): multi-input membership in the real
/// workspace, with local panes whose streams never open and ADMIN from a fake token (PROD's twin for multi-input).
#[cfg(test)]
mod multi_input_ui_tests {
    use super::admin_ui_tests::local_pane;
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use multi_input::{Press, Target};
    use std::time::{Duration, Instant};

    const LATER: Duration = Duration::from_millis(600);

    /// A terminal tab of local panes (`true` = ADMIN), active, first pane focused. Returns its index and views.
    fn tab(
        ws: &Entity<Workspace>,
        admin: &[bool],
        cx: &mut VisualTestContext,
    ) -> (usize, Vec<Entity<TerminalView>>) {
        let r = ws.update_in(cx, |ws, window, cx| {
            let panes: Vec<Pane> = admin
                .iter()
                .map(|a| local_pane(ws, *a, window, cx))
                .collect();
            let views = panes.iter().map(|p| p.view.clone()).collect();
            let layout = if panes.len() > 2 {
                Layout::Grid
            } else {
                Layout::Columns
            };
            let uid = next_tab_uid(cx);
            ws.push_tab(
                MAIN_STRIP,
                Tab::Terminal(TermTab::new(uid, panes, 0, layout)),
            );
            let ti = ws.tabs.len() - 1;
            ws.activate(ti, window, cx);
            (ti, views)
        });
        cx.run_until_parked();
        r
    }

    fn members(ws: &Entity<Workspace>, ti: usize, cx: &mut VisualTestContext) -> Vec<Member> {
        ws.read_with(cx, |ws, _| match ws.tabs.get(ti) {
            Some(Tab::Terminal(t)) => t.panes.iter().map(|p| p.member).collect(),
            _ => panic!("terminal tab"),
        })
    }

    /// The panes that receive, as the strip counts them.
    fn receiving(ws: &Entity<Workspace>, ti: usize, cx: &mut VisualTestContext) -> Vec<bool> {
        ws.read_with(cx, |ws, cx| match ws.tabs.get(ti) {
            Some(Tab::Terminal(t)) => t.panes.iter().map(|p| ws.pane_receives(t, p, cx)).collect(),
            _ => panic!("terminal tab"),
        })
    }

    fn got(v: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Vec<u8> {
        v.read_with(cx, |v, _| v.mirrored_for_test().to_vec())
    }

    fn typed(v: &Entity<TerminalView>, bytes: &[u8], cx: &mut VisualTestContext) {
        v.update(cx, |v, cx| v.type_for_test(bytes, cx));
        cx.run_until_parked();
    }

    fn armed(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        ws.read_with(cx, |ws, _| ws.armed.is_some())
    }

    fn press(
        ws: &Entity<Workspace>,
        target: Target,
        p: Press,
        at: Instant,
        cx: &mut VisualTestContext,
    ) {
        ws.update(cx, |ws, cx| ws.include_press(MAIN_STRIP, target, p, at, cx));
        cx.run_until_parked();
    }

    #[test]
    fn a_clicked_host_address_only_fills_in_the_connection_box() {
        in_profile("workspace::multi_input_ui_tests::clicked_host_child");
    }

    /// TERM-107: Cmd/Ctrl-click on an address opens the box with it; nothing connects, Escape goes back.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_clicked_host_address_only_fills_in_the_connection_box"]
    fn clicked_host_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        cx.update(|_, cx| cx.bind_keys(crate::text_input::key_bindings()));
        let (_, a) = tab(&ws, &[false], cx);
        let tabs = ws.read_with(cx, |ws, _| ws.tabs.len());
        a[0].update(cx, |_, cx| {
            cx.emit(TerminalEvent::ConnectTo("192.0.2.7:2222".into()))
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, cx| {
            let p = ws.palette.as_ref().expect("the box is open");
            assert_eq!(p.input.read(cx).text(), "192.0.2.7:2222");
            let first = ws.palette_items("192.0.2.7:2222", cx).0;
            assert_eq!(
                first.first(),
                Some(&PaletteItem::Connect("192.0.2.7:2222".into()))
            );
            assert_eq!(ws.tabs.len(), tabs, "nothing connects by itself");
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            assert!(ws.palette.is_none());
            assert_eq!(ws.tabs.len(), tabs);
        });
        assert!(cx.update(|window, cx| a[0].focus_handle(cx).is_focused(window)));
    }

    #[test]
    fn the_commands_panel_inserts_into_the_terminal_in_front() {
        in_profile("workspace::multi_input_ui_tests::history_panel_child");
    }

    /// Issue #202: the panel lists the front terminal's commands, a double-click puts one into that terminal without
    /// Enter, rows that move between two clicks insert nothing, and its height and presence are remembered.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_commands_panel_inserts_into_the_terminal_in_front"]
    fn history_panel_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        cx.update(|_, cx| cx.bind_keys(crate::text_input::key_bindings()));
        let (_, a) = tab(&ws, &[false], cx);
        let (bi, b) = tab(&ws, &[false], cx);
        let record = |v: &Entity<TerminalView>, cmd: &str, cx: &mut VisualTestContext| {
            ws.update(cx, |ws, cx| {
                let (source, label, prod) = ws.history_source(v, cx);
                crate::cmd_history::record(cmd, source, label, prod, None, cx);
                cx.notify();
            });
            cx.run_until_parked();
        };
        record(&a[0], "only-in-a", cx);
        record(&b[0], "git status", cx);
        record(&b[0], "uptime", cx);
        assert!(cx.debug_bounds("side-history").is_none(), "off by default");
        ws.update(cx, |ws, cx| ws.toggle_history_panel(cx));
        cx.run_until_parked();
        let row = |i: usize, cx: &mut VisualTestContext| {
            let s: &'static str = Box::leak(format!("side-history-row-{i}").into_boxed_str());
            cx.debug_bounds(s).map(|b| b.center())
        };
        assert!(row(1, cx).is_some() && row(2, cx).is_none(), "b's two");

        // A double-click on the older one: in b's terminal, not run, and the keyboard is there.
        let written = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            v.read_with(cx, |v, _| {
                String::from_utf8_lossy(v.written_for_test()).into_owned()
            })
        };
        let click = |at: gpui::Point<gpui::Pixels>, n: usize, cx: &mut VisualTestContext| {
            cx.simulate_event(MouseDownEvent {
                position: at,
                button: MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count: n,
                first_mouse: false,
            });
            cx.simulate_event(gpui::MouseUpEvent {
                position: at,
                button: MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count: n,
            });
            cx.run_until_parked();
        };
        let second = row(1, cx).expect("row");
        click(second, 1, cx);
        assert_eq!(written(&b[0], cx), "", "one click only chooses");
        click(second, 2, cx);
        assert_eq!(written(&b[0], cx), "git status");
        assert!(cx.update(|window, cx| b[0].focus_handle(cx).is_focused(window)));

        // A new command moves the rows between the clicks: nothing goes in.
        click(second, 1, cx);
        record(&b[0], "reboot", cx);
        click(second, 2, cx);
        assert_eq!(written(&b[0], cx), "git status", "no other command");

        // The filter, by keyboard: Escape clears it, then goes back to the terminal.
        ws.update_in(cx, |ws, window, cx| ws.focus_history_filter(window, cx));
        cx.simulate_input("GIT");
        cx.run_until_parked();
        assert!(row(0, cx).is_some() && row(1, cx).is_none(), "one match");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(row(2, cx).is_some(), "all three again");
        // "uptime" (the last one clicked) is chosen; "git status" is under it.
        cx.simulate_keystrokes("down up enter");
        cx.run_until_parked();
        assert_eq!(written(&b[0], cx), "git statusuptime");

        // The other tab in front: its own command only, and it goes there.
        ws.update_in(cx, |ws, window, cx| ws.activate(bi - 1, window, cx));
        cx.run_until_parked();
        assert!(row(0, cx).is_some() && row(1, cx).is_none());
        let first = row(0, cx).expect("row");
        click(first, 1, cx);
        click(first, 2, cx);
        assert_eq!(written(&a[0], cx), "only-in-a");
        assert_eq!(written(&b[0], cx), "git statusuptime");

        // Dragging its edge makes it higher; that and its presence are kept.
        let from = cx.debug_bounds("side-history-edge").expect("edge").center();
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for by in [-20.0, -40.0, -60.0] {
            let at = from + gpui::point(px(0.0), px(by));
            cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        }
        let to = from + gpui::point(px(0.0), px(-60.0));
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        let kept = crate::app_settings::load().0;
        assert!(kept.history_panel);
        let h = kept.history_panel_height.expect("height");
        assert!((255..=265).contains(&h), "{h}");
        ws.update(cx, |ws, cx| ws.toggle_history_panel(cx));
        assert!(!crate::app_settings::load().0.history_panel);
    }

    #[test]
    fn no_background_event_adds_a_receiver() {
        in_profile("workspace::multi_input_ui_tests::background_child");
    }

    /// M1: after Start, a pane that loses liveness (input locked, session ended) or becomes ADMIN goes out, and
    /// nothing brings it back but an act: not its lock lifting, not its class going away, not a split. Each
    /// receiver's bytes match the strip's count.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by no_background_event_adds_a_receiver"]
    fn background_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (ti, v) = tab(&ws, &[false, false, false, false], cx);
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        assert_eq!(receiving(&ws, ti, cx), [true; 4]);
        typed(&v[0], b"a", cx);
        assert_eq!(
            (got(&v[1], cx), got(&v[3], cx)),
            (b"a".to_vec(), b"a".to_vec())
        );

        // Input lock (the session log's), then lifted: out, and stays out.
        v[1].read_with(cx, |v, _| v.lock_input_for_test(true));
        assert_eq!(
            receiving(&ws, ti, cx),
            [true, false, true, true],
            "the strip counts at once"
        );
        typed(&v[0], b"b", cx);
        assert_eq!(got(&v[1], cx), b"a", "a locked pane gets nothing");
        assert_eq!(
            members(&ws, ti, cx)[1],
            Member::out(Why::Locked),
            "and leaves the group"
        );
        v[1].read_with(cx, |v, _| v.lock_input_for_test(false));
        typed(&v[0], b"c", cx);
        assert_eq!(
            got(&v[1], cx),
            b"a",
            "unlocked, it doesn't come back by itself"
        );
        assert_eq!(got(&v[2], cx), b"abc");

        // Session ended (a drop, later a reconnect of the same view): out, by the event.
        v[2].update(cx, |v, cx| v.drop_for_test(cx));
        cx.run_until_parked();
        assert_eq!(members(&ws, ti, cx)[2], Member::out(Why::Ended));

        // The class rises: an ADMIN pane now; it goes away again: still out.
        v[3].update(cx, |v, _| v.set_admin_for_test(true));
        ws.update(cx, |ws, cx| ws.refresh_all_members(cx));
        assert_eq!(members(&ws, ti, cx)[3], Member::out(Why::Admin));
        v[3].update(cx, |v, _| v.set_admin_for_test(false));
        ws.update(cx, |ws, cx| ws.refresh_all_members(cx));
        assert_eq!(
            members(&ws, ti, cx)[3],
            Member::out(Why::Admin),
            "untagged: still out"
        );
        typed(&v[0], b"d", cx);
        assert_eq!(got(&v[3], cx), b"abc");

        // A pane added to the tab (split, duplicate) is out until included, PROD or not (Fable S1).
        let added = ws.update_in(cx, |ws, window, cx| {
            let p = local_pane(ws, false, window, cx);
            let view = p.view.clone();
            ws.insert_pane(ti, 4, p, None, cx);
            view
        });
        cx.run_until_parked();
        assert_eq!(members(&ws, ti, cx)[4], Member::out(Why::New));
        // The new pane has the keyboard and sends to nobody: the strip says typing stays there (review M3).
        let sends = ws.read_with(cx, |ws, cx| match ws.tabs.get(ti) {
            Some(Tab::Terminal(t)) => ws.pane_receives(t, t.pane(), cx),
            _ => panic!("terminal tab"),
        });
        assert!(!sends, "the split-off pane is focused and out");
        assert!(multi_input_sentence(sends, 1, 5).contains("stays here"));
        assert!(multi_input_sentence(true, 2, 5).contains("goes to 2 of 5"));
        typed(&v[0], b"e", cx);
        assert!(got(&added, cx).is_empty(), "a new pane gets nothing");
        typed(&added, b"x", cx);
        assert_eq!(
            got(&v[0], cx),
            b"",
            "typing in a pane that is out stays local"
        );

        // One act brings an unguarded pane in.
        let id = added.entity_id().as_u64();
        press(&ws, Target::Pane(id), Press::CLICK, Instant::now(), cx);
        typed(&v[0], b"f", cx);
        assert_eq!(got(&added, cx), b"f");
        // The strip counts exactly the panes that got the last bytes (plus the source).
        assert_eq!(receiving(&ws, ti, cx), [true, false, false, false, true]);
    }

    #[test]
    fn the_logger_lock_stops_input_on_both_ends() {
        in_profile("workspace::multi_input_ui_tests::lock_child");
    }

    /// M3: liveness is checked at the moment of use. A source whose own input is locked sends nothing to the others
    /// (it used to: its own write was dropped, every other pane got the keys); a locked receiver gets nothing.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_logger_lock_stops_input_on_both_ends"]
    fn lock_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (ti, v) = tab(&ws, &[false, false, false], cx);
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        v[0].read_with(cx, |v, _| v.lock_input_for_test(true));
        typed(&v[0], b"rm -rf x\r", cx);
        v[0].update(cx, |v, cx| v.paste_for_test("echo hi\n", cx));
        cx.run_until_parked();
        assert!(
            got(&v[1], cx).is_empty() && got(&v[2], cx).is_empty(),
            "a locked source sends nothing"
        );
        v[0].read_with(cx, |v, _| v.lock_input_for_test(false));
        v[1].read_with(cx, |v, _| v.lock_input_for_test(true));
        typed(&v[2], b"ls\r", cx);
        assert!(got(&v[1], cx).is_empty(), "a locked receiver gets nothing");
        assert_eq!(got(&v[0], cx), b"ls\r");
        assert_eq!(receiving(&ws, ti, cx), [true, false, true]);
    }

    #[test]
    fn including_admin_takes_two_deliberate_presses() {
        in_profile("workspace::multi_input_ui_tests::two_step_child");
    }

    /// M4: the confirm is ignored for the first 500 ms, for a double-click and for a held key; any key press clears
    /// the arm; a pane is included only by the second press on its own target.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by including_admin_takes_two_deliberate_presses"]
    fn two_step_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (ti, v) = tab(&ws, &[true, false], cx);
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        assert_eq!(members(&ws, ti, cx)[0], Member::out(Why::Admin));
        let all = Target::AllGuarded;
        let t0 = Instant::now();
        press(&ws, all, Press::CLICK, t0, cx);
        assert!(armed(&ws, cx));
        // Too soon, a double-click, a held key: ignored, still armed, nothing included.
        let soon = t0 + Duration::from_millis(100);
        press(&ws, all, Press::CLICK, soon, cx);
        let double = Press {
            clicks: 2,
            repeat: false,
        };
        press(&ws, all, double, t0 + LATER, cx);
        let held = Press {
            clicks: 1,
            repeat: true,
        };
        press(&ws, all, held, t0 + LATER, cx);
        assert!(armed(&ws, cx));
        assert_eq!(members(&ws, ti, cx)[0], Member::out(Why::Admin));
        // Another target (the pane's own include) doesn't confirm "Include all"; it arms for itself.
        let one = Target::Pane(v[0].entity_id().as_u64());
        press(&ws, one, Press::CLICK, t0 + LATER, cx);
        assert_eq!(members(&ws, ti, cx)[0], Member::out(Why::Admin));
        // Any key press clears the arm: a plain key, and a chord bound to an action that changes none of the
        // tab's facts (review M1: bound keys never reach key listeners).
        cx.simulate_keystrokes("a");
        cx.run_until_parked();
        assert!(!armed(&ws, cx), "a key press clears the arm");
        cx.update(|_, cx| cx.bind_keys([gpui::KeyBinding::new("cmd-b", ToggleSidebar, None)]));
        press(&ws, all, Press::CLICK, Instant::now(), cx);
        assert!(armed(&ws, cx));
        cx.simulate_keystrokes("cmd-b");
        cx.run_until_parked();
        assert!(!armed(&ws, cx), "a bound chord clears the arm too");
        // So does leaving the window.
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        press(&ws, all, Press::CLICK, Instant::now(), cx);
        assert!(armed(&ws, cx));
        cx.deactivate_window();
        cx.run_until_parked();
        assert!(!armed(&ws, cx), "the window lost focus");
        let t1 = Instant::now();
        press(&ws, all, Press::CLICK, t1, cx);
        press(&ws, all, Press::CLICK, t1 + LATER, cx);
        assert!(
            members(&ws, ti, cx)[0].is_in(),
            "two deliberate presses include"
        );
        assert!(!armed(&ws, cx));
        typed(&v[1], b"w", cx);
        assert_eq!(got(&v[0], cx), b"w");
    }

    #[test]
    fn an_arm_in_one_tab_never_includes_in_another() {
        in_profile("workspace::multi_input_ui_tests::cross_tab_child");
    }

    /// BUG-200: the arm was one workspace-wide flag that survived a tab switch: arm "Include PROD" in tab A, then one
    /// click in tab B included B's PROD panes. Now an arm is for one tab and one target.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by an_arm_in_one_tab_never_includes_in_another"]
    fn cross_tab_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, _) = tab(&ws, &[true, false], cx);
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        let (b, _) = tab(&ws, &[true, false], cx);
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        let all = Target::AllGuarded;
        let t0 = Instant::now();
        // Arm in A, switch to B: one press in B only arms there.
        ws.update_in(cx, |ws, window, cx| ws.activate(a, window, cx));
        press(&ws, all, Press::CLICK, t0, cx);
        assert!(armed(&ws, cx));
        ws.update_in(cx, |ws, window, cx| ws.activate(b, window, cx));
        press(&ws, all, Press::CLICK, t0 + LATER, cx);
        assert_eq!(
            members(&ws, b, cx)[0],
            Member::out(Why::Admin),
            "B: armed, not included"
        );
        assert_eq!(members(&ws, a, cx)[0], Member::out(Why::Admin));
        // Even with the active tab changed under the arm (no activate), the arm is A's: B is not included.
        ws.update_in(cx, |ws, window, cx| ws.activate(a, window, cx));
        press(&ws, all, Press::CLICK, t0, cx);
        ws.update(cx, |ws, _| ws.set_active(MAIN_STRIP, b));
        press(&ws, all, Press::CLICK, t0 + LATER, cx);
        assert_eq!(members(&ws, b, cx)[0], Member::out(Why::Admin));
    }

    #[test]
    fn a_session_edited_to_prod_leaves_multi_input_and_never_comes_back_by_itself() {
        in_profile("workspace::multi_input_ui_tests::prod_child");
    }

    /// Review M2: the one guard rise that happens in the field, through the real path (the saved session edited,
    /// `sync_safety` on the next workspace change; nothing here calls a refresh). Tagged PROD: out at once, no bytes.
    /// Untagged: still out. Included (two presses), then untagged: stays in; tagged again: out again. A custom label
    /// that becomes production-like does the same.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_session_edited_to_prod_leaves_multi_input_and_never_comes_back_by_itself"]
    fn prod_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        let ids: Vec<String> = ws.read_with(cx, |ws, _| {
            ws.store
                .as_ref()
                .expect("store")
                .entries()
                .iter()
                .map(|e| e.id.clone())
                .collect()
        });
        let (ti, v) = ws.update_in(cx, |ws, window, cx| {
            let panes: Vec<Pane> = ids
                .iter()
                .map(|id| {
                    let spec = StreamSpec {
                        connecting: None,
                        connect: Box::new(|| {
                            loop {
                                std::thread::park();
                            }
                        }),
                    };
                    let identity = Identity::Local {
                        shell: "cmd".into(),
                    };
                    let view = TerminalView::open_stream(spec, identity, cx).expect("view");
                    ws.wire_pane(view, Some(id.clone()), window, cx)
                })
                .collect();
            let views: Vec<_> = panes.iter().map(|p| p.view.clone()).collect();
            let uid = next_tab_uid(cx);
            ws.push_tab(
                MAIN_STRIP,
                Tab::Terminal(TermTab::new(uid, panes, 0, Layout::Grid)),
            );
            let ti = ws.tabs.len() - 1;
            ws.activate(ti, window, cx);
            (ti, views)
        });
        cx.run_until_parked();
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        assert_eq!(receiving(&ws, ti, cx), [true; 3]);
        let tag = |env: Option<&str>, cx: &mut VisualTestContext| {
            let env = env.map(str::to_string);
            let id = ids[1].clone();
            ws.update(cx, |ws, cx| {
                let store = ws.store.as_mut().expect("store");
                let mut e = store.get(&id).expect("saved").clone();
                e.environment = env;
                store.update(e).expect("update");
                cx.notify();
            });
            cx.run_until_parked();
        };
        tag(Some("PROD"), cx);
        assert_eq!(
            members(&ws, ti, cx)[1],
            Member::out(Why::Prod),
            "tagged: out at once"
        );
        typed(&v[0], b"a", cx);
        assert!(got(&v[1], cx).is_empty(), "a PROD pane gets nothing");
        assert_eq!(receiving(&ws, ti, cx), [true, false, true]);
        tag(None, cx);
        assert_eq!(
            members(&ws, ti, cx)[1],
            Member::out(Why::Prod),
            "untagged: still out"
        );
        tag(Some("PROD"), cx);
        let one = Target::Pane(v[1].entity_id().as_u64());
        ws.update_in(cx, |ws, window, cx| {
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ti) {
                t.focused = 1;
            }
            ws.activate(ti, window, cx);
        });
        let t0 = Instant::now();
        press(&ws, one, Press::CLICK, t0, cx);
        press(&ws, one, Press::CLICK, t0 + LATER, cx);
        assert!(members(&ws, ti, cx)[1].is_in(), "included with two presses");
        tag(None, cx);
        assert!(
            members(&ws, ti, cx)[1].is_in(),
            "an included pane untagged stays in"
        );
        tag(Some("PROD"), cx);
        assert_eq!(
            members(&ws, ti, cx)[1],
            Member::out(Why::Prod),
            "tagged again: out again"
        );

        // A custom label that becomes production-like (here: labels that failed to load, which fail closed).
        tag(Some("CORE"), cx);
        let t1 = Instant::now();
        press(&ws, one, Press::CLICK, t1, cx);
        assert!(members(&ws, ti, cx)[1].is_in(), "not PROD: one press");
        myxterm_sessions::env_labels::install_fail_closed();
        ws.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(
            members(&ws, ti, cx)[1],
            Member::out(Why::Prod),
            "the label became production-like"
        );
        myxterm_sessions::env_labels::install(Default::default());
    }

    #[test]
    fn an_arm_expires_after_ten_seconds() {
        in_profile("workspace::multi_input_ui_tests::expiry_child");
    }

    /// The arm's one-shot timer clears it after 10 s (and exists only while armed).
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by an_arm_expires_after_ten_seconds"]
    fn expiry_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (ti, _) = tab(&ws, &[true, false], cx);
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        assert!(
            ws.read_with(cx, |ws, _| ws.arm_timer.is_none()),
            "no timer while unarmed"
        );
        press(&ws, Target::AllGuarded, Press::CLICK, Instant::now(), cx);
        assert!(ws.read_with(cx, |ws, _| ws.arm_timer.is_some()));
        cx.executor().advance_clock(Duration::from_secs(9));
        cx.run_until_parked();
        assert!(armed(&ws, cx), "still armed at 9 s");
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert!(!armed(&ws, cx), "gone after 10 s");
        assert!(ws.read_with(cx, |ws, _| ws.arm_timer.is_none()));
        assert_eq!(members(&ws, ti, cx)[0], Member::out(Why::Admin));
    }

    #[test]
    fn the_strip_control_arms_on_a_click_and_a_quick_second_click_does_not_include() {
        in_profile("workspace::multi_input_ui_tests::strip_click_child");
    }

    /// The real strip: a click on "include" arms (its own press doesn't clear the arm it makes or confirms), a
    /// second click right after is a double activation and is ignored, and a press anywhere else clears the arm.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_strip_control_arms_on_a_click_and_a_quick_second_click_does_not_include"]
    fn strip_click_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (ti, _) = tab(&ws, &[true, false], cx);
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        cx.run_until_parked();
        let control = cx.debug_bounds("mi-prod").expect("the include control");
        cx.simulate_click(control.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(armed(&ws, cx), "the first click arms");
        let at = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.armed.as_ref().map(|a| a.at))
        };
        let first = at(&ws, cx);
        let control = cx.debug_bounds("mi-prod").expect("the armed control");
        cx.simulate_click(control.center(), Modifiers::none());
        cx.run_until_parked();
        // The same arm (not cleared by the click's own press and armed again): ignored as too soon.
        assert_eq!(
            at(&ws, cx),
            first,
            "a second click within 500 ms is ignored, the arm stays"
        );
        assert_eq!(members(&ws, ti, cx)[0], Member::out(Why::Admin));
        // A press on the terminal clears it.
        let pane = cx.debug_bounds("strip-mi").expect("a pane's control");
        let below = gpui::point(pane.center().x, pane.bottom() + px(200.0));
        cx.simulate_click(below, Modifiers::none());
        cx.run_until_parked();
        assert!(!armed(&ws, cx), "any other press clears the arm");
        // Two real clicks more than 500 ms apart include (the handler reads the real clock).
        let control = cx.debug_bounds("mi-prod").expect("the include control");
        cx.simulate_click(control.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(armed(&ws, cx));
        std::thread::sleep(Duration::from_millis(600));
        let control = cx.debug_bounds("mi-prod").expect("the armed control");
        cx.simulate_click(control.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(
            members(&ws, ti, cx)[0].is_in(),
            "the second deliberate click includes"
        );
    }

    fn shown(v: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Option<multi_input::Shown> {
        v.read_with(cx, |v, _| v.multi_input_for_test().0)
    }

    fn click_control(v: &Entity<TerminalView>, cx: &mut VisualTestContext) {
        let b = v
            .read_with(cx, |v, _| v.multi_input_for_test().1)
            .expect("the pane's control is drawn");
        cx.simulate_click(b.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// A key press and release (GPUI's test keystrokes send no release; an element's keyboard click needs it).
    fn key(k: &'static str, cx: &mut VisualTestContext) {
        let ks = gpui::Keystroke::parse(k).expect("key");
        cx.simulate_keystrokes(k);
        cx.simulate_event(gpui::KeyUpEvent { keystroke: ks });
        cx.run_until_parked();
    }

    #[test]
    fn a_closed_second_window_loses_no_pane_event() {
        in_profile("workspace::multi_input_ui_tests::second_window_child");
    }

    /// Draws the workspace in a window of its own, the way a detached tab's window will (issue #342).
    struct HubReader(Entity<Workspace>);

    impl Render for HubReader {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let n = self.0.read(cx).tabs.len();
            div().child(format!("{n} tabs")) // l10n: not-ui test view
        }
    }

    /// Issue #342, Fable M1 / F3: a second window that drew the hub becomes the hub's "current" window, and once it
    /// closes GPUI has no window to run `subscribe_in` callbacks in, so it drops them. With the main window not
    /// drawing (hidden, minimized), a multi-input keystroke and a pane's close request were lost. The hub routes
    /// every pane event to the main window by its handle, so both still arrive.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_closed_second_window_loses_no_pane_event"]
    fn second_window_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, v) = tab(&ws, &[false, false], cx);
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        cx.run_until_parked();
        assert_eq!(receiving(&ws, a, cx), [true, true]);

        let hub = ws.clone();
        let other = cx.update(|_, app| {
            app.open_window(gpui::WindowOptions::default(), |_, cx| {
                cx.new(|_| HubReader(hub))
            })
            .expect("second window")
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            other
                .update(app, |_, window, _| window.remove_window())
                .expect("close the second window")
        });
        cx.run_until_parked();

        typed(&v[0], b"x", cx);
        assert_eq!(got(&v[1], cx), b"x", "multi-input still mirrors");
        v[1].update(cx, |_, cx| cx.emit(TerminalEvent::CloseRequested));
        cx.run_until_parked();
        let panes = ws.read_with(cx, |ws, _| match ws.tabs.get(a) {
            Some(Tab::Terminal(t)) => t.panes.len(),
            _ => 0,
        });
        assert_eq!(panes, 1, "the close request reached the hub");
    }

    #[test]
    fn each_pane_has_its_own_control_by_mouse_and_keyboard() {
        in_profile("workspace::multi_input_ui_tests::pane_control_child");
    }

    /// PR A2 (MULTI_HOST_SPLIT.md §3b): every pane says what it gets while multi-input is on, and its control acts on
    /// that pane only: one click excludes a receiver or includes a plain pane; an ADMIN pane takes two deliberate
    /// presses, by mouse or by keyboard (from the palette's row, which moves the keyboard to the control). Typing into
    /// a terminal clears an arm (A1 regression: a terminal stops the keys it takes, so no observer sees them).
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by each_pane_has_its_own_control_by_mouse_and_keyboard"]
    fn pane_control_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (ti, v) = tab(&ws, &[false, false, true], cx);
        assert_eq!(shown(&v[0], cx), None, "off: no control");
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        cx.run_until_parked();
        let s = shown(&v[2], cx).expect("on: every pane has one");
        assert_eq!(
            (s.receiving, s.why, s.armed),
            (false, Some(Why::Admin), false)
        );
        assert!(shown(&v[1], cx).is_some_and(|s| s.receiving));
        // The pill says it too, from any tab; the active tab's sentence is the strip's (review M2).
        assert!(
            cx.debug_bounds(Box::leak(format!("tab-mi-{ti}").into_boxed_str()))
                .is_some(),
            "the pill's glyph"
        );
        let pill = |ws: &Entity<Workspace>, active: bool, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| match ws.tabs.get(ti) {
                Some(Tab::Terminal(t)) => ws.pill_multi_input(t, active, cx),
                _ => None,
            })
        };
        let focused_sends = pill(&ws, true, cx).expect("on");
        assert!(focused_sends.contains("2 of 3"), "{focused_sends}");

        // One click excludes a receiver, one more includes it again (a plain pane).
        click_control(&v[1], cx);
        assert_eq!(members(&ws, ti, cx)[1], Member::out(Why::You));
        assert_eq!(shown(&v[1], cx).and_then(|s| s.why), Some(Why::You));
        click_control(&v[1], cx);
        assert!(members(&ws, ti, cx)[1].is_in());
        assert!(
            cx.update(|window, cx| v[1].read(cx).focus_handle(cx).is_focused(window)),
            "a click leaves the keyboard on the terminal"
        );

        // ADMIN: a click arms (the control asks), its left edge stays where it was (review M1).
        let left = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            v.read_with(cx, |v, _| v.multi_input_for_test().1.map(|b| b.origin.x))
        };
        let before = left(&v[2], cx);
        click_control(&v[2], cx);
        assert!(armed(&ws, cx));
        assert!(
            shown(&v[2], cx).is_some_and(|s| s.armed),
            "the control asks"
        );
        assert_eq!(left(&v[2], cx), before, "arming doesn't move the control");
        // A right press on it, or a press on another pane's control, is "another press" (review S1).
        let at = v[2]
            .read_with(cx, |v, _| v.multi_input_for_test().1)
            .expect("drawn")
            .center();
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Right,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        cx.run_until_parked();
        assert!(!armed(&ws, cx), "a right press clears the arm");
        assert!(
            !cx.update(|window, cx| v[2].read(cx).multi_input_control_focused(window)),
            "no mouse press gives the control the keyboard"
        );
        cx.simulate_event(gpui::MouseUpEvent {
            button: MouseButton::Right,
            position: at,
            modifiers: Modifiers::none(),
            click_count: 1,
        });
        click_control(&v[2], cx);
        assert!(armed(&ws, cx));
        let other = v[0]
            .read_with(cx, |v, _| v.multi_input_for_test().1)
            .expect("drawn")
            .center();
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: other,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        cx.run_until_parked();
        assert!(
            !armed(&ws, cx),
            "a press on another pane's control clears it"
        );
        // Released elsewhere: no click, nothing changes.
        let away = gpui::point(other.x, other.y + px(200.0));
        cx.simulate_event(gpui::MouseUpEvent {
            button: MouseButton::Left,
            position: away,
            modifiers: Modifiers::none(),
            click_count: 1,
        });
        cx.run_until_parked();
        assert!(members(&ws, ti, cx)[0].is_in());

        // Two deliberate clicks on the control include it, and the PROD/ADMIN word stays on it.
        click_control(&v[2], cx);
        assert!(armed(&ws, cx));
        std::thread::sleep(LATER);
        click_control(&v[2], cx);
        assert!(
            members(&ws, ti, cx)[2].is_in(),
            "the second deliberate click includes"
        );
        assert!(shown(&v[2], cx).is_some_and(|s| s.receiving && s.guard.guarded()));
        click_control(&v[2], cx);
        assert_eq!(
            members(&ws, ti, cx)[2],
            Member::out(Why::You),
            "one click takes it out"
        );

        // Arm again while a terminal has the keyboard: a key the terminal takes clears it (BUG-201).
        click_control(&v[2], cx);
        assert!(armed(&ws, cx));
        cx.simulate_keystrokes("a");
        cx.run_until_parked();
        assert!(!armed(&ws, cx), "a key the terminal takes clears the arm");
        assert_eq!(members(&ws, ti, cx)[2], Member::out(Why::You));

        // Keyboard, through the real palette path: the row moves the keyboard to the control and never includes a
        // guarded pane by itself; a key repeat is no press; Enter, then Enter after 500 ms, includes (review S3).
        let row = crate::palette::commands()
            .iter()
            .position(|c| c.id == "a-mi-include")
            .expect("palette row");
        ws.update_in(cx, |ws, window, cx| {
            ws.run_palette_item(PaletteItem::Command(row), false, false, window, cx)
        });
        cx.run_until_parked();
        assert!(
            !armed(&ws, cx),
            "the palette row never includes a guarded pane by itself"
        );
        assert!(
            cx.update(|window, cx| v[2].read(cx).multi_input_control_focused(window)),
            "the keyboard is on the pane's control"
        );
        cx.simulate_event(KeyDownEvent {
            keystroke: gpui::Keystroke::parse("enter").expect("key"),
            is_held: true,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").expect("key"),
        });
        cx.run_until_parked();
        assert!(
            !armed(&ws, cx),
            "a held Enter (from the palette) is no press"
        );
        key("enter", cx);
        assert!(
            armed(&ws, cx),
            "the first Enter arms; its own key doesn't clear it"
        );
        std::thread::sleep(LATER);
        key("enter", cx);
        assert!(
            members(&ws, ti, cx)[2].is_in(),
            "the second deliberate Enter includes"
        );
        assert!(
            cx.update(|window, cx| v[2].read(cx).focus_handle(cx).is_focused(window)),
            "the keyboard goes back to the terminal once the pane is in (review S2)"
        );
        // The palette's exclude row takes it out with one act.
        cx.update(|window, cx| window.dispatch_action(Box::new(MultiInputExcludePane), cx));
        cx.run_until_parked();
        assert_eq!(members(&ws, ti, cx)[2], Member::out(Why::You));

        // The keyboard on the control (palette), then a mouse click on it: the click counts and the keyboard stays,
        // so the label doesn't change under the pointer between press and release (CI Linux failure).
        ws.update_in(cx, |ws, window, cx| ws.palette_include_pane(window, cx));
        cx.run_until_parked();
        assert!(cx.update(|window, cx| v[2].read(cx).multi_input_control_focused(window)));
        click_control(&v[2], cx);
        assert!(
            armed(&ws, cx),
            "a click on a control that has the keyboard arms"
        );
        assert!(cx.update(|window, cx| v[2].read(cx).multi_input_control_focused(window)));
        ws.update(cx, |ws, cx| ws.disarm(cx));
        cx.update(|window, cx| window.focus(&v[2].read(cx).focus_handle(cx), cx));
        cx.run_until_parked();

        // A background tab's pill speaks of the group, not of typing.
        let background = pill(&ws, false, cx).expect("on");
        assert!(background.contains("in the group"), "{background}");

        // Off with the keyboard on a control: the controls go and the keyboard returns to the terminal.
        ws.update_in(cx, |ws, window, cx| ws.palette_include_pane(window, cx));
        cx.run_until_parked();
        assert!(cx.update(|window, cx| v[2].read(cx).multi_input_control_focused(window)));
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        cx.run_until_parked();
        assert_eq!(shown(&v[2], cx), None);
        assert!(cx.update(|window, cx| v[2].read(cx).focus_handle(cx).is_focused(window)));
        assert!(
            cx.debug_bounds(Box::leak(format!("tab-mi-{ti}").into_boxed_str()))
                .is_none()
        );
    }

    /// A tab's tooltip lists PROD panes first, each group in pane order (Fable MI-B S8).
    #[test]
    fn the_tab_tooltip_lists_prod_panes_first() {
        assert_eq!(
            prod_first(&[false, true, false, true]).as_slice(),
            [1, 3, 0, 2]
        );
        assert_eq!(prod_first(&[false, false]).as_slice(), [0, 1]);
        assert!(prod_first(&[]).is_empty());
    }

    /// The strip's sentence names what is missing and, while a PROD / ADMIN pane is in, which hosts those are.
    #[test]
    fn the_strip_says_who_is_missing_and_which_guarded_hosts_are_in() {
        let head = || "Typing goes to 2 of 4 panes".to_string();
        assert_eq!(
            multi_input_strip_text(head(), 0, (0, 0), (0, 0), &[]),
            "Typing goes to 2 of 4 panes"
        );
        let t = multi_input_strip_text(head(), 1, (1, 1), (0, 0), &[]);
        assert!(
            t.contains("1 signing in") && t.contains("1 PROD not included"),
            "{t}"
        );
        assert!(
            t.contains(&format!("1 {} not included", crate::admin::TAG)),
            "{t}"
        );
        let hosts = ["db1".to_string(), "db2".to_string(), "db3".to_string()];
        let t = multi_input_strip_text(head(), 0, (0, 0), (3, 0), &hosts);
        assert!(t.ends_with("incl. PROD: db1, db2 +1"), "{t}");
        let t = multi_input_strip_text(head(), 0, (0, 0), (1, 1), &hosts[..2]);
        assert!(
            t.ends_with(&format!("incl. PROD/{}: db1, db2", crate::admin::TAG)),
            "{t}"
        );
    }

    #[test]
    fn a_tab_dropped_on_a_pane_joins_it() {
        in_profile("workspace::multi_input_ui_tests::tab_drop_child");
    }

    /// Issue #213: a tab dragged onto the terminal goes to the lit side of the pane, with the same terminal view;
    /// Escape changes nothing; resting on another tab shows it, so the active tab can be joined into it; more than
    /// two panes only go before or after a pane; a tab never offers its own panes.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_tab_dropped_on_a_pane_joins_it"]
    fn tab_drop_child(cx: &mut TestAppContext) {
        use gpui::{MouseButton, Pixels, Point, point};
        let (ws, cx) = open(cx, 0);
        cx.simulate_resize(gpui::size(px(1200.0), px(700.0)));
        let (a, va) = tab(&ws, &[false], cx);
        let (b, vb) = tab(&ws, &[false], cx);
        let (_, vc) = tab(&ws, &[false], cx);
        let key = |i: usize, cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.tabs[i].key());
        let (ka, kb) = (key(a, cx), key(b, cx));
        let kc = key(b + 1, cx);
        let none = gpui::Modifiers::none();
        let pill = |k: u64, cx: &mut VisualTestContext| -> Point<Pixels> {
            let i = ws.read_with(cx, |ws, _| ws.tab_index(k)).expect("tab");
            let s: &'static str = Box::leak(format!("tab-pill-{i}").into_boxed_str());
            let b = cx.debug_bounds(s).expect("drawn");
            point(b.left() + px(20.0), b.center().y)
        };
        let to = |at: Point<Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, MouseButton::Left, none);
            cx.run_until_parked();
        };
        let lift = |k: u64, cx: &mut VisualTestContext| {
            let at = pill(k, cx);
            cx.simulate_mouse_move(at, None, none);
            cx.simulate_mouse_down(at, MouseButton::Left, none);
            to(at + point(px(8.0), px(0.0)), cx);
            to(at + point(px(12.0), px(0.0)), cx);
            let state = ws.read_with(cx, |ws, cx| (ws.tab_drag.is_some(), cx.has_active_drag()));
            assert_eq!(state, (true, true), "lifted");
        };
        let panes = |k: u64, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| match &ws.tabs[ws.tab_index(k).expect("tab")] {
                Tab::Terminal(t) => (
                    t.panes.iter().map(|p| p.view.clone()).collect::<Vec<_>>(),
                    t.layout,
                    t.focused,
                ),
                _ => panic!("terminal"),
            })
        };

        // The active tab (c) over its own terminal: nothing to drop on.
        lift(kc, cx);
        assert!(cx.debug_bounds("tab-drop-0").is_none(), "its own pane");
        cx.simulate_keystrokes("escape");
        cx.simulate_mouse_up(point(px(600.0), px(400.0)), MouseButton::Left, none);
        cx.run_until_parked();

        // a onto the upper part of c: Escape first, then for real.
        for drop in [false, true] {
            lift(ka, cx);
            let zone = cx.debug_bounds("tab-drop-0").expect("a zone over the pane");
            let at = point(zone.center().x, zone.top() + px(12.0));
            to(at, cx);
            if !drop {
                cx.simulate_keystrokes("escape");
            }
            cx.simulate_mouse_up(at, MouseButton::Left, none);
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("tab-drop-0").is_none(),
                "gone after the drag"
            );
            if !drop {
                assert_eq!(panes(kc, cx).0.len(), 1, "Escape: nothing moved");
            }
        }
        let (got, layout, focused) = panes(kc, cx);
        assert_eq!(got, [va[0].clone(), vc[0].clone()], "above, the same views");
        assert!(layout == Layout::Rows && focused == 0);
        assert!(ws.read_with(cx, |ws, _| ws.tab_index(ka)).is_none());

        // The active tab rests on b: b is shown, and takes both panes after its own (a grid: right half).
        lift(kc, cx);
        let on_b = pill(kb, cx);
        to(on_b, cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(700));
        cx.run_until_parked();
        let shown = ws.read_with(cx, |ws, _| ws.tabs[ws.active_of(MAIN_STRIP)].key());
        assert_eq!(shown, kb, "shown while dragging");
        let zone = cx.debug_bounds("tab-drop-0").expect("a zone over b");
        let at = point(zone.right() - px(200.0), zone.bottom() - px(10.0));
        to(at, cx);
        cx.simulate_mouse_up(at, MouseButton::Left, none);
        cx.run_until_parked();
        let (got, layout, _) = panes(kb, cx);
        assert_eq!(got, [vb[0].clone(), va[0].clone(), vc[0].clone()]);
        assert!(layout == Layout::Grid);
    }

    #[test]
    fn panes_move_between_tabs_without_reconnecting() {
        in_profile("workspace::multi_input_ui_tests::pane_move_child");
    }

    /// Issue #342 step 1 (Fable M3): "Move pane to new tab" and "Join into" move the same terminal view (nothing
    /// reconnects), a moved-out pane receives nothing, a joined pane arrives out of the target's multi-input, a join
    /// that doesn't fit moves nothing, and an open close sheet blocks every move.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by panes_move_between_tabs_without_reconnecting"]
    fn pane_move_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let (a, v) = tab(&ws, &[false, false, false], cx);
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        assert_eq!(receiving(&ws, a, cx), [true; 3]);

        // Pane 2 of 3 out into its own tab, right after the source, active and focused.
        ws.update_in(cx, |ws, window, cx| {
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(a) {
                t.focused = 1;
            }
            ws.pane_to_new_tab(a, window, cx);
        });
        cx.run_until_parked();
        let out = ws.read_with(cx, |ws, _| match ws.tabs.get(a + 1) {
            Some(Tab::Terminal(t)) => t.panes.iter().map(|p| p.view.clone()).collect::<Vec<_>>(),
            _ => panic!("a new terminal tab after the source"),
        });
        assert_eq!(out, [v[1].clone()], "the same view: nothing reconnected");
        assert_eq!(ws.read_with(cx, |ws, _| ws.active_of(MAIN_STRIP)), a + 1);
        let focused = ws.update_in(cx, |_, window, cx| v[1].focus_handle(cx).is_focused(window));
        assert!(focused, "the moved pane has the keyboard");
        assert_eq!(
            receiving(&ws, a, cx),
            [true, true],
            "the source keeps its multi-input"
        );
        assert_eq!(members(&ws, a + 1, cx), [Member::IDLE]);
        typed(&v[0], b"a", cx);
        assert_eq!(got(&v[2], cx), b"a");
        assert!(got(&v[1], cx).is_empty(), "a moved-out pane gets nothing");
        typed(&v[1], b"z", cx);
        assert_eq!(got(&v[0], cx), b"", "and sends to nobody");

        // Join it back: it arrives out of the target's multi-input, with the reason, and a toast says so.
        let (src, dst) = ws.read_with(cx, |ws, _| (ws.tabs[a + 1].key(), ws.tabs[a].key()));
        let n = ws.read_with(cx, |ws, _| ws.tabs.len());
        ws.update_in(cx, |ws, window, cx| ws.join_tab_into(src, dst, window, cx));
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.tabs.len()),
            n - 1,
            "the source tab is gone"
        );
        let joined = ws.read_with(cx, |ws, _| match ws.tabs.get(a) {
            Some(Tab::Terminal(t)) => t.panes.iter().map(|p| p.view.clone()).collect::<Vec<_>>(),
            _ => panic!("terminal tab"),
        });
        assert_eq!(joined, [v[0].clone(), v[2].clone(), v[1].clone()]);
        assert_eq!(members(&ws, a, cx)[2], Member::out(Why::Joined));
        assert_eq!(receiving(&ws, a, cx), [true, true, false]);
        let toast = ws.read_with(cx, |ws, _| {
            ws.info
                .clone()
                .or_else(|| ws.toasts.last().map(|t| t.text.clone()))
        });
        assert_eq!(
            toast.as_deref(),
            Some(pane_move::joined_out()),
            "the toast names the reason"
        );
        typed(&v[0], b"b", cx);
        assert!(
            got(&v[1], cx).is_empty(),
            "a joined pane gets nothing until included"
        );
        assert_eq!(got(&v[2], cx), b"ab");

        // A join that would pass nine panes moves nothing.
        let (b, _) = tab(&ws, &[false; 7], cx);
        let (src, dst) = ws.read_with(cx, |ws, _| (ws.tabs[a].key(), ws.tabs[b].key()));
        ws.update_in(cx, |ws, window, cx| ws.join_tab_into(src, dst, window, cx));
        cx.run_until_parked();
        assert_eq!(members(&ws, a, cx).len(), 3, "never a partial join");
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.banner.clone()),
            Some(pane_move::too_many_panes().to_owned())
        );

        // An open close sheet blocks the moves (it names tabs and panes).
        ws.update(cx, |ws, _| {
            ws.banner = None;
            ws.pending_close = Some(vec![src]);
        });
        ws.update_in(cx, |ws, window, cx| ws.pane_to_new_tab(a, window, cx));
        cx.run_until_parked();
        assert_eq!(members(&ws, a, cx).len(), 3, "nothing moved");
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.banner.clone()),
            Some(pane_move::busy_reason().to_owned())
        );
    }
}

/// #342 item 3, PR B (MULTI_HOST_SPLIT.md §3a): several saved sessions as one split tab, "with shared input" Ready
/// (never on); the Ready strip; the title rule. Nothing connects in these tests (no network, no shells: connected
/// panes are parked streams, `workspaces_view::PARKED_PANES`).
#[cfg(test)]
mod open_split_ui_tests {
    use super::admin_ui_tests::local_pane;
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn saved_ids(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        ws.read_with(cx, |ws, _| {
            ws.store
                .as_ref()
                .expect("store")
                .entries()
                .iter()
                .map(|e| e.id.clone())
                .collect()
        })
    }

    #[test]
    fn several_sessions_open_as_one_split_tab() {
        in_profile("workspace::open_split_ui_tests::open_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by several_sessions_open_as_one_split_tab"]
    fn open_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        // "Open … without connecting": the tab stays cold here.
        ws.update(cx, |ws, _| ws.open_many_cold = true);
        let ids = saved_ids(&ws, cx);
        let tabs_before = ws.read_with(cx, |ws, _| ws.tabs.len());

        // "With shared input" always asks first; nothing opens before the answer.
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_split(ids.clone(), true, window, cx)
        });
        cx.run_until_parked();
        let sheet = ws.read_with(cx, |ws, _| {
            ws.tree
                .confirm
                .as_ref()
                .map(|c| (c.title.clone(), c.lines.join("\n"), c.at))
        });
        let (title, lines, at) = sheet.expect("the sheet");
        assert!(title.contains("3 sessions with shared input"), "{title}");
        assert!(lines.contains("ready, not on"), "{lines}");
        assert_eq!(
            at,
            sidebar_tree::Stop::Cancel,
            "the keyboard starts on Cancel"
        );
        assert_eq!(ws.read_with(cx, |ws, _| ws.tabs.len()), tabs_before);
        ws.update_in(cx, |ws, window, cx| {
            let c = ws.tree.confirm.take().expect("sheet");
            let sidebar_tree::ConfirmAction::OpenSplit {
                terminals,
                desktops,
                shared,
                move_open,
            } = c.action
            else {
                panic!("an open-split sheet");
            };
            assert!(!move_open, "nothing open: nothing to move");
            ws.open_split_now(&terminals, &desktops, shared, move_open, window, cx);
        });
        cx.run_until_parked();

        // One cold tab of three panes in selection order, marked for Ready, shown, titled by the rule.
        let (panes, ready, title) =
            ws.read_with(cx, |ws, cx| match ws.tabs.get(ws.active_of(MAIN_STRIP)) {
                Some(Tab::Cold(t)) => (
                    t.saved
                        .panes
                        .iter()
                        .filter_map(|p| p.session.clone())
                        .collect::<Vec<_>>(),
                    t.ready_on_connect,
                    ws.tab_title(&ws.tabs[ws.active_of(MAIN_STRIP)], cx),
                ),
                _ => panic!("a cold split tab"),
            });
        assert_eq!(panes, ids);
        assert!(ready);
        assert!(title.ends_with(" +2"), "the title rule: {title}");
        assert!(
            cx.debug_bounds("cold-connect-ready").is_some(),
            "the card's second button"
        );

        // In split without shared input, nothing open yet: no sheet.
        ws.update(cx, |ws, _| {
            while let Some(i) = ws.tabs.iter().rposition(|t| matches!(t, Tab::Cold(_))) {
                ws.remove_tab(i);
            }
        });
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_split(ids[..2].to_vec(), false, window, cx)
        });
        cx.run_until_parked();
        assert!(
            ws.read_with(cx, |ws, _| ws.tree.confirm.is_none()),
            "no sheet"
        );
        assert!(ws.read_with(cx, |ws, _| matches!(
            ws.tabs.get(ws.active_of(MAIN_STRIP)),
            Some(Tab::Cold(t)) if t.saved.panes.len() == 2 && !t.ready_on_connect
        )));
        // The same sessions again: they are open in another tab now, so it asks and says so.
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_split(ids[..2].to_vec(), false, window, cx)
        });
        cx.run_until_parked();
        let lines = ws.read_with(cx, |ws, _| {
            ws.tree.confirm.as_ref().map(|c| c.lines.join("\n"))
        });
        assert!(lines.expect("asks").contains("second connection"));
    }

    /// Fable MI-B M2: the real connect path. "With shared input" comes up Ready, never on, from its own queue run
    /// and from the card's "Connect, shared input ready"; a plain Connect drops it; nothing is mirrored before
    /// Start, and Start leaves an ADMIN pane out.
    #[test]
    fn shared_input_comes_up_ready_only_from_its_own_act() {
        in_profile("workspace::open_split_ui_tests::connect_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by shared_input_comes_up_ready_only_from_its_own_act"]
    fn connect_child(cx: &mut TestAppContext) {
        workspaces_view::PARKED_PANES.with(|p| p.set(true));
        let (ws, cx) = open(cx, 3);
        let ids = saved_ids(&ws, cx);
        let active_term = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| match ws.tabs.get(ws.active_of(MAIN_STRIP)) {
                Some(Tab::Terminal(t)) => Some((
                    t.broadcast,
                    t.panes.iter().any(|p| p.member.is_in()),
                    t.panes.iter().map(|p| p.view.clone()).collect::<Vec<_>>(),
                    ws.tab_title(&ws.tabs[ws.active_of(MAIN_STRIP)], cx),
                )),
                _ => None,
            })
        };

        // (a) Its own queue run: Ready, nobody in, a keystroke reaches no other pane.
        ws.update_in(cx, |ws, window, cx| {
            ws.open_split_now(&ids, &[], true, false, window, cx)
        });
        cx.run_until_parked();
        let (b, any_in, views, title) = active_term(&ws, cx).expect("connected by its queue run");
        assert_eq!(b, Broadcast::Ready);
        assert!(!any_in, "nobody is in before Start");
        assert!(
            title.ends_with(" +2"),
            "the title rule on a live tab: {title}"
        );
        views[0].update(cx, |v, cx| v.type_for_test(b"x", cx));
        cx.run_until_parked();
        for v in &views[1..] {
            assert!(
                v.read_with(cx, |v, _| v.mirrored_for_test().is_empty()),
                "Ready mirrors nothing"
            );
        }
        // (d) An ADMIN pane stays out when Start is pressed.
        views[2].update(cx, |v, _| v.set_admin_for_test(true));
        let start = cx.debug_bounds("mi-ready-start").expect("Start");
        cx.simulate_click(start.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(active_term(&ws, cx).expect("tab").0, Broadcast::On);
        views[0].update(cx, |v, cx| v.type_for_test(b"y", cx));
        cx.run_until_parked();
        assert_eq!(
            views[1].read_with(cx, |v, _| v.mirrored_for_test().to_vec()),
            b"y"
        );
        assert!(
            views[2].read_with(cx, |v, _| v.mirrored_for_test().is_empty()),
            "the ADMIN pane is left out"
        );

        // (b) Opened without connecting, then a plain Connect: Off.
        ws.update(cx, |ws, _| ws.open_many_cold = true);
        ws.update_in(cx, |ws, window, cx| {
            ws.open_split_now(&ids[..2], &[], true, false, window, cx)
        });
        cx.run_until_parked();
        assert!(active_term(&ws, cx).is_none(), "still cold");
        let connect = cx.debug_bounds("cold-connect").expect("Connect");
        cx.simulate_click(connect.center(), Modifiers::none());
        cx.run_until_parked();
        let (b, ..) = active_term(&ws, cx).expect("connected");
        assert_eq!(b, Broadcast::Off, "a plain Connect drops shared input");

        // (c) The card's own button: Ready.
        ws.update_in(cx, |ws, window, cx| {
            ws.open_split_now(&ids[..2], &[], true, false, window, cx)
        });
        cx.run_until_parked();
        let ready = cx
            .debug_bounds("cold-connect-ready")
            .expect("the card's second button");
        cx.simulate_click(ready.center(), Modifiers::none());
        cx.run_until_parked();
        let (b, any_in, ..) = active_term(&ws, cx).expect("connected");
        assert_eq!((b, any_in), (Broadcast::Ready, false));
        workspaces_view::PARKED_PANES.with(|p| p.set(false));
    }

    /// §3a step 8, "Move them here": sessions open in other tabs move into the new split as they are (the same
    /// views, so nothing reconnects), a source tab left empty is retired (not remembered as closed), a queued
    /// connect in the background changes neither the tab on screen nor the keyboard, a pane it may not take gets a
    /// second connection and the line says why, a PROD host in the set keeps the keyboard on Cancel, and moving
    /// never mirrors input (a shared-input open comes up Ready, nobody in).
    #[test]
    fn open_sessions_move_into_the_split_without_reconnecting() {
        in_profile("workspace::open_split_ui_tests::move_here_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by open_sessions_move_into_the_split_without_reconnecting"]
    fn move_here_child(cx: &mut TestAppContext) {
        use sidebar_tree::Stop;
        workspaces_view::PARKED_PANES.with(|p| p.set(true));
        let (ws, cx) = open(cx, 7);
        let ids = saved_ids(&ws, cx);
        let id = |i: usize| ids[i].clone();
        // The panes of the terminal tab `uid`: (view, saved session).
        let panes_of = |ws: &Entity<Workspace>, uid: u64, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                match ws.tab_index(uid).and_then(|i| ws.tabs.get(i)) {
                    Some(Tab::Terminal(t)) => Some(
                        t.panes
                            .iter()
                            .map(|p| (p.view.clone(), p.session.clone()))
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                }
            })
        };
        let active_key = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.tabs[ws.active_of(MAIN_STRIP)].key())
        };
        let focused = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            cx.update(|window, cx| v.focus_handle(cx).is_focused(window))
        };
        let info = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                ws.info
                    .clone()
                    .or_else(|| ws.toasts.last().map(|t| t.text.clone()))
                    .unwrap_or_default()
            })
        };
        let show = |ws: &Entity<Workspace>,
                    uid: u64,
                    v: &Entity<TerminalView>,
                    cx: &mut VisualTestContext| {
            ws.update_in(cx, |ws, window, cx| {
                let i = ws.tab_index(uid).expect("tab");
                ws.activate(i, window, cx);
                window.focus(&v.focus_handle(cx), cx);
            });
            cx.run_until_parked();
        };

        // "Open … without connecting": every tab here waits for its Connect (none holds a place in the queue).
        ws.update(cx, |ws, _| ws.open_many_cold = true);
        let connect = |ws: &Entity<Workspace>,
                       uid: u64,
                       why: workspaces_view::Why,
                       cx: &mut VisualTestContext| {
            ws.update_in(cx, |ws, window, cx| {
                let i = ws.tab_index(uid).expect("tab");
                ws.connect_cold(i, why, window, cx)
            });
            cx.run_until_parked();
        };
        // Two connected split tabs: T1 [0, 1] and T2 [2, 3].
        ws.update_in(cx, |ws, window, cx| {
            ws.open_split_now(&ids[..2], &[], false, false, window, cx)
        });
        cx.run_until_parked();
        let t1 = active_key(&ws, cx);
        connect(&ws, t1, workspaces_view::Why::Asked, cx);
        ws.update_in(cx, |ws, window, cx| {
            ws.open_split_now(&ids[2..4], &[], false, false, window, cx)
        });
        cx.run_until_parked();
        let t2 = active_key(&ws, cx);
        connect(&ws, t2, workspaces_view::Why::Asked, cx);
        let v1: Vec<_> = panes_of(&ws, t1, cx)
            .expect("T1 connected")
            .into_iter()
            .map(|p| p.0)
            .collect();
        let v2: Vec<_> = panes_of(&ws, t2, cx)
            .expect("T2 connected")
            .into_iter()
            .map(|p| p.0)
            .collect();
        let views_before = ws.read_with(cx, |ws, _| {
            ws.tabs
                .iter()
                .map(|t| match t {
                    Tab::Terminal(t) => t.panes.len(),
                    _ => 0,
                })
                .sum::<usize>()
        });
        assert_eq!(views_before, 4);
        // T1 with multi-input on.
        show(&ws, t1, &v1[0], cx);
        ws.update(cx, |ws, cx| ws.toggle_broadcast(MAIN_STRIP, cx));
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| match ws.tab_index(t1).map(|i| &ws.tabs[i]) {
                Some(Tab::Terminal(t)) => t.broadcast,
                _ => panic!("T1"),
            }),
            Broadcast::On
        );

        // The sheet: two of the three are open elsewhere; no PROD, so the keyboard starts on Move them here.
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_split(vec![id(0), id(1), id(4)], false, window, cx)
        });
        cx.run_until_parked();
        let (lines, at, alt, button) = ws.read_with(cx, |ws, _| {
            let c = ws.tree.confirm.as_ref().expect("the sheet");
            (c.lines.join("\n"), c.at, c.alt.clone(), c.button.clone())
        });
        assert!(
            lines.contains("2 of these are already open in other tabs."),
            "{lines}"
        );
        assert_eq!(at, Stop::Confirm, "no PROD: Move them here is the default");
        assert_eq!(button, "Move them here");
        assert_eq!(alt.as_deref(), Some("Open second connections"));
        assert!(
            cx.debug_bounds("tree-confirm-alt").is_some(),
            "three buttons"
        );

        // Enter on the default answers Move them here (Fable MTH M2: the sheet's buttons, not a direct call). Session
        // 4 must connect, so the tab waits for its Connect.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.tree.confirm.is_none()));
        let new = active_key(&ws, cx);
        assert!(
            panes_of(&ws, new, cx).is_none(),
            "still waiting for Connect"
        );
        assert_eq!(
            panes_of(&ws, t1, cx).expect("T1").len(),
            2,
            "nothing moves before it connects"
        );
        // The user goes back to T2 and its first pane; then the queue connects the new tab in the background.
        show(&ws, t2, &v2[0], cx);
        let (tabs_before, closed_before) =
            ws.read_with(cx, |ws, _| (ws.tabs.len(), ws.closed_tabs()));
        connect(&ws, new, workspaces_view::Why::Queue, cx);
        let got = panes_of(&ws, new, cx).expect("connected");
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].0, v1[0], "the same view: nothing reconnected");
        assert_eq!(got[1].0, v1[1], "the same view: nothing reconnected");
        assert_eq!(got[0].1.as_deref(), Some(id(0).as_str()));
        assert!(
            !v1.contains(&got[2].0) && !v2.contains(&got[2].0),
            "session 4 connected anew"
        );
        assert_eq!(got[2].1.as_deref(), Some(id(4).as_str()));
        assert!(
            panes_of(&ws, t1, cx).is_none(),
            "the emptied tab is retired"
        );
        assert_eq!(ws.read_with(cx, |ws, _| ws.tabs.len()), tabs_before - 1);
        assert_eq!(
            ws.read_with(cx, |ws, _| ws.closed_tabs()),
            closed_before,
            "not a closed tab"
        );
        assert_eq!(active_key(&ws, cx), t2, "the tab on screen didn't change");
        assert!(focused(&v2[0], cx), "the keyboard didn't move");
        assert!(
            info(&ws, cx).contains("Moved 2 open sessions here"),
            "{}",
            info(&ws, cx)
        );
        // T1's multi-input was on: the moved panes left it and mirror nothing in their new tab.
        let (b, any_in) = ws.read_with(cx, |ws, _| match ws.tab_index(new).map(|i| &ws.tabs[i]) {
            Some(Tab::Terminal(t)) => (t.broadcast, t.panes.iter().any(|p| p.member.is_in())),
            _ => panic!("terminal tab"),
        });
        assert_eq!((b, any_in), (Broadcast::Off, false));
        v1[0].update(cx, |v, cx| v.type_for_test(b"m", cx));
        cx.run_until_parked();
        assert!(
            v1[1].read_with(cx, |v, _| v.mirrored_for_test().is_empty()),
            "moving mirrors nothing"
        );

        let t2_views = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            panes_of(ws, t2, cx)
                .expect("T2")
                .into_iter()
                .map(|p| p.0)
                .collect::<Vec<_>>()
        };
        // In the background a pane of the tab on screen is not taken, and the tab doesn't dial the second connection
        // the user declined: it waits for their Connect (Fable MTH S1). T2 and the keyboard stay as they are.
        let move_2_and_5 = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.update_in(cx, |ws, window, cx| {
                ws.open_split_now(&[id(2), id(5)], &[], false, true, window, cx)
            });
            cx.run_until_parked();
            active_key(ws, cx)
        };
        let second = move_2_and_5(&ws, cx);
        show(&ws, t2, &v2[0], cx);
        connect(&ws, second, workspaces_view::Why::Queue, cx);
        assert!(
            panes_of(&ws, second, cx).is_none(),
            "still waiting for Connect"
        );
        assert_eq!(t2_views(&ws, cx), v2, "T2 kept its panes");
        assert_eq!(active_key(&ws, cx), t2);
        assert!(focused(&v2[0], cx), "the keyboard didn't move");
        // R6 (Fable MTH M2): T2 holds a place in the bulk connect, so the user's own Connect gives session 2 a second
        // connection and says why.
        show(&ws, second, &v2[0], cx);
        ws.update_in(cx, |ws, window, cx| {
            ws.wsp.queue.push([t2]);
            ws.wsp.queue.step(
                std::time::Instant::now(),
                |_| cold::Slot::Busy,
                |_| String::new(),
            );
            assert!(ws.wsp.queue.holds(t2));
            let i = ws.tab_index(second).expect("tab");
            ws.connect_cold(i, workspaces_view::Why::Asked, window, cx);
            ws.wsp.queue.remove(t2);
        });
        cx.run_until_parked();
        let got = panes_of(&ws, second, cx).expect("connected");
        assert_eq!(got.len(), 2);
        assert!(!v2.contains(&got[0].0), "a second connection");
        assert_eq!(got[0].1.as_deref(), Some(id(2).as_str()));
        assert_eq!(t2_views(&ws, cx), v2, "T2 kept its panes");
        let line = info(&ws, cx);
        assert!(
            line.contains("got a second connection: its tab was still signing in with the others."),
            "{line}"
        );
        // R5: a close sheet is open when the user connects: a second connection, said so. (Session 6 isn't open
        // anywhere, so the tab waits for its Connect.)
        ws.update_in(cx, |ws, window, cx| {
            ws.open_split_now(&[id(2), id(6)], &[], false, true, window, cx)
        });
        cx.run_until_parked();
        let third_b = active_key(&ws, cx);
        assert!(panes_of(&ws, third_b, cx).is_none(), "waiting for Connect");
        ws.update_in(cx, |ws, window, cx| {
            ws.pending_close = Some(Vec::new());
            let i = ws.tab_index(third_b).expect("tab");
            ws.connect_cold(i, workspaces_view::Why::Asked, window, cx);
            ws.pending_close = None;
        });
        cx.run_until_parked();
        let got = panes_of(&ws, third_b, cx).expect("connected");
        assert!(!v2.contains(&got[0].0), "a second connection");
        assert_eq!(t2_views(&ws, cx), v2, "T2 kept its panes");
        let line = info(&ws, cx);
        assert!(line.contains("a dialog was open"), "{line}");

        // A PROD host in the set: Move them here is offered but the keyboard stays on Cancel.
        let prod_id = id(3);
        ws.update(cx, |ws, cx| {
            let store = ws.store.as_mut().expect("store");
            let mut e = store.get(&prod_id).expect("saved").clone();
            e.environment = Some("PROD".into());
            store.update(e).expect("update");
            cx.notify();
        });
        cx.run_until_parked();
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_split(vec![id(2), id(3)], false, window, cx)
        });
        cx.run_until_parked();
        let (at, alt) = ws.read_with(cx, |ws, _| {
            let c = ws.tree.confirm.as_ref().expect("the sheet");
            (c.at, c.alt.clone())
        });
        assert!(alt.is_some(), "the choice is offered");
        assert_eq!(at, Stop::Cancel, "with PROD the choice is deliberate");
        let tabs_now = ws.read_with(cx, |ws, _| ws.tabs.len());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(cx, |ws, _| (ws.tree.confirm.is_none(), ws.tabs.len())),
            (true, tabs_now),
            "with PROD, Enter alone opens nothing"
        );
        // Tab to "Open second connections", Enter: the open panes stay where they are.
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_split(vec![id(2), id(3)], false, window, cx)
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        let seconds = active_key(&ws, cx);
        assert_ne!(seconds, t2);
        connect(&ws, seconds, workspaces_view::Why::Asked, cx);
        let got = panes_of(&ws, seconds, cx).expect("connected");
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|p| !v2.contains(&p.0)), "second connections");
        assert_eq!(t2_views(&ws, cx), v2, "T2 kept its panes");
        // The "with shared input" sheet starts on Cancel even with no PROD, as in PR B (Fable MTH S5).
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_split(vec![id(0), id(1)], true, window, cx)
        });
        cx.run_until_parked();
        let (at, alt) = ws.read_with(cx, |ws, _| {
            let c = ws.tree.confirm.as_ref().expect("the sheet");
            (c.at, c.alt.clone())
        });
        assert!(alt.is_some());
        assert_eq!(at, Stop::Cancel);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        // The tab's tooltip lists the PROD pane first, with its own number (Fable MI-B S8).
        let tip = ws.read_with(cx, |ws, cx| match ws.tab_index(t2).map(|i| &ws.tabs[i]) {
            Some(Tab::Terminal(t)) => ws.tab_tooltip(t, cx),
            _ => panic!("T2"),
        });
        let first = tip.lines().next().unwrap_or_default();
        assert!(first.starts_with("2. ") && first.contains("PROD"), "{tip}");

        // Every pane can move now: nothing connects, so they move at once, as the sheet's act. "With shared input":
        // Ready, nobody in, nothing mirrored.
        ws.update_in(cx, |ws, window, cx| {
            ws.open_split_now(&[id(0), id(1)], &[], true, true, window, cx)
        });
        cx.run_until_parked();
        let third = active_key(&ws, cx);
        let got = panes_of(&ws, third, cx).expect("moved at once");
        assert_eq!(
            got.iter().map(|p| p.0.clone()).collect::<Vec<_>>(),
            v1,
            "the same views"
        );
        assert_eq!(
            panes_of(&ws, new, cx).expect("the first new tab").len(),
            1,
            "it kept session 4"
        );
        let (b, any_in) = ws.read_with(cx, |ws, _| match ws.tabs.get(ws.active_of(MAIN_STRIP)) {
            Some(Tab::Terminal(t)) => (t.broadcast, t.panes.iter().any(|p| p.member.is_in())),
            _ => panic!("terminal tab"),
        });
        assert_eq!((b, any_in), (Broadcast::Ready, false));
        v1[0].update(cx, |v, cx| v.type_for_test(b"x", cx));
        cx.run_until_parked();
        assert!(
            v1[1].read_with(cx, |v, _| v.mirrored_for_test().is_empty()),
            "moving mirrors nothing"
        );
        workspaces_view::PARKED_PANES.with(|p| p.set(false));
    }

    /// Fable MTH M1 (BUG-202): taking a pane that sits before the focused one keeps the source tab's keyboard on the
    /// pane that had it, by a queued run and by the sheet's own act.
    #[test]
    fn a_move_keeps_the_source_tabs_keyboard_on_its_pane() {
        in_profile("workspace::open_split_ui_tests::move_keeps_focus_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_move_keeps_the_source_tabs_keyboard_on_its_pane"]
    fn move_keeps_focus_child(cx: &mut TestAppContext) {
        workspaces_view::PARKED_PANES.with(|p| p.set(true));
        let (ws, cx) = open(cx, 5);
        let ids = saved_ids(&ws, cx);
        ws.update(cx, |ws, _| ws.open_many_cold = true);
        let active_key = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.tabs[ws.active_of(MAIN_STRIP)].key())
        };
        let connect = |ws: &Entity<Workspace>,
                       uid: u64,
                       why: workspaces_view::Why,
                       cx: &mut VisualTestContext| {
            ws.update_in(cx, |ws, window, cx| {
                let i = ws.tab_index(uid).expect("tab");
                ws.connect_cold(i, why, window, cx)
            });
            cx.run_until_parked();
        };
        // T [0, 1, 2, 3], keyboard in pane 2.
        ws.update_in(cx, |ws, window, cx| {
            ws.open_split_now(&ids[..4], &[], false, false, window, cx)
        });
        cx.run_until_parked();
        let t = active_key(&ws, cx);
        connect(&ws, t, workspaces_view::Why::Asked, cx);
        let views: Vec<Entity<TerminalView>> =
            ws.read_with(cx, |ws, _| match &ws.tabs[ws.active_of(MAIN_STRIP)] {
                Tab::Terminal(t) => t.panes.iter().map(|p| p.view.clone()).collect(),
                _ => panic!("T"),
            });
        ws.update_in(cx, |ws, window, cx| {
            if let Some(Tab::Terminal(tt)) = ws.tabs.get_mut(ws.active_of(MAIN_STRIP)) {
                tt.focused = 2;
            }
            let a = ws.active_of(MAIN_STRIP);
            ws.activate(a, window, cx);
        });
        cx.run_until_parked();
        let focused_view = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| match ws.tab_index(t).map(|i| &ws.tabs[i]) {
                Some(Tab::Terminal(tt)) => tt.panes[tt.focused].view.clone(),
                _ => panic!("T"),
            })
        };
        assert_eq!(focused_view(&ws, cx), views[2]);
        // A queued run takes pane 0 while the user looks at the new tab's card.
        ws.update_in(cx, |ws, window, cx| {
            ws.open_split_now(
                &[ids[0].clone(), ids[4].clone()],
                &[],
                false,
                true,
                window,
                cx,
            )
        });
        cx.run_until_parked();
        let n = active_key(&ws, cx);
        connect(&ws, n, workspaces_view::Why::Queue, cx);
        assert!(
            ws.read_with(cx, |ws, _| matches!(
                ws.tab_index(n).map(|i| &ws.tabs[i]),
                Some(Tab::Terminal(_))
            )),
            "connected"
        );
        assert_eq!(
            focused_view(&ws, cx),
            views[2],
            "the keyboard stays with its pane"
        );
        // The sheet's own act moves panes 1 and 3 at once (both before and after it).
        ws.update_in(cx, |ws, window, cx| {
            ws.open_split_now(
                &[ids[1].clone(), ids[3].clone()],
                &[],
                false,
                true,
                window,
                cx,
            )
        });
        cx.run_until_parked();
        assert_eq!(focused_view(&ws, cx), views[2]);
        ws.update_in(cx, |ws, window, cx| {
            let i = ws.tab_index(t).expect("T");
            ws.activate(i, window, cx);
        });
        cx.run_until_parked();
        assert!(cx.update(|window, cx| views[2].focus_handle(cx).is_focused(window)));
        workspaces_view::PARKED_PANES.with(|p| p.set(false));
    }

    /// The connect path writes Ready and never On: Start (workspace.rs) is the only way on.
    #[test]
    fn the_connect_path_never_turns_multi_input_on() {
        let src = include_str!("workspaces_view.rs");
        assert_eq!(src.matches("Broadcast::Ready").count(), 1);
        assert_eq!(src.matches("Broadcast::On").count(), 0);
    }

    #[test]
    fn the_ready_strip_starts_or_dismisses_and_mirrors_nothing() {
        in_profile("workspace::open_split_ui_tests::ready_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_ready_strip_starts_or_dismisses_and_mirrors_nothing"]
    fn ready_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let views = ws.update_in(cx, |ws, window, cx| {
            let panes: Vec<Pane> = (0..3).map(|_| local_pane(ws, false, window, cx)).collect();
            let views: Vec<Entity<TerminalView>> = panes.iter().map(|p| p.view.clone()).collect();
            let uid = next_tab_uid(cx);
            let mut t = TermTab::new(uid, panes, 0, Layout::Grid);
            t.broadcast = Broadcast::Ready;
            ws.push_tab(MAIN_STRIP, Tab::Terminal(t));
            let i = ws.tabs.len() - 1;
            ws.activate(i, window, cx);
            views
        });
        cx.run_until_parked();
        let state = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| match ws.tabs.get(ws.active_of(MAIN_STRIP)) {
                Some(Tab::Terminal(t)) => t.broadcast,
                _ => panic!("terminal tab"),
            })
        };
        {
            use crate::open_split::SignIn::*;
            let all = ready_strip_text(&[Done, Done, Done], 0);
            assert!(
                all.contains("3 of 3 signed in") && !all.contains("terminal"),
                "{all}"
            );
            // A login inside the terminal is never counted as signed in (Fable MI-B M1).
            let mixed = ready_strip_text(&[Done, InTerminal, InTerminal, Waiting], 1);
            assert!(mixed.contains("1 of 4 signed in"), "{mixed}");
            assert!(mixed.contains("2 sign in in the terminal"), "{mixed}");
            assert!(mixed.contains("1 waiting to sign in"), "{mixed}");
            assert!(mixed.contains("1 PROD/ADMIN (not included)"), "{mixed}");
        }
        assert!(cx.debug_bounds("mi-ready").is_some(), "the Ready strip");
        // Ready mirrors nothing.
        views[0].update(cx, |v, cx| v.type_for_test(b"x", cx));
        cx.run_until_parked();
        assert!(views[1].read_with(cx, |v, _| v.mirrored_for_test().is_empty()));
        // Start is the user's act: the panes that can take input receive from then on.
        let start = cx.debug_bounds("mi-ready-start").expect("Start");
        cx.simulate_click(start.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(state(&ws, cx), Broadcast::On);
        views[0].update(cx, |v, cx| v.type_for_test(b"y", cx));
        cx.run_until_parked();
        assert_eq!(
            views[1].read_with(cx, |v, _| v.mirrored_for_test().to_vec()),
            b"y"
        );
        // Back to Ready (as a fresh open would leave it), then Not now: Off, the strip goes.
        ws.update(cx, |ws, cx| {
            ws.stop_multi_input(ws.active_of(MAIN_STRIP), cx);
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ws.active_of(MAIN_STRIP)) {
                t.broadcast = Broadcast::Ready;
            }
        });
        cx.run_until_parked();
        let not_now = cx.debug_bounds("mi-ready-dismiss").expect("Not now");
        cx.simulate_click(not_now.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(state(&ws, cx), Broadcast::Off);
        assert!(cx.debug_bounds("mi-ready").is_none());

        // Not now from the keyboard (Fable MI-B S6): the palette row, offered only while Ready; the keyboard stays
        // with the terminal.
        let blocked = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                ws.command_blocked(MAIN_STRIP, "a-mi-not-now", cx)
            })
        };
        assert!(blocked(&ws, cx).is_some(), "Off: nothing to dismiss");
        assert!(
            crate::palette::commands()
                .iter()
                .any(|c| c.id == "a-mi-not-now"),
            "a palette row"
        );
        ws.update(cx, |ws, _| {
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ws.active_of(MAIN_STRIP)) {
                t.broadcast = Broadcast::Ready;
            }
        });
        cx.run_until_parked();
        assert_eq!(blocked(&ws, cx), None);
        cx.update(|window, cx| window.dispatch_action(Box::new(MultiInputNotNow), cx));
        cx.run_until_parked();
        assert_eq!(state(&ws, cx), Broadcast::Off);
        assert!(cx.debug_bounds("mi-ready").is_none());
        assert!(cx.update(|window, cx| views[0].focus_handle(cx).is_focused(window)));
    }
}

/// Issue #347: Settings › Interface size saves and resets its step, applies it to the window through the factor, and
/// the workspace survives the smallest layout a live change can leave before the next start (design review M4).
#[cfg(test)]
mod ui_scale_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::TestAppContext;
    use myxterm_ui_scale::Factor;

    #[test]
    fn interface_size_saves_resets_and_applies() {
        in_profile("workspace::ui_scale_ui_tests::saves_resets_applies");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by interface_size_saves_resets_and_applies"]
    fn saves_resets_applies(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        // GPUI's test window is not wrapped by the decorator; the factor is what the live change sets.
        let factor = Factor::default();
        cx.update(|_, cx| cx.set_global(factor.clone()));
        ws.update_in(cx, |ws, window, cx| ws.open_settings(window, cx));
        cx.run_until_parked();
        assert!(!ws.read_with(cx, |ws, _| ws.setting_changed("ui_scale")));
        ws.update(cx, |ws, cx| ws.set_ui_scale(150, cx));
        cx.run_until_parked();
        assert_eq!(factor.get(), 1.5, "applied to the windows");
        assert_eq!(crate::app_settings::load().0.ui_scale, 150, "saved");
        assert!(ws.read_with(cx, |ws, _| ws.setting_changed("ui_scale")));
        // A number that is not a step is used as the nearest one.
        ws.update(cx, |ws, cx| ws.set_ui_scale(180, cx));
        cx.run_until_parked();
        assert_eq!(factor.get(), 1.75);
        ws.update_in(cx, |ws, window, cx| {
            ws.reset_setting("ui_scale", window, cx)
        });
        cx.run_until_parked();
        assert_eq!(factor.get(), 1.0, "reset");
        assert_eq!(crate::app_settings::load().0.ui_scale, 100);
        assert!(!ws.read_with(cx, |ws, _| ws.setting_changed("ui_scale")));
    }

    #[test]
    fn every_setting_row_keeps_its_text_and_its_control_in_a_narrow_window() {
        in_profile("workspace::ui_scale_ui_tests::setting_rows_narrow");
    }

    /// B45 (QA, Windows 10 at 1024 x 768): at 125 % and 150 % the help of Settings > Appearance > Interface size read
    /// one character a line and its choices were pushed out of view. In the layout windows of a 1024 x 768 screen at
    /// 100 %, 125 %, 150 % and 200 % (and with Interface size changed, so its Reset button shows too), every setting
    /// row keeps its name and help at least [`settings_page::SETTING_TEXT_MIN`] wide (or the row's width), its control
    /// inside the row, and the two side by side or the control under the text, never overlapping.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by every_setting_row_keeps_its_text_and_its_control_in_a_narrow_window"]
    fn setting_rows_narrow(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        ws.update(cx, |ws, cx| ws.set_ui_scale(150, cx));
        ws.update_in(cx, |ws, window, cx| ws.open_settings(window, cx));
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.setting_changed("ui_scale")));
        let ids: Vec<&'static str> = settings_page::SETTINGS.iter().map(|d| d.id).collect();
        let shown: usize = (settings_page::sections_here().into_iter())
            .map(|s| settings_page::section_rows(s, &settings_page::Policy::default()).len())
            .sum();
        assert!(shown > 60, "{shown} settings");
        let sel = |kind: &str, id: &str| -> &'static str {
            Box::leak(format!("setting-{kind}-{id}").into_boxed_str())
        };
        // With the list of sections beside the rows (the first two), and with chips above them.
        for (w, h) in [
            (1440.0, 900.0),
            (1100.0, 768.0),
            (1024.0, 768.0),
            (819.0, 614.0),
            (683.0, 512.0),
            (512.0, 384.0),
        ] {
            cx.simulate_resize(gpui::size(px(w), px(h)));
            cx.run_until_parked();
            cx.simulate_mouse_move(
                gpui::point(px(w / 2.0), px(h / 2.0)),
                None,
                gpui::Modifiers::none(),
            );
            let (mut seen, mut drawn) = (0, 0);
            // One section at a time: all of them.
            for section in settings_page::sections_here() {
                ws.update(cx, |ws, cx| ws.show_settings_section(section, cx));
                cx.run_until_parked();
                let mut card = None;
                for id in &ids {
                    let Some(row) = cx.debug_bounds(sel("row", id)) else {
                        continue;
                    };
                    seen += 1;
                    card = Some(row);
                    let text = cx.debug_bounds(sel("text", id)).expect("text");
                    let control = cx.debug_bounds(sel("control", id)).expect("control");
                    let what =
                        format!("{w}x{h} {id}: row {row:?} text {text:?} control {control:?}");
                    // The row's content box: 16 px padding each side.
                    let inner = row.size.width - px(32.0);
                    assert!(
                        text.size.width + px(0.5) >= inner.min(px(settings_page::SETTING_TEXT_MIN)),
                        "{what}: the text is squeezed"
                    );
                    assert!(
                        control.left() >= row.left() && control.right() <= row.right() + px(0.5),
                        "{what}: the control leaves the row"
                    );
                    assert!(
                        control.left() >= text.right() || control.top() >= text.bottom(),
                        "{what}: overlap"
                    );
                }
                // Every choice of a segmented control is inside its row (the theme's ran past the card at 200 %).
                let card = card.expect(section);
                let mut segments: Vec<String> = ["system", "dark", "light", "hc"]
                    .iter()
                    .map(|t| format!("segment-set-theme-{t}"))
                    .collect();
                for group in [
                    "set-ui-scale",
                    "set-ui-language",
                    "set-tab-width",
                    "set-plus",
                    "set-mouse-paste",
                    "set-option-meta",
                    "set-rdp-client",
                    "set-vnc-client",
                    "set-log-format",
                    "set-log-time",
                    "set-log-exists",
                    "set-log-rotate",
                ] {
                    segments.extend((0..16).map(|i| format!("segment-{group}-{i}")));
                }
                for s in segments {
                    let Some(seg) = cx.debug_bounds(Box::leak(s.clone().into_boxed_str())) else {
                        continue;
                    };
                    drawn += 1;
                    assert!(
                        seg.left() >= card.left() && seg.right() <= card.right() + px(0.5),
                        "{w}x{h} {s}: {seg:?} card {card:?}"
                    );
                }
            }
            assert_eq!(seen, shown, "{w}x{h}: every row once");
            assert!(drawn > 20, "{w}x{h}: {drawn} choices drawn");
        }
    }

    #[test]
    fn the_workspace_survives_the_smallest_layout() {
        in_profile("workspace::ui_scale_ui_tests::smallest_layout");
    }

    /// The OS minimum is set when the window opens (480 x 300 layout px at the size then); after a live change from
    /// 100 % to 200 % the window can be dragged down to 240 x 150 layout px until the next start. Every page still
    /// lays out and paints there, and back.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_workspace_survives_the_smallest_layout"]
    fn smallest_layout(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 3);
        ws.update_in(cx, |ws, window, cx| ws.open_settings(window, cx));
        cx.run_until_parked();
        let tabs = ws.read_with(cx, |ws, _| ws.tabs.len());
        for (w, h) in [
            (240.0, 150.0),
            (200.0, 120.0),
            (480.0, 300.0),
            (240.0, 150.0),
        ] {
            cx.simulate_resize(gpui::size(px(w), px(h)));
            cx.run_until_parked();
            for i in 0..tabs {
                ws.update_in(cx, |ws, window, cx| ws.activate(i, window, cx));
                cx.run_until_parked();
            }
        }
        cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
        cx.run_until_parked();
        assert_eq!(ws.read_with(cx, |ws, _| ws.tabs.len()), tabs);
    }
}

#[cfg(test)]
mod pane_menu_ui_tests {
    use super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};

    #[test]
    fn the_pane_menu_owns_the_keys_and_acts_on_the_clicked_pane() {
        in_profile("workspace::pane_menu_ui_tests::pane_menu_child");
    }

    #[test]
    fn the_files_menu_owns_the_keys_and_acts_on_its_panel() {
        in_profile("workspace::pane_menu_ui_tests::files_menu_child");
    }

    /// A pane on a stream that never opens (see scrollbar_ui_tests), showing `out`.
    pub(super) fn parked(out: &[u8], cx: &mut App) -> Entity<TerminalView> {
        let host = Identity::Telnet {
            host: "127.0.0.1".into(),
            port: 23,
            via: None,
        };
        parked_as(host, out, cx)
    }

    fn parked_as(identity: Identity, out: &[u8], cx: &mut App) -> Entity<TerminalView> {
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(|| {
                loop {
                    std::thread::park();
                }
            }),
        };
        TerminalView::open_stream_seeded(spec, identity, out, cx).expect("view")
    }

    pub(super) fn right_click(view: &Entity<TerminalView>, cx: &mut VisualTestContext) {
        let at = view.read_with(cx, |t, _| t.test_bounds().expect("laid out").center());
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
    }

    fn cursor_row(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<&'static str> {
        ws.read_with(cx, |ws, _| {
            ws.menu_cursor.and_then(|c| PANE_MENU[c]).map(|(id, _)| id)
        })
    }

    fn has_history(view: &Entity<TerminalView>, cx: &mut VisualTestContext) -> bool {
        view.read_with(cx, |t, _| t.scrollbar_probe().1.is_some())
    }

    /// Two tabs of one session are told apart by a number; a renamed one keeps its own name and takes no number, and
    /// closing the first gives the other its plain name back.
    #[test]
    fn tabs_of_one_session_get_numbers() {
        in_profile("workspace::pane_menu_ui_tests::twin_tabs_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by tabs_of_one_session_get_numbers"]
    fn twin_tabs_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 2);
        let ids = ws.read_with(cx, |ws, _| {
            let s = ws.store.as_ref().expect("store");
            s.entries().iter().map(|e| e.id.clone()).collect::<Vec<_>>()
        });
        let base = ws.read_with(cx, |ws, _| ws.tabs.len());
        ws.update_in(cx, |ws, window, cx| {
            for id in [&ids[0], &ids[0], &ids[1], &ids[0]] {
                let v = parked(b"", cx);
                let p = ws.wire_pane(v, Some(id.clone()), window, cx);
                let tab = TermTab::new(next_tab_uid(cx), vec![p], 0, Layout::Columns);
                ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
            }
        });
        let titles = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                (ws.tabs[base..].iter())
                    .map(|t| ws.tab_title(t, cx))
                    .collect::<Vec<_>>()
            })
        };
        let t = titles(&ws, cx);
        let (a, b) = (t[0].clone(), t[2].clone());
        assert_ne!(a, b);
        assert_eq!(
            t,
            [a.clone(), format!("{a} (2)"), b.clone(), format!("{a} (3)")]
        );
        ws.update(cx, |ws, _| {
            let key = ws.tabs[base + 1].key();
            ws.tab_names.insert(key, "mine".into());
        });
        assert_eq!(titles(&ws, cx)[3], format!("{a} (2)"));
        ws.update(cx, |ws, _| {
            ws.remove_tab(base);
        });
        assert_eq!(titles(&ws, cx)[2], a, "the only one left without a name");

        // A saved local session keeps its name when its shell runs, and is numbered; a shell opened without one is not.
        let base = ws.read_with(cx, |ws, _| ws.tabs.len());
        ws.update_in(cx, |ws, window, cx| {
            for id in [Some(&ids[1]), Some(&ids[1]), None, None] {
                let shell = "powershell".to_string();
                let v = parked_as(Identity::Local { shell }, b"", cx);
                let p = ws.wire_pane(v, id.cloned(), window, cx);
                let tab = TermTab::new(next_tab_uid(cx), vec![p], 0, Layout::Columns);
                ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
            }
        });
        let t = ws.read_with(cx, |ws, cx| {
            (ws.tabs[base..].iter().map(|t| ws.tab_title(t, cx))).collect::<Vec<_>>()
        });
        let shell = || "powershell".to_string();
        let want = [format!("{b} (2)"), format!("{b} (3)"), shell(), shell()];
        assert_eq!(t, want, "one tab of it was open already");
    }

    /// TAB_LOOK_R1 M2, M3: an unsaved session's tab is its host alone, but two users on one host are both named in full,
    /// never "h" and "h (2)"; the tooltip always has the whole, and so has the strip, whatever the tab is called.
    #[test]
    fn an_unsaved_tab_is_its_host_and_the_strip_says_the_whole() {
        in_profile("workspace::pane_menu_ui_tests::unsaved_titles_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by an_unsaved_tab_is_its_host_and_the_strip_says_the_whole"]
    fn unsaved_titles_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let add = |who: &str, ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            let target = crate::connect::parse(who).expect("target");
            ws.update_in(cx, |ws, window, cx| {
                let v = parked_as(Identity::Ssh(target), b"", cx);
                let p = ws.wire_pane(v, None, window, cx);
                let tab = TermTab::new(next_tab_uid(cx), vec![p], 0, Layout::Columns);
                let key = tab.uid;
                ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
                ws.activate(ws.tab_index(key).expect("tab"), window, cx);
                key
            })
        };
        let titles = |keys: &[u64], ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                (keys.iter())
                    .map(|k| ws.tab_title(&ws.tabs[ws.tab_index(*k).expect("tab")], cx))
                    .collect::<Vec<_>>()
            })
        };
        let a = add("root@db1.example.test", &ws, cx);
        assert_eq!(titles(&[a], &ws, cx), ["db1.example.test"]);
        // The strip: who and where whole, 24 px high, in a tab of one pane, renamed or not, and in a split.
        let strip = |what: &str, cx: &mut VisualTestContext| {
            cx.run_until_parked();
            for part in ["strip-user", "strip-text"] {
                assert!(cx.debug_bounds(part).is_some(), "{what}: {part}");
            }
            let row = cx.debug_bounds("strip-row").expect("strip");
            assert_eq!(row.size.height, px(size::IDENTITY_STRIP), "{what}");
        };
        strip("one pane", cx);
        let grid = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                let Tab::Terminal(t) = &ws.tabs[ws.tab_index(a).expect("tab")] else {
                    panic!("terminal")
                };
                t.panes[0].view.read(cx).grid_size()
            })
        };
        let before = grid(&ws, cx);
        ws.update(cx, |ws, cx| {
            ws.tab_names.insert(a, "mine".into());
            cx.notify();
        });
        strip("renamed", cx);
        assert_eq!(grid(&ws, cx), before, "nothing resized");
        ws.update(cx, |ws, _| ws.tab_names.remove(&a));
        let twin = add("root@db1.example.test", &ws, cx);
        assert_eq!(
            titles(&[a, twin], &ws, cx),
            ["db1.example.test", "db1.example.test (2)"]
        );
        ws.read_with(cx, |ws, cx| {
            let tab = &ws.tabs[ws.tab_index(twin).expect("tab")];
            let Tab::Terminal(t) = tab else {
                panic!("terminal")
            };
            assert_eq!(
                ws.one_pane_tooltip(tab, t, cx),
                "db1.example.test (2) \u{2014} root@db1.example.test"
            );
        });
        ws.update(cx, |ws, _| ws.remove_tab(ws.tab_index(twin).expect("tab")));
        let other = add("deploy@db1.example.test", &ws, cx);
        assert_eq!(
            titles(&[a, other], &ws, cx),
            ["root@db1.example.test", "deploy@db1.example.test"]
        );
        // Another port is another host: nothing to tell apart.
        let port = add("backup@db1.example.test:2222", &ws, cx);
        assert_eq!(titles(&[port], &ws, cx), ["db1.example.test:2222"]);
        ws.update_in(cx, |ws, window, cx| {
            let v = parked_as(
                Identity::Ssh(crate::connect::parse("ops@web1.example.test").expect("target")),
                b"",
                cx,
            );
            let p = ws.wire_pane(v, None, window, cx);
            let i = ws.tab_index(other).expect("tab");
            let Tab::Terminal(t) = &mut ws.tabs[i] else {
                panic!("terminal")
            };
            t.panes.push(p);
            ws.activate(i, window, cx);
        });
        strip("split", cx);
    }

    /// TAB_LOOK_R1 M4, S4: one mark, on the active tab's pill, right of the environment band and short of the pill's end;
    /// no tab changes its width when it becomes active; the status bar repeats neither "SSH" nor a constant.
    #[test]
    fn the_active_tab_is_marked_and_no_tab_changes_width() {
        in_profile("workspace::pane_menu_ui_tests::tab_mark_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_active_tab_is_marked_and_no_tab_changes_width"]
    fn tab_mark_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        cx.simulate_resize(gpui::size(px(1280.0), px(800.0)));
        let keys = ws.update(cx, |ws, cx| {
            ["PROD", "STG"].map(|env| {
                super::close_guard_ui_tests::live_tab(ws, &env.to_lowercase(), Some(env), cx)
            })
        });
        let mut widths = Vec::new();
        for key in keys {
            ws.update_in(cx, |ws, window, cx| {
                ws.activate(ws.tab_index(key).expect("tab"), window, cx)
            });
            cx.run_until_parked();
            let at = |k: u64, cx: &mut VisualTestContext| {
                let i = ws.read_with(cx, |ws, _| ws.tab_index(k).expect("tab"));
                let bounds = |s: &str, cx: &mut VisualTestContext| {
                    cx.debug_bounds(Box::leak(format!("{s}-{i}").into_boxed_str()))
                };
                (
                    bounds("tab-pill", cx).expect("pill"),
                    bounds("tab-mark", cx),
                )
            };
            for k in keys {
                let (pill, mark) = at(k, cx);
                assert_eq!(mark.is_some(), k == key, "only the active tab");
                let Some(mark) = mark else { continue };
                // The band is 4 px in and 3 px wide.
                assert!(mark.left() >= pill.left() + px(10.0), "{mark:?} {pill:?}");
                assert!(mark.right() < pill.right() && mark.bottom() <= pill.bottom());
                assert!(
                    mark.size.width < pill.size.width - px(16.0),
                    "never full width"
                );
            }
            widths.push(keys.map(|k| at(k, cx).0.size.width));
        }
        assert_eq!(widths[0], widths[1], "no tab changes its width");
        assert!(cx.debug_bounds("status-size").is_some(), "cols and rows");
        let src = include_str!("workspace.rs");
        let bar = &src[src.find("    fn status_bar(").expect("status bar")..];
        let bar = &bar[..bar.find("Some(Tab::Cold(t))").expect("its tabs")];
        assert!(!bar.contains("\"UTF-8\"") && !bar.contains("\"SSH\""));
        assert!(
            bar.contains("env_plate(&env, true)"),
            "PROD stays (UI_SPEC §5)"
        );
    }

    /// The Files list's menu (usability review 2026-12-25): it owns the keyboard while open, greyed rows are skipped and
    /// never run, Escape gives the keyboard back to the list, and a row goes to the panel the menu was opened on.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_files_menu_owns_the_keys_and_acts_on_its_panel"]
    fn files_menu_child(cx: &mut TestAppContext) {
        let (ws, cx) = open(cx, 0);
        let panel = ws.update_in(cx, |_, _, cx| {
            let root = std::env::temp_dir().join("myxterm-files-menu-test-unused");
            let fc = cx.new(|_| {
                crate::file_conn::FileConn::for_test(
                    "ops@files.example",
                    None,
                    crate::file_conn::Conn::Ready,
                    root,
                )
            });
            let target = SshTarget {
                host: "files.example".into(),
                ..Default::default()
            };
            cx.new(|cx| FilesPanel::new(fc, &target, cx))
        });
        panel.update(cx, |p, _| p.test_listing("/srv", &["a", "b"], &["a", "b"]));
        let at = gpui::point(px(40.0), px(60.0));
        ws.update_in(cx, |ws, window, cx| {
            ws.open_files_menu(&panel, at, true, window, cx)
        });
        cx.run_until_parked();
        let row = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                let (_, _, rows) = ws.files_menu(cx)?;
                ws.menu_cursor.map(|c| rows[c].id)
            })
        };
        // Two files: Preview and Edit work on one, so the first row with something to do is Download.
        assert_eq!(row(&ws, cx), Some("fm-download"));
        cx.simulate_keystrokes("down down");
        assert_eq!(
            row(&ws, cx),
            Some("fm-copy-path"),
            "Rename, Permissions skipped"
        );
        cx.simulate_keystrokes("home up");
        assert_eq!(row(&ws, cx), Some("fm-delete"), "wraps");
        // A greyed row never runs, even with the cursor on it.
        ws.update(cx, |ws, _| ws.menu_cursor = Some(0));
        cx.simulate_keystrokes("enter");
        assert!(ws.read_with(cx, |ws, _| ws.menu.is_some()));
        cx.simulate_keystrokes("escape");
        assert!(ws.read_with(cx, |ws, _| ws.menu.is_none()));

        // The selection changed under the open menu: Delete asks nothing and does nothing.
        ws.update_in(cx, |ws, window, cx| {
            ws.open_files_menu(&panel, at, true, window, cx)
        });
        panel.update(cx, |p, _| p.test_listing("/srv", &["a", "b"], &["b"]));
        cx.simulate_keystrokes("up enter");
        assert!(ws.read_with(cx, |ws, _| ws.menu.is_none()));
        assert_eq!(panel.read_with(cx, |p, _| p.test_delete_card()), None);
        // The same selection: the usual question about exactly those names.
        ws.update_in(cx, |ws, window, cx| {
            ws.open_files_menu(&panel, at, true, window, cx)
        });
        cx.simulate_keystrokes("up enter");
        assert_eq!(
            panel.read_with(cx, |p, _| p.test_delete_card()),
            Some(vec!["b".to_string()])
        );
    }

    /// Issue #391, Fable M1/M3: a right click in pane B while A has the keyboard opens B's menu, which then owns
    /// the keyboard (neither pane has it, so nothing typed reaches a session); the arrows skip greyed Copy; Escape
    /// gives the keyboard back; a row runs on B only; a pane closed while its menu is open gets nothing.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_pane_menu_owns_the_keys_and_acts_on_the_clicked_pane"]
    fn pane_menu_child(cx: &mut TestAppContext) {
        let _paste =
            crate::terminal_view::MousePasteInTest::set(crate::app_settings::MousePaste::Off);
        let (ws, cx) = open(cx, 0);
        let out: Vec<u8> = (1..=500)
            .map(|i| format!("{i}\r\n"))
            .collect::<String>()
            .into_bytes();
        let (a, b) = ws.update_in(cx, |ws, window, cx| {
            let (a, b) = (parked(&out, cx), parked(&out, cx));
            // Wired like a real pane, so its events (the menu request) reach the workspace.
            let pa = ws.wire_pane(a.clone(), None, window, cx);
            let pb = ws.wire_pane(b.clone(), None, window, cx);
            let tab = TermTab::new(next_tab_uid(cx), vec![pa, pb], 0, Layout::Columns);
            ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
            let i = ws.tabs.len() - 1;
            ws.activate(i, window, cx);
            (a, b)
        });
        cx.run_until_parked();
        cx.update(|w, cx| assert!(a.focus_handle(cx).is_focused(w), "A has the keyboard"));
        assert!(has_history(&a, cx) && has_history(&b, cx));

        right_click(&b, cx);
        ws.read_with(cx, |ws, _| {
            assert!(
                matches!(ws.menu.as_ref().map(|m| &m.target), Some(MenuTarget::Pane(p)) if *p == b.entity_id()),
                "B's menu"
            )
        });
        cx.update(|w, cx| {
            assert!(!a.focus_handle(cx).is_focused(w) && !b.focus_handle(cx).is_focused(w));
        });
        assert_eq!(
            cursor_row(&ws, cx),
            None,
            "a click puts no row under the keyboard"
        );
        cx.simulate_keystrokes("down");
        assert_eq!(
            cursor_row(&ws, cx),
            Some("a-paste"),
            "greyed Copy is skipped"
        );
        cx.simulate_keystrokes("up");
        assert_eq!(
            cursor_row(&ws, cx),
            Some("a-close"),
            "wraps past greyed Copy"
        );
        // Copy with nothing selected never runs, even from the keyboard.
        ws.update(cx, |ws, _| ws.menu_cursor = Some(0));
        cx.simulate_keystrokes("enter");
        ws.read_with(cx, |ws, _| {
            assert!(ws.menu.is_some(), "a greyed row does nothing")
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| assert!(ws.menu.is_none()));
        cx.update(|w, cx| {
            assert!(
                b.focus_handle(cx).is_focused(w),
                "the keyboard is back on B"
            )
        });

        // Clear scrollback from B's menu clears B only.
        right_click(&b, cx);
        cx.simulate_keystrokes("down down down down");
        assert_eq!(cursor_row(&ws, cx), Some("a-clear"));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!has_history(&b, cx), "B was cleared");
        assert!(has_history(&a, cx), "A was not");

        // TERM-146: the switch for long lines is the clicked pane's too.
        right_click(&b, cx);
        ws.update(cx, |ws, _| {
            ws.menu_cursor = PANE_MENU
                .iter()
                .position(|r| matches!(r, Some(("a-long-lines", _))))
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(b.read_with(cx, |v, _| v.long_lines()));
        assert!(!a.read_with(cx, |v, _| v.long_lines()));

        // Close and "Move pane to new tab" act on the clicked pane C while A has the focus.
        let c = ws.update_in(cx, |ws, window, cx| {
            let c = parked(&out, cx);
            let pc = ws.wire_pane(c.clone(), None, window, cx);
            let i = ws.active_of(MAIN_STRIP);
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(i) {
                t.panes.push(pc);
                t.focused = 0;
            }
            window.focus(&a.focus_handle(cx), cx);
            cx.notify();
            c
        });
        cx.run_until_parked();
        let panes = |ws: &Workspace| -> Vec<Vec<gpui::EntityId>> {
            ws.tabs
                .iter()
                .filter_map(|t| match t {
                    Tab::Terminal(t) => Some(t.panes.iter().map(|p| p.view.entity_id()).collect()),
                    _ => None,
                })
                .collect()
        };
        let (ia, ib, ic) = (a.entity_id(), b.entity_id(), c.entity_id());
        ws.update_in(cx, |ws, window, cx| {
            ws.run_pane_menu(ic, Box::new(CloseTab), window, cx);
            // Its session is live, so the sheet asks: about C.
            assert_eq!(ws.pending_pane.as_ref().map(Entity::entity_id), Some(ic));
            assert_eq!(panes(ws), [vec![ia, ib, ic]]);
            ws.drop_pending_close();
            window.focus(&a.focus_handle(cx), cx);
        });
        cx.run_until_parked();
        ws.update_in(cx, |ws, window, cx| {
            ws.run_pane_menu(ic, Box::new(MovePaneToTab), window, cx);
            assert_eq!(panes(ws), [vec![ia, ib], vec![ic]], "C moved out");
            let split = ws
                .tabs
                .iter()
                .position(|t| matches!(t, Tab::Terminal(t) if t.panes.len() == 2));
            ws.activate(split.expect("the split tab"), window, cx);
        });
        cx.run_until_parked();

        // A pane closed while its menu is open: the row runs nowhere.
        cx.update(|w, cx| w.focus(&a.focus_handle(cx), cx));
        right_click(&b, cx);
        ws.update(cx, |ws, _| {
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ws.active_of(MAIN_STRIP)) {
                t.panes.retain(|p| p.view != b);
                t.focused = 0;
            }
        });
        cx.run_until_parked();
        ws.update(cx, |ws, _| {
            ws.menu_cursor = PANE_MENU
                .iter()
                .position(|r| matches!(r, Some(("a-clear", _))))
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| assert!(ws.menu.is_none()));
        assert!(has_history(&a, cx), "the other pane got nothing");
    }
}

/// Issue #335 (Fable review of the forward controls, MUST 1, 2, 5, 6): the PROD SOCKS two-step, the PROD proxy
/// setting, and the checks that stop a wrong or unconsented listener, driven through the workspace.
#[cfg(test)]
mod forward_controls_ui_tests {
    use super::hosts_ui_tests::{in_profile, profile};
    use super::*;
    use crate::tab_menu::{Action, FwdKey, Section};
    use gpui::{KeyDownEvent, Keystroke, TestAppContext, VisualTestContext};
    use myxterm_sessions::{ForwardKind, SessionForward};
    use myxterm_sshterm::{
        ForwardCommand, ForwardControl, ForwardProbe, ForwardRule, ForwardState, ForwardStatus,
        Forwards, RuleKind,
    };
    use std::time::Duration;

    /// The network rule both saved sessions carry.
    fn lan_rule() -> SessionForward {
        SessionForward {
            kind: ForwardKind::Local,
            bind: "0.0.0.0".into(),
            port: 8080,
            to_host: "db".into(),
            to_port: 5432,
            network: true,
        }
    }

    /// A throw-away profile with a PROD and a LAB SSH session (built-in engine, one network forward each); the
    /// workspace on it, and the two session ids.
    fn open_two(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, &mut VisualTestContext, String, String) {
        profile(0);
        let data = myxterm_sessions::data_dir().expect("data dir");
        let mut store = Store::load(data.join("sessions.toml")).expect("store");
        let mut add = |name: &str, env: &str| {
            let mut e = Entry {
                name: name.into(),
                host: format!("{name}.example"),
                kind: Kind::Ssh,
                environment: Some(env.into()),
                ..Entry::default()
            };
            e.ssh.engine = myxterm_sessions::Engine::Builtin;
            e.ssh.forwards = vec![lan_rule()];
            store.add(e).expect("add")
        };
        let prod = add("db", "PROD");
        let lab = add("lab", "LAB");
        let (ws, cx) = cx.add_window_view(Workspace::new);
        cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
        cx.run_until_parked();
        (ws, cx, prod, lab)
    }

    /// An SSH pane on the built-in engine bound to `session`, whose forwards are `rows` behind a control the test
    /// reads; its tab is added and shown. Returns the tab's key and the probe.
    fn ssh_tab(
        ws: &mut Workspace,
        session: Option<String>,
        rows: Vec<ForwardStatus>,
        ended: bool,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> (u64, ForwardProbe) {
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(|| {
                loop {
                    std::thread::park();
                }
            }),
        };
        let mut t = SshTarget {
            user: Some("ops".into()),
            host: "db.example".into(),
            port: Some(22),
            ..Default::default()
        };
        t.options.engine = myxterm_sessions::Engine::Builtin;
        let view = TerminalView::open_stream(spec, Identity::Ssh(t), cx).expect("view");
        let (control, probe) = ForwardControl::probe(5);
        view.update(cx, |v, _| {
            v.set_forwards_for_test(Forwards {
                rows,
                ended,
                control,
            })
        });
        let pane = ws.wire_pane(view, session, window, cx);
        ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
        let i = ws.tabs.len() - 1;
        ws.activate(i, window, cx);
        (ws.tabs[i].key(), probe)
    }

    fn loopback(id: u64, state: ForwardState) -> ForwardStatus {
        ForwardStatus {
            id,
            rule: ForwardRule {
                kind: RuleKind::Local,
                bind: "127.0.0.1".into(),
                port: 8081,
                to_host: "db".into(),
                to_port: 5432,
                label: "L 8081 → db:5432".into(),
            },
            state,
            proxy: false,
        }
    }

    fn network_rule() -> ForwardRule {
        ForwardRule {
            kind: RuleKind::Local,
            bind: "0.0.0.0".into(),
            port: 8080,
            to_host: "db".into(),
            to_port: 5432,
            label: "L 0.0.0.0:8080 → db:5432".into(),
        }
    }

    /// Opens the tab menu of tab `key` on its Forwards section.
    fn menu_on_forwards(
        ws: &mut Workspace,
        key: u64,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        ws.open_tab_menu(
            MenuTarget::Tab(key),
            gpui::point(px(10.0), px(40.0)),
            true,
            window,
            cx,
        );
        ws.run_menu_action(Some(key), Action::ForwardsMore, window, cx);
        assert_eq!(ws.menu_section, Section::Forwards(0));
    }

    /// The armed menu's arm, moved `ago` into the past: as if the user came back to it later.
    fn age_arm(ws: &mut Workspace, ago: Duration) {
        let arm = ws
            .menu
            .as_mut()
            .and_then(|m| m.armed.as_mut())
            .expect("armed");
        arm.at -= ago;
    }

    #[test]
    fn the_prod_proxy_arm_dies_with_the_menu() {
        in_profile("workspace::forward_controls_ui_tests::arm_dies_with_the_menu");
    }

    /// Release gate (Fable B1, MUST 1): a PROD "Open a SOCKS proxy" row pressed once, then the menu closed by
    /// activating another tab, by reopening it with a right-click, by the palette, or by Esc: reopened later, one
    /// press opens nothing (it arms again). With the arm still in its menu, the second press opens it.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_prod_proxy_arm_dies_with_the_menu"]
    fn arm_dies_with_the_menu(cx: &mut TestAppContext) {
        let (ws, cx, prod, _) = open_two(cx);
        ws.update_in(cx, |ws, window, cx| {
            let (other, _) = ssh_tab(ws, None, Vec::new(), false, window, cx);
            let (key, mut probe) = ssh_tab(ws, Some(prod), Vec::new(), false, window, cx);
            let arm = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                menu_on_forwards(ws, key, window, cx);
                ws.run_menu_action(Some(key), Action::OpenProxy, window, cx);
                assert!(
                    ws.proxy_armed_pane().is_some(),
                    "the first press on PROD arms"
                );
                // Minutes later, as far as the two-step's own clock is concerned.
                age_arm(ws, Duration::from_secs(120));
            };
            let press_once = |ws: &mut Workspace,
                              probe: &mut ForwardProbe,
                              window: &mut Window,
                              cx: &mut Context<Workspace>,
                              how: &str| {
                menu_on_forwards(ws, key, window, cx);
                ws.run_menu_action(Some(key), Action::OpenProxy, window, cx);
                assert!(
                    probe.sent().is_empty(),
                    "{how}: one press after the menu closed opened the proxy"
                );
                assert!(
                    ws.proxy_armed_pane().is_some(),
                    "{how}: it armed again instead"
                );
                ws.dismiss_tab_menu(window, cx);
            };
            // 1. Another tab activated.
            arm(ws, window, cx);
            let i = ws.tab_index(other).expect("tab");
            ws.activate(i, window, cx);
            let i = ws.tab_index(key).expect("tab");
            ws.activate(i, window, cx);
            press_once(ws, &mut probe, window, cx, "another tab");
            // 2. Reopened by a right-click while open.
            arm(ws, window, cx);
            ws.open_tab_menu(
                MenuTarget::Tab(key),
                gpui::point(px(10.0), px(40.0)),
                false,
                window,
                cx,
            );
            assert_eq!(ws.proxy_armed_pane(), None);
            ws.dismiss_tab_menu(window, cx);
            press_once(ws, &mut probe, window, cx, "right-click");
            // 3. The palette.
            arm(ws, window, cx);
            ws.open_palette_with(connect_placeholder(), "", window, cx);
            ws.palette = None;
            press_once(ws, &mut probe, window, cx, "palette");
            // 4. Esc: Back to the main menu, then closed.
            arm(ws, window, cx);
            let esc = KeyDownEvent {
                keystroke: Keystroke::parse("escape").expect("key"),
                is_held: false,
                prefer_character_input: false,
            };
            ws.tab_menu_key(&esc, window, cx);
            assert_eq!(ws.menu_section, Section::Main);
            assert_eq!(ws.proxy_armed_pane(), None, "a section change disarms");
            ws.tab_menu_key(&esc, window, cx);
            assert!(ws.menu.is_none());
            press_once(ws, &mut probe, window, cx, "Esc");
            // 5. The keyboard cursor leaving the row disarms it.
            arm(ws, window, cx);
            let target = MenuTarget::Tab(key);
            ws.menu_cursor = ws
                .menu_rows(&target, cx)
                .iter()
                .position(|r| r.action == Action::OpenProxy);
            ws.step_menu_cursor(1, cx);
            assert_eq!(ws.proxy_armed_pane(), None, "the cursor left the row");
            ws.dismiss_tab_menu(window, cx);
            // The test can see a send: armed in the open menu, a deliberate second press opens it.
            arm(ws, window, cx);
            ws.run_menu_action(Some(key), Action::OpenProxy, window, cx);
            assert_eq!(probe.sent(), [(5, ForwardCommand::OpenProxy)]);
        });
    }

    #[test]
    fn a_held_key_or_a_double_click_never_opens_the_prod_proxy() {
        in_profile("workspace::forward_controls_ui_tests::held_key_and_double_click");
    }

    /// Fable B2, MUST 2: on an armed PROD row a held Enter (key repeat) opens nothing; a second press 50 ms after
    /// arming (a double-click) opens nothing and keeps the arm; one after the interval opens it.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_held_key_or_a_double_click_never_opens_the_prod_proxy"]
    fn held_key_and_double_click(cx: &mut TestAppContext) {
        let (ws, cx, prod, _) = open_two(cx);
        ws.update_in(cx, |ws, window, cx| {
            let (key, mut probe) = ssh_tab(ws, Some(prod), Vec::new(), false, window, cx);
            menu_on_forwards(ws, key, window, cx);
            let target = MenuTarget::Tab(key);
            let at = ws
                .menu_rows(&target, cx)
                .iter()
                .position(|r| r.action == Action::OpenProxy)
                .expect("the proxy row");
            ws.menu_cursor = Some(at);
            let enter = |held: bool| KeyDownEvent {
                keystroke: Keystroke::parse("enter").expect("key"),
                is_held: held,
                prefer_character_input: false,
            };
            ws.tab_menu_key(&enter(false), window, cx);
            assert!(ws.proxy_armed_pane().is_some(), "Enter arms");
            age_arm(ws, Duration::from_secs(2));
            // The key is still down: its repeats are not a second press, however late they come.
            ws.tab_menu_key(&enter(true), window, cx);
            ws.tab_menu_key(&enter(true), window, cx);
            let p = KeyDownEvent {
                keystroke: Keystroke::parse("p").expect("key"),
                is_held: true,
                prefer_character_input: false,
            };
            ws.tab_menu_key(&p, window, cx);
            assert!(probe.sent().is_empty(), "a held key opened the proxy");
            assert!(ws.proxy_armed_pane().is_some());
            ws.dismiss_tab_menu(window, cx);
            // A double-click: the second click comes 50 ms after the first.
            menu_on_forwards(ws, key, window, cx);
            ws.run_menu_action(Some(key), Action::OpenProxy, window, cx);
            age_arm(ws, Duration::from_millis(50));
            ws.run_menu_action(Some(key), Action::OpenProxy, window, cx);
            assert!(probe.sent().is_empty(), "a double-click opened the proxy");
            assert!(ws.proxy_armed_pane().is_some(), "still armed");
            // A deliberate second press, after the interval.
            age_arm(ws, crate::tab_menu::PROXY_ARM_MIN);
            ws.run_menu_action(Some(key), Action::OpenProxy, window, cx);
            assert_eq!(probe.sent(), [(5, ForwardCommand::OpenProxy)]);
        });
    }

    #[test]
    fn an_unmarked_key_repeat_never_opens_the_prod_proxy() {
        in_profile("workspace::forward_controls_ui_tests::unmarked_repeat_child");
    }

    /// Fable N1 (Linux X11 sends a repeat as a plain key-down): two Enter key-downs without `is_held`, 700 ms apart
    /// and no key-up between, open nothing; with a key-up between, the second opens it. A click needs no key-up.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by an_unmarked_key_repeat_never_opens_the_prod_proxy"]
    fn unmarked_repeat_child(cx: &mut TestAppContext) {
        let (ws, cx, prod, _) = open_two(cx);
        ws.update_in(cx, |ws, window, cx| {
            let (key, mut probe) = ssh_tab(ws, Some(prod), Vec::new(), false, window, cx);
            let enter = KeyDownEvent {
                keystroke: Keystroke::parse("enter").expect("key"),
                is_held: false,
                prefer_character_input: false,
            };
            let on_proxy = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
                let target = MenuTarget::Tab(key);
                ws.menu_cursor = ws
                    .menu_rows(&target, cx)
                    .iter()
                    .position(|r| r.action == Action::OpenProxy);
            };
            menu_on_forwards(ws, key, window, cx);
            on_proxy(ws, cx);
            ws.tab_menu_key(&enter, window, cx);
            assert!(ws.proxy_armed_pane().is_some(), "the first key-down arms");
            age_arm(ws, Duration::from_millis(700));
            ws.tab_menu_key(&enter, window, cx);
            assert!(
                probe.sent().is_empty(),
                "a repeat X11 doesn't mark opened the proxy"
            );
            assert!(ws.proxy_armed_pane().is_some(), "still armed");
            // The same with a key-up between: a second, deliberate press.
            ws.tab_menu_key_up();
            ws.tab_menu_key(&enter, window, cx);
            assert_eq!(probe.sent(), [(5, ForwardCommand::OpenProxy)]);
            ws.dismiss_tab_menu(window, cx);
            // The access key `p` follows the same rule.
            menu_on_forwards(ws, key, window, cx);
            let p = KeyDownEvent {
                keystroke: Keystroke::parse("p").expect("key"),
                is_held: false,
                prefer_character_input: false,
            };
            ws.tab_menu_key(&p, window, cx);
            age_arm(ws, Duration::from_millis(700));
            ws.tab_menu_key(&p, window, cx);
            assert!(probe.sent().is_empty(), "held p opened the proxy");
            ws.dismiss_tab_menu(window, cx);
            // Armed by key, then a click after the interval: a click is a release of its own.
            menu_on_forwards(ws, key, window, cx);
            on_proxy(ws, cx);
            ws.tab_menu_key(&enter, window, cx);
            age_arm(ws, Duration::from_millis(700));
            ws.run_menu_action(Some(key), Action::OpenProxy, window, cx);
            assert_eq!(probe.sent(), [(5, ForwardCommand::OpenProxy)]);
        });
    }

    #[test]
    fn the_prod_proxy_setting_greys_the_row_on_prod_only() {
        in_profile("workspace::forward_controls_ui_tests::prod_proxy_setting");
    }

    /// Fable MUST 5: "One-click SOCKS proxy on PROD: Off" greys the row on a PROD pane with the reason; other panes
    /// keep it; "Ask twice" (the default) offers it on PROD, behind the two-step.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_prod_proxy_setting_greys_the_row_on_prod_only"]
    fn prod_proxy_setting(cx: &mut TestAppContext) {
        let (ws, cx, prod, lab) = open_two(cx);
        ws.update_in(cx, |ws, window, cx| {
            let (p, _) = ssh_tab(ws, Some(prod), Vec::new(), false, window, cx);
            let (l, _) = ssh_tab(ws, Some(lab), Vec::new(), false, window, cx);
            let (q, _) = ssh_tab(ws, None, Vec::new(), false, window, cx);
            assert!(ws.prod_socks_proxy, "ask twice by default");
            let proxy = |ws: &Workspace, k: u64, cx: &App| ws.tab_facts(k, cx).expect("facts").proxy;
            assert_eq!(proxy(ws, p, cx), Some(Ok(())));
            ws.prod_socks_proxy = false;
            assert!(matches!(proxy(ws, p, cx), Some(Err(why)) if why.contains("One-click SOCKS proxy on PROD")));
            assert_eq!(proxy(ws, l, cx), Some(Ok(())), "LAB keeps it");
            assert_eq!(proxy(ws, q, cx), Some(Ok(())), "an unsaved tab keeps it");
            // Greyed: Enter on it does nothing.
            let rows = crate::tab_menu::section_rows(&ws.tab_facts(p, cx).expect("facts"), Section::Forwards(0));
            assert!(rows.iter().any(|r| r.action == Action::OpenProxy && r.enabled.is_err()));
            // Saved like every setting.
            ws.save_settings();
            assert!(!crate::app_settings::load().0.prod_socks_proxy);
        });
    }

    #[test]
    fn start_rechecks_consent_and_prod() {
        in_profile("workspace::forward_controls_ui_tests::forward_may_start_child");
    }

    /// Fable MUST 6 (M12): a network forward starts again only with this computer's consent and, on PROD, network
    /// listeners allowed this app run; a loopback one always may; a tab without a saved session may not start a
    /// network one.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by start_rechecks_consent_and_prod"]
    fn forward_may_start_child(cx: &mut TestAppContext) {
        let (ws, cx, prod, lab) = open_two(cx);
        ws.update(cx, |ws, _| {
            let net = network_rule();
            let lo = loopback(1, ForwardState::Stopped { unconfirmed: false }).rule;
            for s in [None, Some(prod.as_str()), Some(lab.as_str())] {
                assert_eq!(
                    ws.forward_may_start(s, &lo),
                    Ok(()),
                    "loopback always: {s:?}"
                );
            }
            // Consent missing.
            assert!(ws.forward_may_start(Some(&lab), &net).is_err());
            assert!(ws.forward_may_start(Some(&prod), &net).is_err());
            assert!(
                ws.forward_may_start(None, &net).is_err(),
                "no saved session"
            );
            // Consent present.
            ws.forward_consent.set_session(&lab, &[lan_rule()]);
            ws.forward_consent.set_session(&prod, &[lan_rule()]);
            assert_eq!(ws.forward_may_start(Some(&lab), &net), Ok(()));
            // PROD without "Allow network listeners (this app run)".
            assert!(
                matches!(ws.forward_may_start(Some(&prod), &net), Err(why) if why.contains("PROD"))
            );
            ws.forward_prod_allowed.insert(prod.clone());
            assert_eq!(ws.forward_may_start(Some(&prod), &net), Ok(()));
            // Consent withdrawn (the rule unticked in the editor).
            ws.forward_consent.set_session(&lab, &[]);
            assert!(ws.forward_may_start(Some(&lab), &net).is_err());
            // Another rule than the saved one (another port) has no consent.
            let other = ForwardRule {
                port: 9090,
                ..network_rule()
            };
            assert!(ws.forward_may_start(Some(&prod), &other).is_err());
        });
    }

    #[test]
    fn a_stale_or_ended_forward_row_sends_nothing() {
        in_profile("workspace::forward_controls_ui_tests::run_forward_action_child");
    }

    /// Fable MUST 6 (M2, M7, M12): Copy, Stop or Start from a row of an older connection, or of a connection that
    /// ended, sends nothing and says why; Start of a network forward without consent sends nothing and says why; the
    /// live row's Stop and Start are sent.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_stale_or_ended_forward_row_sends_nothing"]
    fn run_forward_action_child(cx: &mut TestAppContext) {
        let (ws, cx, _, lab) = open_two(cx);
        ws.update_in(cx, |ws, window, cx| {
            let stopped = loopback(1, ForwardState::Stopped { unconfirmed: false });
            let lan = ForwardStatus {
                id: 2,
                rule: network_rule(),
                state: ForwardState::Failed("port in use".into()),
                proxy: false,
            };
            let (key, mut probe) =
                ssh_tab(ws, Some(lab.clone()), vec![stopped, lan], false, window, cx);
            let i = ws.tab_index(key).expect("tab");
            let gone = tr!("That forward is gone: the connection changed.");
            // A row from before a reconnect (generation 4; the live one is 5).
            for a in [
                Action::ForwardStart(FwdKey {
                    generation: 4,
                    id: 1,
                }),
                Action::ForwardStop(FwdKey {
                    generation: 4,
                    id: 1,
                }),
                Action::ForwardCopy(FwdKey {
                    generation: 4,
                    id: 1,
                }),
            ] {
                ws.info = None;
                let k = match a {
                    Action::ForwardStart(k) | Action::ForwardStop(k) | Action::ForwardCopy(k) => k,
                    _ => unreachable!(),
                };
                ws.run_forward_action(i, a, k, cx);
                assert!(probe.sent().is_empty(), "{a:?}: stale generation");
                assert_eq!(ws.info.as_deref(), Some(gone), "{a:?}");
            }
            // An id this connection never had.
            ws.info = None;
            let k = FwdKey {
                generation: 5,
                id: 9,
            };
            ws.run_forward_action(i, Action::ForwardStart(k), k, cx);
            assert!(probe.sent().is_empty());
            assert_eq!(ws.info.as_deref(), Some(gone));
            // A network forward without this computer's consent.
            ws.info = None;
            let k = FwdKey {
                generation: 5,
                id: 2,
            };
            ws.run_forward_action(i, Action::ForwardStart(k), k, cx);
            assert!(probe.sent().is_empty(), "no consent: nothing sent");
            assert!(ws.info.is_some(), "and the user is told why");
            // The live rows: sent.
            let k = FwdKey {
                generation: 5,
                id: 1,
            };
            ws.run_forward_action(i, Action::ForwardStart(k), k, cx);
            ws.run_forward_action(i, Action::ForwardStop(k), k, cx);
            assert_eq!(
                probe.sent(),
                [(5, ForwardCommand::Start(1)), (5, ForwardCommand::Stop(1))]
            );
            // The connection ended: same key, nothing sent, the user is told.
            let Some(Tab::Terminal(t)) = ws.tabs.get(i) else {
                panic!("terminal tab");
            };
            let view = t.pane().view.clone();
            let mut f = view.read(cx).forwards(cx).expect("forwards");
            f.ended = true;
            view.update(cx, |v, _| v.set_forwards_for_test(f));
            ws.info = None;
            ws.run_forward_action(i, Action::ForwardStop(k), k, cx);
            assert!(probe.sent().is_empty(), "ended: nothing sent");
            assert_eq!(ws.info.as_deref(), Some(gone));
        });
    }
}
