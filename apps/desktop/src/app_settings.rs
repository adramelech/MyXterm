//! Small persisted app preferences (`settings.toml` next to `sessions.toml`). No secrets ever.
//!
//! - Written atomically and durably, 0600, previous version kept as `.bak` (`myxterm_paths::store`, F-SEC-1).
//! - A second MyXterm window never silently undoes this one's preferences: a save writes only the keys this window
//!   changed since it read the file, on top of what is on disk now; every other key (including ones a newer MyXterm
//!   wrote that this build doesn't know) keeps the value on disk.
//! - A damaged file (not TOML) is never overwritten (F-SEC-2): it is kept as `settings.toml.damaged-<time>`, the
//!   previous version (`settings.toml.bak`) is loaded if it reads, else the defaults, and a banner that stays until
//!   dismissed says so, naming session logging (which a reset turns off). A missing file beside a backup loads the
//!   backup. A file that is TOML but holds a value this build can't read keeps every key it can read.

use myxterm_l10n::tr;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// User's theme choice. `System` follows the OS light/dark appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeChoice {
    #[default]
    System,
    Dark,
    Light,
    HighContrast,
    Graphite,
}

/// Which program opens RDP sessions left on "As in Settings".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RdpClient {
    /// A MyXterm tab (the bundled RDP engine). Without the engine the system app opens instead.
    #[default]
    Builtin,
    /// The system's RDP app (Windows App, mstsc, Remmina, FreeRDP). Without one, a MyXterm tab opens instead.
    System,
}

/// What a click on the tab strip's "+" opens (issue #356). A right click on "+", or its arrow, offers all of them
/// and the recent saved sessions whatever this says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlusOpens {
    /// A new local terminal (as before).
    Local,
    /// The New session… editor.
    NewSession,
    /// Connect… (the host picker).
    Connect,
    /// One saved session ([`Settings::plus_session`]); the host picker when it is gone.
    Saved,
    /// The menu with all of these and the recent saved sessions, as a right click does. "+" has no arrow then.
    Menu,
}

/// Also what a settings file without the value means: the App Store edition has no local terminal.
impl Default for PlusOpens {
    fn default() -> Self {
        if crate::edition::STORE {
            PlusOpens::Connect
        } else {
            PlusOpens::Local
        }
    }
}

impl PlusOpens {
    pub const ALL: [PlusOpens; 5] = [
        PlusOpens::Local,
        PlusOpens::NewSession,
        PlusOpens::Connect,
        PlusOpens::Saved,
        PlusOpens::Menu,
    ];
}

/// How wide a tab in the strip can be (issue #358). Compact also shows the PROD label as a coloured dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TabWidth {
    Compact,
    /// As before: up to 180 px.
    #[default]
    Normal,
    Wide,
}

impl TabWidth {
    pub const ALL: [TabWidth; 3] = [TabWidth::Compact, TabWidth::Normal, TabWidth::Wide];
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// How close the rows of the session list in the sidebar are (APP-117).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SessionList {
    /// 28 px a row.
    #[default]
    Roomy,
    /// 24 px a row, the least a pointer target may measure (UI_SPEC §9, §18).
    Compact,
}

impl SessionList {
    pub const ALL: [SessionList; 2] = [SessionList::Roomy, SessionList::Compact];
}

fn is_builtin_vnc(c: &VncClient) -> bool {
    *c == VncClient::Builtin
}

/// Which program opens VNC sessions left on "As in Settings" (PROTO-004). Built-in by default, like RDP; without the
/// VNC engine the system app opens instead. No released version wrote this key, so there is nothing to migrate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum VncClient {
    /// A MyXterm tab (the bundled VNC engine). Without the engine the system app opens instead.
    #[default]
    Builtin,
    /// The system's VNC app (Screen Sharing, TigerVNC, Remmina...).
    System,
}

/// "Option as Meta" (S14.02): which Option (Alt) key sends ESC + key in a terminal instead of its composed character
/// (Option+B: ESC b, not ∫). Off by default on macOS: Option then types the layout's characters (@, €, [ on many
/// layouts). On by default on Windows and Linux (issue #463), where those characters are AltGr's: see
/// [`default_option_as_meta`].
/// Left and Right are macOS only (the app can tell the sides apart there); elsewhere the setting is Off or Both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum OptionAsMeta {
    #[default]
    Off,
    Left,
    Right,
    Both,
}

/// Off on macOS; both Alt keys on Windows and Linux, as in every terminal there (nano, readline, emacs, mc; issue #463).
/// AltGr is not Alt: Linux reports it without Alt, and Windows' Ctrl+Alt text is recognised first (BUG-067).
fn default_option_as_meta() -> OptionAsMeta {
    if crate::platform::IS_MAC {
        OptionAsMeta::Off
    } else {
        OptionAsMeta::Both
    }
}

/// "Command suggestions" (TERM-147): from the user's own commands on this host and the snippets. Off by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CommandSuggestions {
    #[default]
    Off,
    /// The list, when its key is pressed.
    OnKey,
    /// The rest of the line in grey while typing too.
    WhileTyping,
}

impl CommandSuggestions {
    pub const ALL: [CommandSuggestions; 3] = [
        CommandSuggestions::Off,
        CommandSuggestions::OnKey,
        CommandSuggestions::WhileTyping,
    ];

    pub fn mode(self) -> myxterm_suggest::Mode {
        match self {
            CommandSuggestions::Off => myxterm_suggest::Mode::Off,
            CommandSuggestions::OnKey => myxterm_suggest::Mode::Key,
            CommandSuggestions::WhileTyping => myxterm_suggest::Mode::Typing,
        }
    }
}

/// "Paste with the mouse" (TERM-124): which mouse button pastes the clipboard into a terminal, as PuTTY's right
/// click and the X11 middle click do. Off by default on every OS; never pastes in PROD panes (UI_SPEC §5).
/// `RightCopyPaste` (issue #344) is Windows Terminal's right click: it copies the selection and clears it, or pastes
/// when nothing is selected; its copy works in PROD panes too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum MousePaste {
    #[default]
    Off,
    RightClick,
    MiddleClick,
    Both,
    RightCopyPaste,
}

impl MousePaste {
    pub const ALL: [MousePaste; 5] = [
        MousePaste::Off,
        MousePaste::RightClick,
        MousePaste::MiddleClick,
        MousePaste::Both,
        MousePaste::RightCopyPaste,
    ];

    /// Whether this choice pastes on a right click (`right`) or on a middle click (`!right`). With
    /// `RightCopyPaste` a right click pastes only when nothing is selected (see [`MousePaste::right_copies`]).
    pub fn pastes_on(self, right: bool) -> bool {
        match self {
            MousePaste::Off => false,
            MousePaste::RightClick | MousePaste::RightCopyPaste => right,
            MousePaste::MiddleClick => !right,
            MousePaste::Both => true,
        }
    }

    /// Whether a right click copies the selection (and clears it) when there is one, instead of pasting.
    pub fn right_copies(self) -> bool {
        self == MousePaste::RightCopyPaste
    }
}

/// Settings → Remote desktop → "Sharp RDP picture on scaled displays" (issue #354): whether an RDP desktop gets the
/// display's own pixels and its scale. `Auto`: where stretching blurs (125 %, 150 %, 175 %), not at 200 %.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RdpSharp {
    #[default]
    Auto,
    Always,
    Never,
}

impl RdpSharp {
    pub const ALL: [RdpSharp; 3] = [RdpSharp::Auto, RdpSharp::Always, RdpSharp::Never];
}

/// Settings → Remote desktop → "Windows key, Alt+Tab" (issue #462, Windows and Linux): when the keys the system keeps for
/// itself go to a remote desktop that has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RdpSystemKeys {
    Always,
    FullScreen,
    Never,
}

/// Linux: in full screen only, because the keys go through a grab there that also keeps this computer's lock shortcut, and
/// on X11 its locker (review REMOTE_DESKTOPS_CODE_R1 M4).
impl Default for RdpSystemKeys {
    fn default() -> Self {
        match cfg!(target_os = "linux") {
            true => RdpSystemKeys::FullScreen,
            false => RdpSystemKeys::Always,
        }
    }
}

impl RdpSystemKeys {
    pub const ALL: [RdpSystemKeys; 3] = [
        RdpSystemKeys::Always,
        RdpSystemKeys::FullScreen,
        RdpSystemKeys::Never,
    ];

    /// Whether they go there now.
    pub fn takes(self, full_screen: bool) -> bool {
        match self {
            RdpSystemKeys::Always => true,
            RdpSystemKeys::FullScreen => full_screen,
            RdpSystemKeys::Never => false,
        }
    }
}

/// Settings → Terminal → Colour scheme (TERM-126): Automatic follows the theme (MyXterm Night / Day / Night HC);
/// any other choice stays whatever the theme (UI_SPEC §9: a scheme the user chose never changes by itself).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalScheme {
    #[default]
    Auto,
    Night,
    Day,
    NightHc,
    Slate,
    Sand,
    Graphite,
    GraphiteBlack,
}

impl TerminalScheme {
    pub const ALL: [TerminalScheme; 8] = [
        TerminalScheme::Auto,
        TerminalScheme::Night,
        TerminalScheme::Day,
        TerminalScheme::NightHc,
        TerminalScheme::Graphite,
        TerminalScheme::GraphiteBlack,
        TerminalScheme::Slate,
        TerminalScheme::Sand,
    ];

    /// The fixed scheme, or `None` for Automatic.
    pub fn fixed(self) -> Option<myxterm_terminal::Scheme> {
        use myxterm_terminal::Scheme as S;
        match self {
            TerminalScheme::Auto => None,
            TerminalScheme::Night => Some(S::Night),
            TerminalScheme::Day => Some(S::Day),
            TerminalScheme::NightHc => Some(S::NightHc),
            TerminalScheme::Slate => Some(S::Slate),
            TerminalScheme::Sand => Some(S::Sand),
            TerminalScheme::Graphite => Some(S::Graphite),
            TerminalScheme::GraphiteBlack => Some(S::GraphiteBlack),
        }
    }
}

fn default_terminal_font_size() -> u8 {
    crate::theme::size::TERMINAL_FONT as u8
}

fn is_default_terminal_font_size(v: &u8) -> bool {
    *v == default_terminal_font_size()
}

/// A program of the user's, started for a session (`myxterm_sessions::tool`). `command` is as typed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExternalTool {
    pub name: String,
    pub command: String,
    /// In a terminal tab, for programs that print.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub in_tab: bool,
}

/// One rule of the user's own highlighting. `colour` is a `myxterm_highlight::Role` by name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HighlightRule {
    pub text: String,
    pub colour: String,
    /// `text` is a regular expression.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pattern: bool,
    /// Tell the user when it appears in a session he isn't looking at (AUTO-101).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tell: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub theme: ThemeChoice,
    /// The command bar is a layout row (pinned) or hidden until asked for (unpinned). Pinned on first run.
    #[serde(default = "yes")]
    pub command_bar_pinned: bool,
    /// Words beside the command bar's icons.
    #[serde(default = "yes")]
    pub command_bar_labels: bool,
    /// Ids of the sessions opened most recently, newest first (at most [`RECENT_MAX`]). Ids only, no secrets.
    #[serde(default)]
    pub recent: Vec<String>,
    /// How many of them the Hosts page shows (discussion #464): one of [`HOME_RECENT`], 0 for none.
    #[serde(default = "home_recent", skip_serializing_if = "is_home_recent")]
    pub home_recent: usize,
    /// SSH tabs open the Files dock by themselves once SFTP is up on their connection (MobaXterm behaviour). Devices
    /// without SFTP (switches, routers) keep it closed and quiet.
    #[serde(default = "yes")]
    pub files_auto_open: bool,
    /// Ids of the saved sessions whose server had SFTP the last time it answered (at most
    /// `files_auto::SEEN_MAX`): their tabs open with the Files column already in place, so it never appears
    /// under a running program. Ids only, no host names, no secrets.
    #[serde(default)]
    pub files_seen: Vec<String>,
    /// The user closed the Files dock by hand the last time they toggled it on a terminal tab (issue #212 item 5):
    /// with "Open Files automatically" on, tabs then keep it closed until the user opens it again. Opening it by
    /// hand, or switching the setting on, clears this.
    #[serde(default)]
    pub files_dock_hidden: bool,
    /// The Hosts page layout the user picked (issue #212 item 4): `true` = list, `false` = cards. Not set: cards up
    /// to the card limit, a list above it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_list: Option<bool>,
    /// The user hid the Sessions sidebar (View > Sessions sidebar, ⌘B / Ctrl+Shift+B; issue #212 item 6): the next start opens
    /// with it hidden. Showing it again clears this.
    #[serde(default)]
    pub sidebar_hidden: bool,
    /// The Sessions sidebar's width in px, dragged by the user (issue #448). Not set: the default, which follows the
    /// window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<u16>,
    /// The Files panel's width in px, dragged by the user (SESS-136). Not set: the default, which follows the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_width: Option<u16>,
    /// The height in px of the transfers in the Files panel, dragged by the user (SFTP-114). Not set: as high as they need,
    /// up to a limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfers_height: Option<u16>,
    /// They are folded to their title row.
    #[serde(default, skip_serializing_if = "is_default")]
    pub transfers_folded: bool,
    /// The same for the Commander.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commander_transfers_height: Option<u16>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub commander_transfers_folded: bool,
    /// The saved workspace that opens at start, instead of the last session's tabs (discussion #464). Its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_workspace: Option<String>,
    /// The Commands panel under the session tree is shown (issue #202), and its height in px if it was dragged.
    #[serde(default, skip_serializing_if = "is_default")]
    pub history_panel: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_panel_height: Option<u16>,
    /// What the panel shows: "monitor" (MON-001), "snippets" (AUTO-001), anything else the commands.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub side_panel: String,
    /// The row of buttons above the status bar, and the ids of the snippets that have one (AUTO-001).
    #[serde(default, skip_serializing_if = "is_default")]
    pub snippet_bar: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snippet_buttons: Vec<String>,
    /// The buttons that press Enter: by id, the hash of the snippet's name and text as they were when that was ticked.
    /// Written also when it is empty: only a table is merged by its keys, so no window brings back what another took away.
    #[serde(default)]
    pub snippet_enter: std::collections::BTreeMap<String, String>,
    /// They do so only where an empty line waits at a prompt.
    #[serde(default = "yes")]
    pub snippet_enter_prompt: bool,
    /// Saved sessions whose host didn't answer as a Linux host does: "session-id host:port". Not asked again by itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub monitor_not: Vec<String>,
    /// Hosts of PROD sessions are monitored as any other; off = never.
    #[serde(default = "yes")]
    pub monitor_prod: bool,
    /// The saved sessions on the board of hosts (MON-002), by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub board_hosts: Vec<String>,
    /// From how many percent on the board marks a figure; 0: never.
    #[serde(default = "ninety")]
    pub board_cpu: u8,
    #[serde(default = "ninety")]
    pub board_memory: u8,
    #[serde(default = "ninety")]
    pub board_disk: u8,
    /// Seconds between two questions to a host of the board; 0: the usual ten.
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub board_every: u16,
    /// The status bar shows the figures of the host in front, unless its session says no (MON-001).
    #[serde(default = "yes")]
    pub monitor_bar: bool,
    /// The Sessions sidebar is on the right of the window (issue #448).
    #[serde(default)]
    pub sidebar_right: bool,
    /// The Files panel is on the left of the tab instead of the right, in every window (issue #448).
    #[serde(default)]
    pub files_left: bool,
    /// Windows: the command bar is the title bar too, from the next start.
    #[serde(default)]
    pub own_title_bar: bool,
    /// Keyword highlighting of terminal output (TERM-015): errors, warnings, state changes, quiet timestamps.
    #[serde(default = "yes")]
    pub highlight_output: bool,
    /// The Rich profile (ENV_COLOUR_R1 §4.2): also addresses, interface names, URLs and generic success words.
    #[serde(default)]
    pub highlight_rich: bool,
    /// The user's own highlighting (HL-001).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub highlight_rules: Vec<HighlightRule>,
    /// The user's external tools (SESS-115).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_tools: Vec<ExternalTool>,
    /// Session logging (TERM-014), the `[logging]` table.
    #[serde(default)]
    pub logging: LogSettings,
    /// Sessions-tree folders the user collapsed (paths). View state is per user and machine, never in
    /// `sessions.toml` (SESSION_TREE_R1 §1.1). `None` until the user first collapses or expands a folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapsed_folders: Option<Vec<Vec<String>>>,
    /// Saved searches of the Sessions list (SESS-113), as typed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub saved_searches: Vec<String>,
    /// The Kubernetes contexts marked as production (CONT-001); one whose name says so needs no mark.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prod_clusters: Vec<String>,
    /// The Kubernetes contexts whose pods were shown last, newest first (at most [`RECENT_MAX`]); names only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_clusters: Vec<String>,
    /// Groups of the Sessions tree whose rows are folded away ([`crate::session_tree::Group::fold_id`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded_groups: Vec<String>,
    /// "Lock arrangement" (SESSION_TREE_R1 §2.3): no drag, cut/paste, rename or delete in the Sessions tree.
    #[serde(default)]
    pub lock_arrangement: bool,
    /// The read-only `~/.ssh/config` group in the Sessions tree (issue #342). Shown by default; hiding it changes only
    /// the tree: those hosts are still found by the command box and the palette.
    #[serde(default = "yes")]
    pub show_ssh_config: bool,
    /// "RDP client" (PROTO-003): MyXterm's own RDP tab (default) or the system's RDP app. A session's own "Open in"
    /// choice wins over this. The older `rdp_in_tab` switch (default off) is no longer read.
    #[serde(default)]
    pub rdp_client: RdpClient,
    /// "VNC client" (PROTO-004): MyXterm's own VNC tab (default) or the system's VNC app. A session's own "Open in"
    /// choice wins over this.
    #[serde(default, skip_serializing_if = "is_builtin_vnc")]
    pub vnc_client: VncClient,
    /// "Copy on select" (TERM-124, PuTTY style): text selected with the mouse in a terminal goes to the clipboard
    /// when the button is released. Off by default.
    #[serde(default)]
    pub copy_on_select: bool,
    /// "Middle click pastes the selection" (TERM-152, Linux): what is selected in a terminal becomes the desktop's
    /// primary selection, and a middle click pastes that. On by default, as in every terminal there.
    #[serde(default = "yes")]
    pub primary_selection: bool,
    /// "Text pointer over the terminal" (issue #391): the I-beam pointer over terminal text, as MobaXterm and Linux
    /// terminals show it. On by default; off keeps the arrow.
    #[serde(default = "yes")]
    pub text_pointer: bool,
    /// "Do not wrap long lines" (TERM-146) for the panes that have no switch of their own. Off by default.
    #[serde(default)]
    pub long_lines: bool,
    /// "Paste with the mouse" (TERM-124). Off by default.
    #[serde(default)]
    pub mouse_paste: MousePaste,
    /// "Command suggestions" (TERM-147). Off by default and then not written.
    #[serde(default, skip_serializing_if = "is_default")]
    pub command_suggestions: CommandSuggestions,
    /// "Allow right-click paste in PROD tabs" (issue #467, UI_SPEC §5). Off by default; turning it on asks first.
    /// Only here, never in a session file, an import or a settings sync: each computer asks its own user.
    #[serde(default)]
    pub prod_right_paste: bool,
    /// "Ctrl+PgUp / Ctrl+PgDn switch tabs" (Windows and Linux, issue #201). On by default. Off: in a terminal the keys
    /// go to the program (ESC [5;5~ / ESC [6;5~, vim -p tabs), and tabs switch with Ctrl+Tab / Ctrl+Shift+Tab.
    #[serde(default = "yes")]
    pub ctrl_page_switches_tabs: bool,
    /// "Alt+1 to Alt+9 switch tabs" (Windows and Linux, issue #463). On by default. Off: in a terminal the keys go to
    /// the program (ESC 1 … ESC 9).
    #[serde(default = "yes")]
    pub alt_digits_switch_tabs: bool,
    /// "Shift+arrow keys switch tabs and scroll" (SESS-126). Off by default: some programs use these keys.
    #[serde(default, skip_serializing_if = "is_default")]
    pub shift_arrows: bool,
    /// "Confirm closing live sessions" (TERM-105, issue #227). On by default. Off: a tab or split pane whose live
    /// sessions are all non-PROD closes without the close sheet. PROD sessions, a running Run on hosts and quitting
    /// still ask (UI_SPEC §5).
    #[serde(default = "yes")]
    pub confirm_close_live: bool,
    /// "Close the tab when you end the session" (SESS-138, discussion #464). Off by default.
    #[serde(default)]
    pub close_tab_on_exit: bool,
    /// "Click a connected session to go to its tab" (issue #466). On by default. A single click in the Sessions sidebar
    /// never connects; off: it only selects.
    #[serde(default = "yes")]
    pub click_goes_to_tab: bool,
    /// "Ctrl+C copies the selection" (TERM-127, Windows Terminal style; Windows and Linux). Off by default. On: Ctrl+C
    /// with a selection copies it and sends nothing, so the next Ctrl+C interrupts; never in a PROD pane.
    #[serde(default)]
    pub ctrl_c_copies: bool,
    /// "Ctrl+V pastes" (TERM-127; Windows and Linux). Off by default: Ctrl+V is vim's block selection and the
    /// shell's literal next character. Never in a PROD pane.
    #[serde(default)]
    pub ctrl_v_pastes: bool,
    /// "Clipboard in RDP and VNC tabs" (docs/design/RDP_CLIPBOARD.md §6). Off: the clipboard channel isn't registered.
    #[serde(default = "yes")]
    pub rdp_clipboard: bool,
    /// What versions up to 1.0 read instead of `rdp_system_keys`: false for "Never".
    #[serde(default = "yes")]
    pub rdp_win_key: bool,
    /// "Windows key, Alt+Tab" (issue #462). Absent: `rdp_win_key` decides ([`Settings::system_keys`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rdp_system_keys: Option<RdpSystemKeys>,
    /// "Sharp RDP picture on scaled displays" (issue #354).
    #[serde(default)]
    pub rdp_sharp: RdpSharp,
    /// "Remember RDP passwords" (issue #539): the sign-in card's box starts ticked, never for PROD. Off by default.
    #[serde(default)]
    pub rdp_remember: bool,
    /// Workspaces (WS-001): reopen the tabs of the last run as cold tabs (nothing connects). Off by default; turning it
    /// off deletes `last-session.toml`.
    #[serde(default)]
    pub restore_last_session: bool,
    /// "Option as Meta" (macOS, off by default) / "Alt as Meta" (Windows, Linux, on by default) in terminals.
    #[serde(default = "default_option_as_meta")]
    pub option_as_meta: OptionAsMeta,
    /// Restored and bulk-opened cold tabs that are eligible (no PROD, no startup command, saved sessions only) connect
    /// by themselves, a few at a time. Off by default; PROD never connects by itself.
    #[serde(default)]
    pub connect_restored: bool,
    /// "Own command history per local tab" (discussion #473). Off by default: the files hold what was typed.
    #[serde(default)]
    pub tab_history: bool,
    /// "Drop-down terminal" (TERM-101). Off by default: its key is taken from every other program.
    #[serde(default)]
    pub drop_terminal: bool,
    /// Its key, as `myxterm_keymap::Chord` writes it.
    #[serde(default = "drop_key", skip_serializing_if = "is_drop_key")]
    pub drop_terminal_key: String,
    /// Its share of the screen, in percent: `myxterm_quick_terminal::WIDTHS` and `HEIGHTS`.
    #[serde(default = "drop_width", skip_serializing_if = "is_drop_width")]
    pub drop_terminal_width: u8,
    #[serde(default = "drop_height", skip_serializing_if = "is_drop_height")]
    pub drop_terminal_height: u8,
    /// "Bell" (TERM-109). A session can have its own.
    #[serde(default)]
    pub bell: myxterm_sessions::terminal::BellMode,
    /// "Mark the tab when a long command ends" (TERM-145), also for a program's messages.
    #[serde(default = "yes")]
    pub alert_mark: bool,
    /// "Long means", in seconds: one of `pane_alerts::LONG_CHOICES`.
    #[serde(default = "alert_after")]
    pub alert_after: u16,
    /// "Lock after a time without input" (APP-110), in minutes: one of `myxterm_app_lock::CHOICES`; 0: never.
    #[serde(default)]
    pub app_lock_minutes: u16,
    /// The way the person unlocked MyXterm the last time, and on which computer (`app_lock::kept`); empty: never.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_lock_proven: String,
    /// "Also send a system notification", while MyXterm isn't in front. Off by default.
    #[serde(default)]
    pub alert_notify: bool,
    /// "Open all" / "Open selected" (SESS-102) open cold tabs instead of connecting. Off by default.
    #[serde(default)]
    pub open_many_cold: bool,
    /// "One-click SOCKS proxy on PROD" (issue #335): the tab menu's proxy row asks twice on a PROD pane (default), or
    /// is off there. Elsewhere it always opens with one press.
    #[serde(default = "yes")]
    pub prod_socks_proxy: bool,
    /// "Allow rlogin and rsh" (PROTO-101): off by default. A restored backup leaves it as it is
    /// (`myxterm_backup::KEPT_SETTINGS`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rlogin_rsh_allowed: bool,
    /// "Reconnect lost sessions automatically" (issue #327). Off by default. Only a lost link of a saved, non-PROD
    /// built-in-engine SSH session that signs in with a key or the agent; never PROD.
    #[serde(default)]
    pub auto_reconnect: bool,
    /// Quick Connect asks for a user name when the address has none (issue #465); off = the local name, as before.
    #[serde(default = "yes")]
    pub ask_quick_user: bool,
    /// "Login for new sessions" (SESS-002): the id of the saved login the editor starts a new SSH or RDP session with.
    /// Nothing else reads it. One that was deleted counts as none.
    #[serde(default)]
    pub new_session_login: Option<String>,
    /// "Always type the fingerprint" (UI_SPEC §5): replacing or removing a recorded host key asks for the end of the
    /// fingerprint on every host, not only on PROD ones. Off by default.
    #[serde(default)]
    pub always_type_fingerprint: bool,
    /// Offline mode (APP-011): MyXterm connects to nothing by itself. Off by default.
    #[serde(default)]
    pub offline: bool,
    /// Settings → Terminal → Font (TERM-126): a family installed on this computer; `None` = the bundled JetBrains
    /// Mono. Kept as written even while that family isn't installed (the bundled one is drawn and the row says so),
    /// so a settings file copied between computers works again where the font exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_font: Option<String>,
    /// Settings → Terminal → Font size: the size every pane zooms from, 8–32 (clamped when applied).
    #[serde(
        default = "default_terminal_font_size",
        skip_serializing_if = "is_default_terminal_font_size"
    )]
    pub terminal_font_size: u8,
    /// Settings → Terminal → Colour scheme.
    #[serde(default, skip_serializing_if = "is_auto_scheme")]
    pub terminal_scheme: TerminalScheme,
    /// Settings → Files → Edit with (SFTP-006): the text editor command for remote files; empty = the system's.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub files_edit_with: String,
    /// Editors for some file types (issue #437), each as "yaml, yml = code". Only here, never in a session file or an
    /// import.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_edit_rules: Vec<String>,
    /// Settings → Files → Edit files in (SFTP-111): the user's own editor (true) or a tab. `None`: as before the choice
    /// existed, so whoever set an editor keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_own_editor: Option<bool>,
    /// Settings → Files → Keep drafts of unsaved text (EDIT-103). Off by default. Only here, never in a session file or an
    /// import.
    #[serde(default, skip_serializing_if = "is_default")]
    pub editor_drafts: crate::drafts::Keep,
    /// Settings → Files → Download folder (issue #337): where Files downloads go when a tab has no folder of its own;
    /// empty = the system's Downloads. Only here, never in a session file or an import.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub download_folder: String,
    /// Settings → Files → Ask where to save each download (issue #337). Off by default.
    #[serde(default, skip_serializing_if = "is_default")]
    pub download_ask: bool,
    /// Settings → Files → Double-click on a file (issue #517): show it in a tab instead of downloading it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub files_click_shows: bool,
    /// Settings → Files → Keep the server's file date (issue #434). On by default.
    #[serde(default = "yes")]
    pub download_keep_dates: bool,
    /// Settings → Files → Copy small files as one stream (XFER-106). On by default.
    #[serde(default = "yes")]
    pub files_one_stream: bool,
    /// Settings → Terminal → Custom colours (issue #238): `#RRGGBB` words over the scheme, 16 ANSI colours and
    /// optionally foreground, background and cursor (see `myxterm_terminal::ColorOverrides::parse`). Empty: the
    /// scheme's own colours.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_colors: Vec<String>,
    /// Settings → Terminal → "Tint the background by environment" (issue #330): off, production only, or every
    /// classified environment. Off by default; never in high contrast.
    #[serde(default, skip_serializing_if = "is_default")]
    pub terminal_env_tint: crate::env_tint::TintScope,
    /// Settings → Terminal → Background image (APP-123): the file's full path; empty: none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub terminal_image: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub terminal_image_fit: crate::term_picture::Fit,
    #[serde(default, skip_serializing_if = "is_default")]
    pub terminal_image_strength: crate::term_picture::Strength,
    /// "VNC viewer program" (issue #362): the full path of the VNC viewer the system client uses; empty: look for one.
    /// Only here, never in a session file or an import (Fable M10).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub vnc_viewer: String,
    /// "New tab button" (issue #356): what a click on "+" opens. Local terminal by default.
    #[serde(default, skip_serializing_if = "is_default")]
    pub plus_opens: PlusOpens,
    /// The saved session "+" opens with [`PlusOpens::Saved`] (its id; no secrets).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plus_session: Option<String>,
    /// "Tab width" (issue #358). Normal by default.
    #[serde(default, skip_serializing_if = "is_default")]
    pub tab_width: TabWidth,
    /// MyXterm's icon in the menu bar, the notification area or the panel (APP-107). Off by default.
    #[serde(default, skip_serializing_if = "is_default")]
    pub tray_icon: bool,
    /// "Tabs as a list at the side" (APP-126) instead of a bar over the window. Off by default.
    #[serde(default, skip_serializing_if = "is_default")]
    pub tabs_side: bool,
    /// The width the user gave that list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tabs_width: Option<u16>,
    /// "Session list" (APP-117): roomy by default.
    #[serde(default, skip_serializing_if = "is_default")]
    pub session_list: SessionList,
    /// "Tab title" (TERM-110). The session's name by default.
    #[serde(default, skip_serializing_if = "is_default")]
    pub tab_title: myxterm_sessions::terminal::TabTitle,
    /// The one-time note "MyXterm is running as administrator" was shown (issue #360 M6): once per install.
    #[serde(default, skip_serializing_if = "is_default")]
    pub elevated_note_shown: bool,
    /// The one-time note that Alt+Tab goes to the remote desktop now was shown (issue #462): once per install.
    #[serde(default, skip_serializing_if = "is_default")]
    pub system_keys_note_shown: bool,
    /// "Allow AI agents to use MyXterm" (MCP-001): the master switch, off by default. Kept in every build so a build
    /// without the `agents` feature does not drop it; only a build with the feature acts on it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub agents_enabled: bool,
    /// "Interface size" in percent (issue #347): one of `myxterm_ui_scale::STEPS`, 100 by default and then not
    /// written. Another number read from the file is used as the nearest step.
    #[serde(
        default = "default_ui_scale",
        skip_serializing_if = "is_default_ui_scale"
    )]
    pub ui_scale: u16,
    /// "Language" (APP-111): a language code (`ru`, `pt-BR` …) chosen in Settings, or empty to follow the system.
    /// Applied at the next start. Read before the first window ([`saved_ui_language`]); not written while empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ui_language: String,
    /// The one-time offer of a draft translation of the system language was answered (APP-111, review M13).
    #[serde(default, skip_serializing_if = "is_default")]
    pub language_note_shown: bool,
    /// "Restart now" for a setting: how the next start begins (settings_restart.rs). Written at that quit, empty again
    /// once that start has read it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub after_restart: String,
}

fn default_ui_scale() -> u16 {
    myxterm_ui_scale::DEFAULT_PERCENT
}

fn is_default_ui_scale(v: &u16) -> bool {
    *v == myxterm_ui_scale::DEFAULT_PERCENT
}

fn is_auto_scheme(s: &TerminalScheme) -> bool {
    *s == TerminalScheme::Auto
}

/// Session log format (see `myxterm_sessionlog::Format`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LogFormat {
    #[default]
    Plain,
    Raw,
}

/// Per-line timestamps in plain logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LogStamps {
    #[default]
    Off,
    Local,
    Utc,
}

/// Rotation sizes offered in Settings, in MB (0 = never rotate).
pub const LOG_ROTATE_MB: [u32; 4] = [0, 10, 100, 1000];

/// Session logging preferences. Off by default; nothing here is a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogSettings {
    /// Every new terminal pane starts logging (Pane → Start or stop logging works either way).
    pub enabled: bool,
    /// Log folder; empty = `<data dir>/logs`. `~/` means the home folder.
    pub folder: String,
    pub template: String,
    pub format: LogFormat,
    pub timestamps: LogStamps,
    /// Start a new file after this many MB (0 = never).
    pub rotate_mb: u32,
    /// While logging is failed, nothing typed reaches the session until the user retries or stops logging.
    pub lock_input: bool,
    /// When the expanded file name exists: a new numbered file (default) or append (TERM-014, PuTTY parity).
    pub if_exists: myxterm_sessions::LogIfExists,
    /// Plain logs: header and footer lines (session, host, start and end time). On by default, so a new-file log is
    /// framed like an appended one (BUG-050); always on for appended logs. Stored as `header_footer`: the old key
    /// `header` holds the old default (`false`, saved in every settings file) that nobody chose, so it is ignored.
    #[serde(rename = "header_footer")]
    pub header: bool,
    /// A saved session's own folder inside the log folder (`[session.log] folder`, relative). Never saved here.
    #[serde(skip)]
    pub sub_folder: Option<String>,
    /// Continue this file (a reconnect of an appending pane). Never saved here.
    #[serde(skip)]
    pub resume: Option<PathBuf>,
}

impl Default for LogSettings {
    fn default() -> Self {
        LogSettings {
            enabled: false,
            folder: String::new(),
            template: myxterm_sessionlog::DEFAULT_TEMPLATE.to_string(),
            format: LogFormat::Plain,
            timestamps: LogStamps::Off,
            rotate_mb: 0,
            lock_input: false,
            if_exists: myxterm_sessions::LogIfExists::New,
            header: true,
            sub_folder: None,
            resume: None,
        }
    }
}

/// Where logs go when the folder setting is empty: `<data dir>/logs`, or `data/logs` beside a portable executable.
pub fn default_log_folder() -> Option<PathBuf> {
    myxterm_paths::logs_dir()
}

impl LogSettings {
    /// The log folder: [`LogSettings::base_root`], and inside it a saved session's own relative folder, if any.
    /// The home folder itself is never a log folder (a session file must not aim logs at `~`; review R1 M1).
    pub fn root(&self) -> Result<PathBuf, String> {
        let mut root = self.base_root()?;
        if let Some(sub) = &self.sub_folder {
            for piece in sub.split(['/', '\\']) {
                let p = myxterm_sessionlog::sanitize_piece(
                    piece.trim(),
                    myxterm_sessionlog::Os::CURRENT,
                );
                if !p.is_empty() && p != "." && p != ".." {
                    root.push(p);
                }
            }
        }
        if crate::platform::home_dir().is_some_and(|h| h == root) {
            return Err(tr!(
                "The log folder can't be the home folder itself: choose a folder inside it."
            )
            .into());
        }
        Ok(root)
    }

    /// The folder the setting names (`~/` expanded; must be a full path) or the default under the data folder.
    pub fn base_root(&self) -> Result<PathBuf, String> {
        let f = self.folder.trim();
        if f.is_empty() {
            if myxterm_paths::ensure_writable().is_err() {
                return Err(tr!(
                    "The portable data folder is read-only, so logs can't be written there: choose a log folder in Settings."
                )
                .into());
            }
            return default_log_folder().ok_or_else(|| {
                tr!("No home folder: choose a log folder in Settings.").to_string()
            });
        }
        let p = match f.strip_prefix("~/").or_else(|| f.strip_prefix("~\\")) {
            Some(rest) => crate::platform::home_dir()
                .ok_or_else(|| tr!("No home folder to expand ~ in the log folder.").to_string())?
                .join(rest),
            None => PathBuf::from(f),
        };
        if !p.is_absolute() {
            return Err(tr!("The log folder must be a full path (or start with ~/).").into());
        }
        Ok(p)
    }

    /// The logger configuration for a pane (the input lock is the pane session's own).
    pub fn config(
        &self,
        input_lock: Option<myxterm_terminal::InputLock>,
    ) -> Result<myxterm_sessionlog::Config, String> {
        myxterm_sessionlog::validate(&self.template).map_err(|e| {
            tr!(
                "Can't start logging: the file name template is invalid ({e}).",
                e = e
            )
        })?;
        Ok(myxterm_sessionlog::Config {
            root: self
                .root()
                .map_err(|e| tr!("Can't start logging: {e}", e = e))?,
            template: self.template.clone(),
            format: match self.format {
                LogFormat::Plain => myxterm_sessionlog::Format::Plain,
                LogFormat::Raw => myxterm_sessionlog::Format::Raw,
            },
            timestamps: match self.timestamps {
                LogStamps::Off => myxterm_sessionlog::Timestamps::Off,
                LogStamps::Local => myxterm_sessionlog::Timestamps::Local,
                LogStamps::Utc => myxterm_sessionlog::Timestamps::Utc,
            },
            rotate_bytes: (self.rotate_mb > 0).then(|| u64::from(self.rotate_mb) * 1_000_000),
            input_lock: if self.lock_input { input_lock } else { None },
            if_exists: match self.if_exists {
                myxterm_sessions::LogIfExists::New => myxterm_sessionlog::IfExists::New,
                myxterm_sessions::LogIfExists::Append => myxterm_sessionlog::IfExists::Append,
            },
            header: self.header,
            resume: self.resume.clone(),
        })
    }
}

/// Whether this run may write session logs: demo mode never does.
pub fn logging_allowed() -> Result<(), &'static str> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        Err(tr!("Demo mode never writes session logs."))
    } else {
        Ok(())
    }
}

/// How many recent sessions are kept.
pub const RECENT_MAX: usize = 16;

/// The choices of "Recent hosts shown".
pub const HOME_RECENT: [usize; 4] = [0, 4, 8, RECENT_MAX];

fn is_drop_key(v: &str) -> bool {
    v == drop_key()
}

fn is_drop_width(v: &u8) -> bool {
    *v == drop_width()
}

fn is_drop_height(v: &u8) -> bool {
    *v == drop_height()
}

fn drop_key() -> String {
    "ctrl-`".into()
}

fn drop_width() -> u8 {
    100
}

fn drop_height() -> u8 {
    45
}

fn alert_after() -> u16 {
    10
}

fn home_recent() -> usize {
    8
}

fn is_home_recent(n: &usize) -> bool {
    *n == home_recent()
}

/// `id` becomes the newest recent session or cluster (deduplicated, capped).
pub fn push_recent(list: &mut Vec<String>, id: &str) {
    list.retain(|x| x != id);
    list.insert(0, id.to_string());
    list.truncate(RECENT_MAX);
}

fn yes() -> bool {
    true
}

fn is_zero_u16(n: &u16) -> bool {
    *n == 0
}

fn ninety() -> u8 {
    myxterm_monitor::board::Thresholds::default().cpu
}

impl Settings {
    /// From where on the board marks a figure; what can't be chosen there is the usual limit.
    pub fn board_limits(&self) -> myxterm_monitor::board::Thresholds {
        myxterm_monitor::board::Thresholds {
            cpu: self.board_cpu,
            memory: self.board_memory,
            disk: self.board_disk,
        }
        .checked()
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: ThemeChoice::default(),
            command_bar_pinned: true,
            command_bar_labels: true,
            files_auto_open: true,
            files_seen: Vec::new(),
            files_dock_hidden: false,
            home_list: None,
            sidebar_hidden: false,
            sidebar_width: None,
            files_width: None,
            transfers_height: None,
            transfers_folded: false,
            commander_transfers_height: None,
            commander_transfers_folded: false,
            start_workspace: None,
            history_panel: false,
            history_panel_height: None,
            side_panel: String::new(),
            monitor_not: Vec::new(),
            monitor_prod: true,
            board_hosts: Vec::new(),
            board_cpu: 90,
            board_memory: 90,
            board_disk: 90,
            board_every: 0,
            monitor_bar: true,
            snippet_bar: false,
            snippet_buttons: Vec::new(),
            snippet_enter: Default::default(),
            snippet_enter_prompt: true,
            sidebar_right: false,
            files_left: false,
            own_title_bar: false,
            highlight_output: true,
            highlight_rich: false,
            highlight_rules: Vec::new(),
            external_tools: Vec::new(),
            recent: Vec::new(),
            home_recent: home_recent(),
            logging: LogSettings::default(),
            collapsed_folders: None,
            saved_searches: Vec::new(),
            prod_clusters: Vec::new(),
            recent_clusters: Vec::new(),
            folded_groups: Vec::new(),
            lock_arrangement: false,
            show_ssh_config: true,
            rdp_client: RdpClient::Builtin,
            vnc_client: VncClient::Builtin,
            copy_on_select: false,
            primary_selection: true,
            text_pointer: true,
            long_lines: false,
            mouse_paste: MousePaste::Off,
            command_suggestions: CommandSuggestions::Off,
            prod_right_paste: false,
            ctrl_page_switches_tabs: true,
            alt_digits_switch_tabs: true,
            shift_arrows: false,
            confirm_close_live: true,
            close_tab_on_exit: false,
            click_goes_to_tab: true,
            ctrl_c_copies: false,
            ctrl_v_pastes: false,
            rdp_clipboard: true,
            rdp_win_key: true,
            rdp_system_keys: None,
            rdp_sharp: RdpSharp::Auto,
            rdp_remember: false,
            restore_last_session: false,
            option_as_meta: default_option_as_meta(),
            connect_restored: false,
            tab_history: false,
            drop_terminal: false,
            drop_terminal_key: drop_key(),
            drop_terminal_width: drop_width(),
            drop_terminal_height: drop_height(),
            bell: Default::default(),
            alert_mark: true,
            alert_after: alert_after(),
            app_lock_minutes: 0,
            app_lock_proven: String::new(),
            alert_notify: false,
            open_many_cold: false,
            prod_socks_proxy: true,
            rlogin_rsh_allowed: false,
            auto_reconnect: false,
            ask_quick_user: true,
            new_session_login: None,
            always_type_fingerprint: false,
            offline: false,
            terminal_font: None,
            terminal_font_size: default_terminal_font_size(),
            terminal_scheme: TerminalScheme::Auto,
            files_edit_with: String::new(),
            files_edit_rules: Vec::new(),
            files_own_editor: None,
            editor_drafts: crate::drafts::Keep::Never,
            download_folder: String::new(),
            download_ask: false,
            files_click_shows: false,
            download_keep_dates: true,
            files_one_stream: true,
            terminal_colors: Vec::new(),
            terminal_env_tint: crate::env_tint::TintScope::Off,
            terminal_image: String::new(),
            terminal_image_fit: Default::default(),
            terminal_image_strength: Default::default(),
            plus_opens: PlusOpens::default(),
            plus_session: None,
            vnc_viewer: String::new(),
            tab_width: TabWidth::Normal,
            tray_icon: false,
            tabs_side: false,
            tabs_width: None,
            session_list: SessionList::Roomy,
            tab_title: Default::default(),
            elevated_note_shown: false,
            system_keys_note_shown: false,
            agents_enabled: false,
            ui_scale: default_ui_scale(),
            ui_language: String::new(),
            language_note_shown: false,
            after_restart: String::new(),
        }
    }
}

fn path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None; // demo mode never persists preferences
    }
    myxterm_sessions::data_dir().map(|d| d.join("settings.toml"))
}

/// `settings.toml` as this process last read or wrote it.
pub struct SettingsFile {
    path: PathBuf,
    /// The file on disk as last read or written here, and its keys (some may be ones this build doesn't know).
    disk: myxterm_paths::store::Fingerprint,
    disk_table: toml::Table,
    /// What this window's preferences were when last read or written: a key whose value is still this one was not
    /// changed here, so a save leaves the value on disk alone.
    base: toml::Table,
    /// Saving is off (the file couldn't be read or set aside): never overwrite what we couldn't keep.
    blocked: bool,
}

fn to_table(s: &Settings) -> toml::Table {
    toml::Table::try_from(s).unwrap_or_default()
}

/// Every key of `disk` that this build can read; the keys it can't, as `key` or `table.key`.
fn lenient(disk: &toml::Table) -> (Settings, Vec<String>) {
    let mut good = toml::Table::new();
    let mut bad = Vec::new();
    let ok = |t: &toml::Table| t.clone().try_into::<Settings>().is_ok();
    for (k, v) in disk {
        let mut try_it = good.clone();
        try_it.insert(k.clone(), v.clone());
        if ok(&try_it) {
            good = try_it;
            continue;
        }
        // A table (`[logging]`): keep each of its keys that reads.
        if let toml::Value::Table(sub) = v {
            let mut kept = toml::Table::new();
            for (sk, sv) in sub {
                let mut t = kept.clone();
                t.insert(sk.clone(), sv.clone());
                let mut try_it = good.clone();
                try_it.insert(k.clone(), toml::Value::Table(t.clone()));
                if ok(&try_it) {
                    kept = t;
                } else {
                    bad.push(format!("{k}.{sk}"));
                }
            }
            good.insert(k.clone(), toml::Value::Table(kept));
        } else {
            bad.push(k.clone());
        }
    }
    (good.try_into().unwrap_or_default(), bad)
}

/// Three-way merge of preference tables: theirs (on disk now), with every key ours changed since `base` set to
/// ours. Tables merge key by key.
fn merge_tables(base: &toml::Table, ours: &toml::Table, theirs: &toml::Table) -> toml::Table {
    let mut out = theirs.clone();
    // Cleared here (an `Option` set back to `None` serialises as nothing): cleared there too, unless changed there.
    for (k, bv) in base {
        if !ours.contains_key(k) && theirs.get(k) == Some(bv) {
            out.remove(k);
        }
    }
    for (k, ov) in ours {
        let bv = base.get(k);
        if bv == Some(ov) {
            continue; // not changed here: the disk's value stays
        }
        match (ov, bv, theirs.get(k)) {
            (toml::Value::Table(o), Some(toml::Value::Table(b)), Some(toml::Value::Table(t))) => {
                out.insert(k.clone(), toml::Value::Table(merge_tables(b, o, t)));
            }
            _ => {
                out.insert(k.clone(), ov.clone());
            }
        }
    }
    out
}

const HEADER: &str = "# MyXterm preferences\n\n"; // l10n: not-ui text written into the preferences file

fn parse_table(bytes: &[u8]) -> Result<toml::Table, String> {
    std::str::from_utf8(bytes)
        .map_err(|e| e.to_string())
        .and_then(|t| t.parse::<toml::Table>().map_err(|e| e.to_string()))
}

/// "Some preferences couldn't be read…", naming session logging when one of its keys is among them.
fn unreadable_notice(name: &str, bad: &[String]) -> String {
    let list = bad.join(", ");
    if bad
        .iter()
        .any(|k| k == "logging" || k.starts_with("logging."))
    {
        tr!(
            "Some preferences in {name} couldn't be read and use their defaults here: {list}. The file keeps them. Session logging settings are among them: check Settings → Logging.",
            name = name,
            list = list
        )
    } else {
        tr!(
            "Some preferences in {name} couldn't be read and use their defaults here: {list}. The file keeps them.",
            name = name,
            list = list
        )
    }
}

/// `<file>.<what>-<local time>`, with `-2`, `-3`… if that name is taken.
fn free_name(path: &std::path::Path, what: &str) -> PathBuf {
    let stem = format!(
        "{}.{what}-{}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        jiff::ZonedDateTime::now().strftime("%Y%m%d-%H%M%S")
    );
    let mut p = path.with_file_name(&stem);
    let mut n = 2;
    while std::fs::symlink_metadata(&p).is_ok() {
        p = path.with_file_name(format!("{stem}-{n}"));
        n += 1;
    }
    p
}

impl Settings {
    /// "Windows key, Alt+Tab" (issue #462), also from a file of a version that knew only on and off.
    pub fn system_keys(&self) -> RdpSystemKeys {
        self.rdp_system_keys.unwrap_or(if self.rdp_win_key {
            RdpSystemKeys::default()
        } else {
            RdpSystemKeys::Never
        })
    }

    /// F4 opens the user's own editor.
    pub fn opens_own_editor(&self) -> bool {
        let was = !self.files_edit_with.is_empty() || !self.files_edit_rules.is_empty();
        self.files_own_editor.unwrap_or(was)
    }
}

impl SettingsFile {
    /// Reads `path`. Returns the preferences and, when something went wrong, a notice for a lasting banner.
    pub fn open(path: PathBuf) -> (SettingsFile, Settings, Option<String>) {
        let mut f = SettingsFile {
            path,
            disk: myxterm_paths::store::Fingerprint::MISSING,
            disk_table: toml::Table::new(),
            base: toml::Table::new(),
            blocked: false,
        };
        let name = f.path.display().to_string();
        let bytes = match myxterm_paths::store::read(&f.path) {
            Ok(b) => b,
            Err(e) => {
                f.blocked = true;
                let s = Settings::default();
                return (
                    f,
                    s,
                    Some(tr!(
                        "Preferences couldn't be read ({name}: {e}). MyXterm started with defaults and won't save preferences in this run, so the file stays as it is. Session logging is off unless a session turns it on.",
                        name = name,
                        e = e
                    )),
                );
            }
        };
        f.disk = myxterm_paths::store::Fingerprint::of(bytes.as_deref());
        let bak = myxterm_paths::store::backup_path(&f.path);
        let Some(bytes) = bytes else {
            // Missing beside a backup (an interrupted save on a stick without atomic rename): the backup.
            if let Some((s, bad)) = f.load_backup(&bak) {
                let backup = bak.display().to_string();
                let list = bad.join(", ");
                let note = if bad.is_empty() {
                    tr!(
                        "{name} was missing; preferences were restored from {backup}. Check Settings, including session logging.",
                        name = name,
                        backup = backup
                    )
                } else {
                    tr!(
                        "{name} was missing; preferences were restored from {backup} ({list} unreadable there). Check Settings, including session logging.",
                        name = name,
                        backup = backup,
                        list = list
                    )
                };
                return (f, s, Some(note));
            }
            let s = Settings::default();
            f.base = to_table(&s);
            return (f, s, None);
        };
        match parse_table(&bytes) {
            Ok(t) => {
                let (s, bad) = lenient(&t);
                f.base = to_table(&s);
                f.disk_table = t;
                let notice = (!bad.is_empty()).then(|| unreadable_notice(&name, &bad));
                (f, s, notice)
            }
            Err(why) => {
                let aside = free_name(&f.path, "damaged");
                if let Err(e) = std::fs::rename(&f.path, &aside) {
                    f.blocked = true;
                    let s = Settings::default();
                    return (
                        f,
                        s,
                        Some(tr!(
                            "Preferences were damaged ({why}) and couldn't be set aside ({e}). MyXterm started with defaults and won't save preferences in this run: session logging is off unless a session turns it on.",
                            why = why,
                            e = e
                        )),
                    );
                }
                f.disk = myxterm_paths::store::Fingerprint::MISSING;
                if let Some((s, bad)) = f.load_backup(&bak) {
                    let kept = aside.display().to_string();
                    let backup = bak.display().to_string();
                    let list = bad.join(", ");
                    let note = if bad.is_empty() {
                        tr!(
                            "Preferences were damaged ({why}) and were kept as {kept}. The previous version ({backup}) was loaded instead: check Settings, including session logging.",
                            why = why,
                            kept = kept,
                            backup = backup
                        )
                    } else {
                        tr!(
                            "Preferences were damaged ({why}) and were kept as {kept}. The previous version ({backup}) was loaded instead ({list} unreadable there): check Settings, including session logging.",
                            why = why,
                            kept = kept,
                            backup = backup,
                            list = list
                        )
                    };
                    return (f, s, Some(note));
                }
                let s = Settings::default();
                f.base = to_table(&s);
                (
                    f,
                    s,
                    Some(tr!(
                        "Preferences were damaged ({why}) and were kept as {kept}. MyXterm started with default preferences: session logging is off until you turn it on again in Settings → Logging.",
                        why = why,
                        kept = aside.display()
                    )),
                )
            }
        }
    }

    /// The preferences in the backup, if it reads; the main file is treated as missing (its keys come from there).
    fn load_backup(&mut self, bak: &std::path::Path) -> Option<(Settings, Vec<String>)> {
        let t = parse_table(&std::fs::read(bak).ok()?).ok()?;
        let (s, bad) = lenient(&t);
        self.base = to_table(&s);
        self.disk_table = t;
        Some((s, bad))
    }

    /// Writes `s`: the keys changed here since the last read or write, on top of the file as it is now.
    pub fn save(&mut self, s: &Settings) -> std::io::Result<()> {
        if self.blocked {
            return Ok(()); // the lasting banner says why
        }
        let ours = toml::Table::try_from(s).map_err(std::io::Error::other)?;
        let path = self.path.clone();
        let mut written = None;
        let disk = myxterm_paths::store::save_checked(&self.path, self.disk, true, |on_disk| {
            use myxterm_paths::store::OnDisk;
            let table = match on_disk {
                // Keys this window didn't change keep the disk's value, including keys this build doesn't know.
                OnDisk::Unchanged => merge_tables(&self.base, &ours, &self.disk_table),
                OnDisk::Changed(Some(b)) => {
                    let theirs = parse_table(&b).map_err(|e| {
                        std::io::Error::other(tr!(
                            "{path} was changed by another program and can't be read ({e}); it was left as it is",
                            path = path.display(),
                            e = e
                        ))
                    })?;
                    merge_tables(&self.base, &ours, &theirs)
                }
                // The file went away meanwhile: all of this window's preferences (never only the changed keys, or
                // logging would read as off next time), plus the keys this build doesn't know.
                OnDisk::Changed(None) => {
                    let mut t = ours.clone();
                    for (k, v) in &self.disk_table {
                        t.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                    t
                }
            };
            let text = toml::to_string_pretty(&table).map_err(std::io::Error::other)?;
            written = Some(table);
            Ok::<_, std::io::Error>(format!("{HEADER}{text}").into_bytes())
        })?;
        self.disk = disk;
        self.disk_table = written.unwrap_or_default();
        self.base = ours;
        Ok(())
    }
}

static FILE: std::sync::Mutex<Option<SettingsFile>> = std::sync::Mutex::new(None);

/// Loads the preferences at start-up (once). The notice, if any, goes into a banner that stays until dismissed.
pub fn load() -> (Settings, Option<String>) {
    let Some(p) = path() else {
        return (Settings::default(), None);
    };
    let (f, s, notice) = SettingsFile::open(p);
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
    (s, notice)
}

/// The theme saved on disk (read only, for "follow system" re-checks). Defaults on any problem.
pub fn saved_theme() -> ThemeChoice {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| t.parse::<toml::Table>().ok())
        .map(|t| lenient(&t).0.theme)
        .unwrap_or_default()
}

/// The interface size saved on disk, as a step (read only, before the first window: the platform is built with it).
/// 100 % on any problem.
pub fn saved_ui_scale() -> u16 {
    let saved = path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| t.parse::<toml::Table>().ok())
        .map_or(default_ui_scale(), |t| lenient(&t).0.ui_scale);
    myxterm_ui_scale::step_of(saved)
}

/// The language chosen in Settings, as saved on disk (read once, before the first window). Empty (follow the system)
/// on any problem.
pub fn saved_ui_language() -> String {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| t.parse::<toml::Table>().ok())
        .map(|t| lenient(&t).0.ui_language)
        .unwrap_or_default()
}

/// "Also send a system notification" as saved on disk: Windows wants the app's name before the first window. Off on any
/// problem.
pub fn saved_alert_notify() -> bool {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| t.parse::<toml::Table>().ok())
        .is_some_and(|t| lenient(&t).0.alert_notify)
}

/// "Slim title bar" as saved on disk: read before the first window. Off on any problem.
pub fn saved_own_title_bar() -> bool {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| t.parse::<toml::Table>().ok())
        .is_some_and(|t| lenient(&t).0.own_title_bar)
}

/// Writes `settings.toml` (see the module notes). A read-only portable folder saves nothing (the startup banner says so).
pub fn save(s: &Settings) -> std::io::Result<()> {
    if myxterm_paths::ensure_writable().is_err() {
        return Ok(());
    }
    let mut g = FILE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        let Some(p) = path() else { return Ok(()) };
        *g = Some(SettingsFile::open(p).0);
    }
    g.as_mut().map_or(Ok(()), |f| f.save(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_choice_round_trips_and_defaults_to_system() {
        let s: Settings = toml::from_str("").expect("empty");
        assert_eq!(s.theme, ThemeChoice::System);
        let s: Settings = toml::from_str("theme = \"high-contrast\"").expect("hc");
        assert_eq!(s.theme, ThemeChoice::HighContrast);
        let back = toml::to_string(&s).expect("ser");
        assert!(back.contains("high-contrast"));
    }

    /// Issue #462: a file of a version with only on and off keeps its answer, and such a version can read ours.
    #[test]
    fn the_system_s_keys_keep_an_earlier_answer() {
        use RdpSystemKeys::*;
        let default = if cfg!(target_os = "linux") {
            FullScreen
        } else {
            Always
        };
        for (file, is) in [
            ("", default),
            ("rdp_win_key = true", default),
            ("rdp_win_key = false", Never),
            (
                "rdp_win_key = true\nrdp_system_keys = \"full-screen\"",
                FullScreen,
            ),
            ("rdp_win_key = false\nrdp_system_keys = \"always\"", Always),
        ] {
            let s: Settings = toml::from_str(file).expect("settings");
            assert_eq!(s.system_keys(), is, "{file}");
        }
        let back = toml::to_string(&Settings::default()).expect("write");
        assert!(!back.contains("rdp_system_keys"), "{back}");
        assert_eq!(
            RdpSystemKeys::ALL.map(|k| (k.takes(false), k.takes(true))),
            [(true, true), (false, true), (false, false)]
        );
    }

    /// VNC opens in the built-in tab by default, like RDP; a file without the key reads as built-in, and the system
    /// app choice round-trips.
    #[test]
    fn vnc_client_defaults_to_built_in_and_round_trips() {
        assert_eq!(Settings::default().vnc_client, VncClient::Builtin);
        let back = toml::to_string(&Settings::default()).expect("write");
        assert!(
            !back.contains("vnc_client"),
            "the default is not written: {back}"
        );
        let s: Settings = toml::from_str("").expect("empty");
        assert_eq!(s.vnc_client, VncClient::Builtin);
        let s: Settings = toml::from_str("vnc_client = \"system\"").expect("system");
        assert_eq!(s.vnc_client, VncClient::System);
        let back = toml::to_string(&s).expect("write");
        assert!(back.contains("vnc_client = \"system\""), "{back}");
    }

    #[test]
    fn rdp_client_defaults_to_built_in_and_round_trips() {
        assert_eq!(Settings::default().rdp_client, RdpClient::Builtin);
        let s: Settings = toml::from_str("rdp_in_tab = false").expect("old file");
        assert_eq!(s.rdp_client, RdpClient::Builtin);
        let s: Settings = toml::from_str("rdp_client = \"system\"").expect("system");
        assert_eq!(s.rdp_client, RdpClient::System);
        let back = toml::to_string(&s).expect("ser");
        assert!(back.contains("rdp_client = \"system\""), "{back}");
        assert!(!back.contains("rdp_in_tab"));
    }

    /// Issue #330: the environment tint is off and absent until set, round-trips, and a word this build doesn't know
    /// is dropped alone (the rest of the file still reads).
    #[test]
    fn env_tint_is_off_by_default_and_round_trips() {
        use crate::env_tint::TintScope;
        assert_eq!(Settings::default().terminal_env_tint, TintScope::Off);
        let text = toml::to_string(&Settings::default()).expect("ser");
        assert!(!text.contains("terminal_env_tint"), "{text}");
        for scope in [TintScope::Production, TintScope::All] {
            let s = Settings {
                terminal_env_tint: scope,
                ..Settings::default()
            };
            let text = toml::to_string(&s).expect("ser");
            let back: Settings = toml::from_str(&text).expect("de");
            assert_eq!(back.terminal_env_tint, scope);
        }
        let (read, bad) = lenient(
            &toml::from_str("terminal_env_tint = \"rainbow\"\nterminal_font_size = 14")
                .expect("toml"),
        );
        assert_eq!(read.terminal_env_tint, TintScope::Off);
        assert_eq!(read.terminal_font_size, 14);
        assert_eq!(bad, ["terminal_env_tint"]);
    }

    /// Issue #238: custom colours are absent until set, and round-trip as `#RRGGBB` words.
    #[test]
    fn custom_terminal_colours_round_trip() {
        assert!(Settings::default().terminal_colors.is_empty());
        let text = toml::to_string(&Settings::default()).expect("ser");
        assert!(!text.contains("terminal_colors"), "{text}");
        let s: Settings =
            toml::from_str("terminal_colors = [\"#000000\", \"#BB0000\"]").expect("de");
        assert_eq!(s.terminal_colors, ["#000000", "#BB0000"]);
        let back: Settings = toml::from_str(&toml::to_string(&s).expect("ser")).expect("de");
        assert_eq!(back.terminal_colors, s.terminal_colors);
    }

    /// Issue #201: Ctrl+PgUp / Ctrl+PgDn switch tabs unless turned off; an older file keeps them on.
    #[test]
    fn ctrl_page_tab_keys_are_on_by_default_and_round_trip() {
        assert!(Settings::default().ctrl_page_switches_tabs);
        let s: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(s.ctrl_page_switches_tabs);
        let s: Settings = toml::from_str("ctrl_page_switches_tabs = false").expect("off");
        assert!(!s.ctrl_page_switches_tabs);
        let back: Settings = toml::from_str(&toml::to_string(&s).expect("ser")).expect("de");
        assert!(!back.ctrl_page_switches_tabs);
    }

    /// Issue #463: Alt reaches the program on Windows and Linux unless someone turned it off, and an older file without
    /// the keys gets the new defaults.
    #[test]
    fn alt_is_meta_off_macos_and_a_saved_choice_stays() {
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        let want = if crate::platform::IS_MAC {
            OptionAsMeta::Off
        } else {
            OptionAsMeta::Both
        };
        assert_eq!(old.option_as_meta, want);
        assert_eq!(Settings::default().option_as_meta, want);
        assert!(old.alt_digits_switch_tabs && Settings::default().alt_digits_switch_tabs);
        let s: Settings =
            toml::from_str("option_as_meta = \"off\"\nalt_digits_switch_tabs = false")
                .expect("off");
        let back: Settings = toml::from_str(&toml::to_string(&s).expect("ser")).expect("de");
        assert_eq!(back.option_as_meta, OptionAsMeta::Off);
        assert!(!back.alt_digits_switch_tabs);
    }

    /// Discussion #464: a tab closes with its session only if the user wants that; an older file keeps it open.
    #[test]
    fn a_tab_stays_when_its_session_ends_by_default_and_round_trips() {
        assert!(!Settings::default().close_tab_on_exit);
        let s: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(!s.close_tab_on_exit);
        let s: Settings = toml::from_str("close_tab_on_exit = true").expect("on");
        let back: Settings = toml::from_str(&toml::to_string(&s).expect("ser")).expect("de");
        assert!(back.close_tab_on_exit);
    }

    /// Issue #227: closing a live session asks unless turned off; an older file keeps asking.
    #[test]
    fn closing_live_sessions_asks_by_default_and_round_trips() {
        assert!(Settings::default().confirm_close_live);
        let s: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(s.confirm_close_live);
        let s: Settings = toml::from_str("confirm_close_live = false").expect("off");
        assert!(!s.confirm_close_live);
        let back: Settings = toml::from_str(&toml::to_string(&s).expect("ser")).expect("de");
        assert!(!back.confirm_close_live);
    }

    /// Discussion #90: copy on select and mouse paste are opt-in on every OS and round-trip.
    #[test]
    fn ctrl_c_copies_and_ctrl_v_pastes_are_off_by_default_and_round_trip() {
        let d = Settings::default();
        assert!(!d.ctrl_c_copies && !d.ctrl_v_pastes);
        let s: Settings = toml::from_str("").expect("empty");
        assert!(!s.ctrl_c_copies && !s.ctrl_v_pastes);
        let s: Settings = toml::from_str("ctrl_c_copies = true\nctrl_v_pastes = true").expect("on");
        assert!(s.ctrl_c_copies && s.ctrl_v_pastes);
        let back = toml::to_string(&s).expect("serialize");
        assert!(back.contains("ctrl_c_copies = true"), "{back}");
        let again: Settings = toml::from_str(&back).expect("parse");
        assert!(again.ctrl_c_copies && again.ctrl_v_pastes);
    }

    /// Issue #347: the interface size is 100 % unless chosen, not written then, round-trips, and a value that is not
    /// a percent falls back alone.
    #[test]
    fn ui_scale_is_100_by_default_and_round_trips() {
        let d = Settings::default();
        assert_eq!(d.ui_scale, 100);
        assert!(!toml::to_string(&d).expect("write").contains("ui_scale"));
        let s: Settings = toml::from_str("ui_scale = 150").expect("150");
        assert_eq!(s.ui_scale, 150);
        assert!(
            toml::to_string(&s)
                .expect("write")
                .contains("ui_scale = 150")
        );
        // A hand-edited number is kept as written and used as the nearest step.
        let s: Settings = toml::from_str("ui_scale = 130").expect("130");
        assert_eq!(myxterm_ui_scale::step_of(s.ui_scale), 125);
        for bad in ["ui_scale = -5", "ui_scale = \"big\"", "ui_scale = 70000"] {
            let table: toml::Table =
                toml::from_str(&format!("{bad}\ntheme = \"light\"")).expect(bad);
            let (read, keys) = lenient(&table);
            assert_eq!(read.ui_scale, 100, "{bad}");
            assert_eq!(read.theme, ThemeChoice::Light);
            assert_eq!(keys, vec!["ui_scale".to_string()], "{bad}");
        }
    }

    /// Issue #358: tabs are Normal width unless chosen, the choice round-trips, and an unknown value falls back alone.
    #[test]
    fn tab_width_is_normal_by_default_and_round_trips() {
        let d = Settings::default();
        assert_eq!(d.tab_width, TabWidth::Normal);
        assert!(!toml::to_string(&d).expect("write").contains("tab_width"));
        for (text, want) in [("compact", TabWidth::Compact), ("wide", TabWidth::Wide)] {
            let s: Settings = toml::from_str(&format!("tab_width = \"{text}\"")).expect(text);
            assert_eq!(s.tab_width, want);
            let back = toml::to_string(&s).expect("write");
            assert!(back.contains(&format!("tab_width = \"{text}\"")), "{back}");
        }
        let table: toml::Table =
            toml::from_str("tab_width = \"huge\"\ntheme = \"light\"").expect("t");
        let (read, bad) = lenient(&table);
        assert_eq!(read.tab_width, TabWidth::Normal);
        assert_eq!(bad, vec!["tab_width".to_string()]);
    }

    /// Issue #362: the VNC viewer program is empty by default, not written while empty, and round-trips.
    #[test]
    fn the_vnc_viewer_program_is_unset_by_default_and_round_trips() {
        let d = Settings::default();
        assert!(d.vnc_viewer.is_empty());
        assert!(!toml::to_string(&d).expect("write").contains("vnc_viewer"));
        let s: Settings = toml::from_str("vnc_viewer = 'C:\\Tools\\vncviewer.exe'").expect("read");
        assert_eq!(s.vnc_viewer, "C:\\Tools\\vncviewer.exe");
        let back = toml::to_string(&s).expect("write");
        assert!(back.contains("vnc_viewer"), "{back}");
    }

    /// Issue #356: "+" opens a local terminal by default, and nothing about it is written until it is changed.
    #[test]
    fn the_plus_button_opens_a_local_terminal_by_default_and_round_trips() {
        let d = Settings::default();
        // MAS-001: the host picker where there is no local terminal, also with a file that doesn't name it.
        let first = if crate::edition::STORE {
            PlusOpens::Connect
        } else {
            PlusOpens::Local
        };
        assert_eq!((d.plus_opens, d.plus_session.as_deref()), (first, None));
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert_eq!(old.plus_opens, first);
        let written = toml::to_string(&d).expect("write");
        assert!(!written.contains("plus_"), "{written}");
        let s: Settings =
            toml::from_str("plus_opens = \"saved\"\nplus_session = \"s-1\"").expect("saved");
        assert_eq!(
            (s.plus_opens, s.plus_session.as_deref()),
            (PlusOpens::Saved, Some("s-1"))
        );
        let back = toml::to_string(&s).expect("write");
        assert!(back.contains("plus_opens = \"saved\""), "{back}");
        for (text, want) in [
            ("new-session", PlusOpens::NewSession),
            ("connect", PlusOpens::Connect),
            ("menu", PlusOpens::Menu),
            ("local", PlusOpens::Local),
        ] {
            let s: Settings = toml::from_str(&format!("plus_opens = \"{text}\"")).expect(text);
            assert_eq!(s.plus_opens, want);
        }
        // A value from a newer build drops only that key.
        let table: toml::Table =
            toml::from_str("plus_opens = \"tomorrow\"\ntheme = \"light\"").expect("t");
        let (read, bad) = lenient(&table);
        assert_eq!(read.plus_opens, PlusOpens::default());
        assert_eq!(bad, vec!["plus_opens".to_string()]);
    }

    #[test]
    fn command_suggestions_are_off_by_default_and_round_trip() {
        let d = Settings::default();
        assert_eq!(d.command_suggestions, CommandSuggestions::Off);
        assert!(
            !toml::to_string(&d)
                .expect("write")
                .contains("command_suggestions")
        );
        let s: Settings = toml::from_str("command_suggestions = \"while-typing\"").expect("typing");
        assert_eq!(s.command_suggestions, CommandSuggestions::WhileTyping);
        assert!(
            toml::to_string(&s)
                .expect("write")
                .contains("\"while-typing\"")
        );
        assert_eq!(
            CommandSuggestions::ALL.map(CommandSuggestions::mode),
            [
                myxterm_suggest::Mode::Off,
                myxterm_suggest::Mode::Key,
                myxterm_suggest::Mode::Typing
            ]
        );
    }

    #[test]
    fn copy_on_select_and_mouse_paste_are_off_by_default_and_round_trip() {
        let d = Settings::default();
        assert!(!d.copy_on_select);
        assert_eq!(d.mouse_paste, MousePaste::Off);
        assert!(
            !d.prod_right_paste,
            "issue #467: off unless the user turns it on"
        );
        let s: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(!s.copy_on_select && s.mouse_paste == MousePaste::Off);
        let s: Settings =
            toml::from_str("copy_on_select = true\nmouse_paste = \"right-click\"").expect("on");
        assert!(s.copy_on_select);
        assert_eq!(s.mouse_paste, MousePaste::RightClick);
        let back = toml::to_string(&s).expect("ser");
        assert!(back.contains("mouse_paste = \"right-click\""), "{back}");
        // Which button pastes.
        assert!(!MousePaste::Off.pastes_on(true) && !MousePaste::Off.pastes_on(false));
        assert!(MousePaste::RightClick.pastes_on(true) && !MousePaste::RightClick.pastes_on(false));
        assert!(
            !MousePaste::MiddleClick.pastes_on(true) && MousePaste::MiddleClick.pastes_on(false)
        );
        assert!(MousePaste::Both.pastes_on(true) && MousePaste::Both.pastes_on(false));
        // Issue #344: right click copies a selection, else pastes; the middle button does nothing.
        assert!(MousePaste::RightCopyPaste.pastes_on(true));
        assert!(!MousePaste::RightCopyPaste.pastes_on(false));
        assert!(MousePaste::RightCopyPaste.right_copies());
        for other in [
            MousePaste::Off,
            MousePaste::RightClick,
            MousePaste::MiddleClick,
            MousePaste::Both,
        ] {
            assert!(!other.right_copies(), "{other:?}");
        }
        let s: Settings =
            toml::from_str("mouse_paste = \"right-copy-paste\"").expect("copy or paste");
        assert_eq!(s.mouse_paste, MousePaste::RightCopyPaste);
        let back = toml::to_string(&s).expect("serialize");
        assert!(
            back.contains("mouse_paste = \"right-copy-paste\""),
            "{back}"
        );
    }

    /// TERM-126: font, size and scheme default to the bundled font, 13 and Automatic, are written only when changed,
    /// and round-trip; a scheme name this build doesn't know drops only that key (lenient read), keeping the rest.
    #[test]
    fn terminal_look_defaults_round_trip_and_unknown_schemes_fall_back() {
        let d = Settings::default();
        assert_eq!(d.terminal_font, None);
        assert_eq!(d.terminal_font_size, 13);
        assert_eq!(d.terminal_scheme, TerminalScheme::Auto);
        let text = toml::to_string(&d).expect("write");
        assert!(!text.contains("terminal_"), "{text}");
        let s = Settings {
            terminal_font: Some("Cascadia Mono".into()),
            terminal_font_size: 15,
            terminal_scheme: TerminalScheme::NightHc,
            ..Settings::default()
        };
        let text = toml::to_string(&s).expect("write");
        assert!(text.contains("terminal_scheme = \"night-hc\""), "{text}");
        let back: Settings = toml::from_str(&text).expect("read");
        assert_eq!(back, s);
        for t in TerminalScheme::ALL {
            match t.fixed() {
                None => assert_eq!(t, TerminalScheme::Auto),
                Some(scheme) => {
                    let text = toml::to_string(&Settings {
                        terminal_scheme: t,
                        ..Settings::default()
                    })
                    .expect("write");
                    assert!(text.contains(scheme.id()), "{text}");
                }
            }
        }
        let table: toml::Table =
            toml::from_str("terminal_scheme = \"neon\"\nterminal_font_size = 14").expect("toml");
        let (read, bad) = lenient(&table);
        assert_eq!(read.terminal_scheme, TerminalScheme::Auto);
        assert_eq!(read.terminal_font_size, 14);
        assert_eq!(bad, ["terminal_scheme"]);
    }

    #[test]
    fn recent_sessions_are_newest_first_unique_and_capped() {
        let mut r = Vec::new();
        for id in ["a", "b", "c", "a", "d", "e", "f", "g", "h", "i", "j"] {
            push_recent(&mut r, id);
        }
        assert_eq!(r, ["j", "i", "h", "g", "f", "e", "d", "a", "c", "b"]);
        for i in 0..20 {
            push_recent(&mut r, &i.to_string());
        }
        assert_eq!((r.len(), r[0].as_str()), (RECENT_MAX, "19"));
        let mut s: Settings = toml::from_str("").expect("empty");
        assert!(s.recent.is_empty());
        // Discussion #464: eight on the Hosts page by default, written only when changed.
        assert_eq!(s.home_recent, 8);
        assert!(!toml::to_string(&s).expect("write").contains("home_recent"));
        s.home_recent = 0;
        let back: Settings = toml::from_str(&toml::to_string(&s).expect("write")).expect("read");
        assert_eq!(back.home_recent, 0);
    }

    #[test]
    fn command_bar_is_pinned_with_labels_by_default_and_round_trips() {
        let s: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(
            s.command_bar_pinned && s.command_bar_labels,
            "files from before the bar keep it visible"
        );
        assert_eq!(Settings::default(), toml::from_str("").expect("empty"));
        let off = Settings {
            command_bar_pinned: false,
            command_bar_labels: false,
            ..Settings::default()
        };
        let back: Settings = toml::from_str(&toml::to_string(&off).expect("ser")).expect("de");
        assert_eq!(back, off);
    }

    #[test]
    fn collapsed_folders_are_absent_until_used_and_round_trip() {
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert_eq!(old.collapsed_folders, None);
        assert!(!toml::to_string(&old).expect("ser").contains("collapsed"));
        let s = Settings {
            collapsed_folders: Some(vec![
                vec!["DC-East".into()],
                vec!["DC-East".into(), "Firewalls".into()],
            ]),
            ..Settings::default()
        };
        let back: Settings = toml::from_str(&toml::to_string(&s).expect("ser")).expect("de");
        assert_eq!(back, s);
    }

    #[test]
    fn files_auto_open_is_on_by_default_and_round_trips() {
        let old: Settings =
            toml::from_str("theme = \"dark\"\ncommand_bar_pinned = false").expect("old file");
        assert!(
            old.files_auto_open,
            "files from before the setting open Files automatically"
        );
        assert!(Settings::default().files_auto_open);
        let off = Settings {
            files_auto_open: false,
            ..Settings::default()
        };
        let text = toml::to_string(&off).expect("ser");
        assert!(text.contains("files_auto_open = false"), "{text}");
        let back: Settings = toml::from_str(&text).expect("de");
        assert_eq!(back, off);
    }

    #[test]
    fn drafts_are_off_until_somebody_chose() {
        use crate::drafts::Keep;
        let old: Settings = toml::from_str("").expect("parse");
        assert_eq!(old.editor_drafts, Keep::Never);
        assert!(!toml::to_string(&old).expect("write").contains("drafts"));
        for keep in [Keep::NotProd, Keep::Always] {
            let set = Settings {
                editor_drafts: keep,
                ..Settings::default()
            };
            let text = toml::to_string(&set).expect("write");
            let back: Settings = toml::from_str(&text).expect("read");
            assert_eq!(back.editor_drafts, keep, "{text}");
        }
    }

    #[test]
    fn whoever_set_an_editor_keeps_it_for_f4() {
        let old: Settings = toml::from_str("").expect("parse");
        assert!(!old.opens_own_editor());
        let set: Settings = toml::from_str("files_edit_with = \"code\"").expect("parse");
        assert!(set.opens_own_editor());
        let tab = Settings {
            files_own_editor: Some(false),
            ..set
        };
        let text = toml::to_string(&tab).expect("write");
        let back: Settings = toml::from_str(&text).expect("read");
        assert!(!back.opens_own_editor());
    }

    #[test]
    fn one_stream_is_on_by_default_and_round_trips() {
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(old.files_one_stream && Settings::default().files_one_stream);
        let off = Settings {
            files_one_stream: false,
            ..Settings::default()
        };
        let text = toml::to_string(&off).expect("ser");
        let back: Settings = toml::from_str(&text).expect("de");
        assert_eq!(back, off);
    }

    /// Issue #212 items 4 and 5: the Hosts view and "Files closed by hand" are saved; files from before them load
    /// with nothing picked and the dock following the automatic rule.
    #[test]
    fn hosts_view_and_files_dock_choice_round_trip() {
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert_eq!(old.home_list, None);
        assert!(!old.files_dock_hidden);
        let text = toml::to_string(&Settings::default()).expect("ser");
        assert!(
            !text.contains("home_list"),
            "unset stays out of the file: {text}"
        );
        for home_list in [Some(true), Some(false)] {
            let s = Settings {
                home_list,
                files_dock_hidden: true,
                ..Settings::default()
            };
            let back: Settings = toml::from_str(&toml::to_string(&s).expect("ser")).expect("de");
            assert_eq!(back, s);
        }
    }

    /// Issue #212 item 6: a hidden sidebar is saved; files from before it open with the sidebar shown.
    #[test]
    fn a_hidden_sidebar_round_trips() {
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(!old.sidebar_hidden);
        assert!(!Settings::default().sidebar_hidden);
        let s = Settings {
            sidebar_hidden: true,
            ..Settings::default()
        };
        let back: Settings = toml::from_str(&toml::to_string(&s).expect("ser")).expect("de");
        assert!(back.sidebar_hidden);
    }

    #[test]
    fn logging_is_off_by_default_and_round_trips() {
        let old: Settings = toml::from_str("theme = \"dark\"").expect("old file");
        assert!(
            !old.logging.enabled,
            "files from before logging never start logging"
        );
        assert_eq!(old.logging, LogSettings::default());
        assert_eq!(old.logging.template, myxterm_sessionlog::DEFAULT_TEMPLATE);
        let on = Settings {
            logging: LogSettings {
                enabled: true,
                folder: "~/MyXterm logs".into(),
                template: "{host}_{date}.log".into(),
                format: LogFormat::Raw,
                timestamps: LogStamps::Utc,
                rotate_mb: 100,
                lock_input: true,
                if_exists: myxterm_sessions::LogIfExists::Append,
                header: true,
                ..LogSettings::default()
            },
            ..Settings::default()
        };
        let text = toml::to_string(&on).expect("ser");
        assert!(text.contains("[logging]"), "{text}");
        let back: Settings = toml::from_str(&text).expect("de");
        assert_eq!(back, on);
        // A partial table keeps the defaults for the rest.
        let partial: Settings = toml::from_str("[logging]\nenabled = true").expect("partial");
        assert!(partial.logging.enabled);
        assert_eq!(
            partial.logging.template,
            myxterm_sessionlog::DEFAULT_TEMPLATE
        );
    }

    #[test]
    fn the_log_folder_is_a_full_path_and_the_config_follows_the_settings() {
        let mut l = LogSettings {
            folder: "relative/logs".into(),
            ..LogSettings::default()
        };
        assert!(l.root().is_err());
        if crate::platform::home_dir().is_some() {
            l.folder = "~/logs".into();
            assert!(l.root().expect("home").ends_with("logs"));
        }
        let abs = std::env::temp_dir().join("myxterm-logs");
        l.folder = abs.to_string_lossy().into_owned();
        assert_eq!(l.root().expect("abs"), abs);
        let lock = myxterm_terminal::InputLock::default();
        let c = l.config(Some(lock.clone())).expect("config");
        assert!(c.input_lock.is_none(), "lock only when asked for");
        assert_eq!(c.rotate_bytes, None);
        l.lock_input = true;
        l.rotate_mb = 10;
        l.format = LogFormat::Raw;
        let c = l.config(Some(lock)).expect("config");
        assert!(c.input_lock.is_some());
        assert_eq!(c.rotate_bytes, Some(10_000_000));
        assert_eq!(c.format, myxterm_sessionlog::Format::Raw);
        l.template = "{nope}".into();
        assert!(
            l.config(None)
                .expect_err("bad template")
                .contains("template")
        );
    }

    /// Plain logs are framed by a header and a footer line in every "if the file exists" mode, not only when
    /// appending (QA S9.01: a "New file with a number" log had neither). Files saved by earlier versions stored the
    /// old default (`header = false`, never shown as a choice anyone made) under the old key; that value is not
    /// carried over. A choice saved under the new key is kept.
    #[test]
    fn plain_logs_have_header_and_footer_lines_in_every_mode() {
        let abs = std::env::temp_dir().join("myxterm-logs");
        for if_exists in [
            myxterm_sessions::LogIfExists::New,
            myxterm_sessions::LogIfExists::Append,
        ] {
            let l = LogSettings {
                folder: abs.to_string_lossy().into_owned(),
                if_exists,
                ..LogSettings::default()
            };
            assert!(
                l.config(None).expect("config").writes_header(),
                "{if_exists:?}"
            );
        }
        let old: Settings =
            toml::from_str("[logging]\nenabled = true\nheader = false").expect("old file");
        assert!(old.logging.header, "the old default is not carried over");
        let off = Settings {
            logging: LogSettings {
                header: false,
                ..LogSettings::default()
            },
            ..Settings::default()
        };
        let text = toml::to_string(&off).expect("ser");
        let back: Settings = toml::from_str(&text).expect("de");
        assert!(!back.logging.header, "a choice made now is kept: {text}");
        // Raw logs stay byte-identical: no header there.
        let raw = LogSettings {
            folder: abs.to_string_lossy().into_owned(),
            format: LogFormat::Raw,
            ..LogSettings::default()
        };
        assert!(!raw.config(None).expect("config").writes_header());
    }

    /// A saved session's relative folder lands inside the log folder and can't climb out; the home folder itself is
    /// refused (SESSION_LOGGING_R1 M1).
    #[test]
    fn a_session_folder_stays_inside_the_log_folder() {
        let abs = std::env::temp_dir().join("myxterm-logs");
        let mut l = LogSettings {
            folder: abs.to_string_lossy().into_owned(),
            sub_folder: Some("../../DC-East/./Core/..".into()),
            ..LogSettings::default()
        };
        assert_eq!(l.root().expect("root"), abs.join("DC-East").join("Core"));
        if let Some(h) = crate::platform::home_dir() {
            l.folder = h.to_string_lossy().into_owned();
            l.sub_folder = None;
            assert!(l.root().is_err(), "the home folder itself");
            l.sub_folder = Some("logs".into());
            assert_eq!(l.root().expect("inside home"), h.join("logs"));
        }
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "myxterm-settings-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("mkdir");
        d
    }

    /// F-SEC-2: a damaged file is kept aside, never overwritten; the notice names logging; defaults are used.
    #[test]
    fn a_damaged_file_is_kept_and_reported_never_overwritten() {
        let d = dir("damaged");
        let p = d.join("settings.toml");
        let damaged = "theme = \"dark\"\n[logging\nenabled = true\n";
        std::fs::write(&p, damaged).expect("write");
        let (mut f, s, notice) = SettingsFile::open(p.clone());
        assert_eq!(s, Settings::default());
        let notice = notice.expect("a banner");
        assert!(
            notice.contains("damaged") && notice.contains("logging"),
            "{notice}"
        );
        let kept: Vec<_> = std::fs::read_dir(&d)
            .expect("ls")
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("settings.toml.damaged-")
            })
            .collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(
            std::fs::read_to_string(kept[0].path()).expect("read"),
            damaged
        );
        assert!(
            notice.contains(&kept[0].path().display().to_string()),
            "{notice}"
        );
        // Saving afterwards writes a fresh file and leaves the damaged copy alone.
        f.save(&s).expect("save");
        assert!(p.exists());
        assert_eq!(
            std::fs::read_to_string(kept[0].path()).expect("read"),
            damaged
        );
    }

    /// Group B R1 M1: a damaged file with a good backup loads the backup (logging stays on), still keeping the damaged
    /// copy; a missing file beside a backup loads the backup too. Group B R1 H2: a file that went away meanwhile is
    /// rewritten whole, never only the changed keys.
    #[test]
    fn the_backup_is_used_before_defaults_and_logging_survives() {
        let d = dir("backup");
        let p = d.join("settings.toml");
        let (mut f, mut s, _) = SettingsFile::open(p.clone());
        s.logging.enabled = true;
        f.save(&s).expect("first");
        s.theme = ThemeChoice::Dark;
        f.save(&s).expect("second: the first is now the backup");
        std::fs::write(&p, "not = [toml").expect("damage");
        let (_, loaded, notice) = SettingsFile::open(p.clone());
        let notice = notice.expect("notice");
        assert!(
            notice.contains("settings.toml.bak") && notice.contains("logging"),
            "{notice}"
        );
        assert!(loaded.logging.enabled, "the backup's logging setting");
        // Missing main file beside the backup.
        let (mut g, mut s2, notice) = SettingsFile::open(p.clone());
        assert!(notice.expect("notice").contains("missing"));
        assert!(s2.logging.enabled);
        // The file disappears while running; the next save writes everything, logging included.
        g.save(&s2).expect("save");
        std::fs::remove_file(&p).expect("rm");
        s2.highlight_rich = true;
        g.save(&s2).expect("save after the file went away");
        let (_, again, _) = SettingsFile::open(p);
        assert!(again.logging.enabled && again.highlight_rich);
    }

    /// A value this build can't read (a newer MyXterm's theme) costs that key only, never logging; the file keeps it.
    #[test]
    fn an_unreadable_value_costs_only_that_key() {
        let d = dir("lenient");
        let p = d.join("settings.toml");
        std::fs::write(
            &p,
            "theme = \"solarized\"\nfuture-key = 3\n[logging]\nenabled = true\nformat = \"xml\"\nrotate_mb = 10\n",
        )
        .expect("write");
        let (mut f, mut s, notice) = SettingsFile::open(p.clone());
        let notice = notice.expect("a notice");
        assert!(
            notice.contains("theme") && notice.contains("logging.format"),
            "{notice}"
        );
        assert!(s.logging.enabled, "logging stays on");
        assert_eq!(s.logging.rotate_mb, 10);
        assert_eq!(s.theme, ThemeChoice::System);
        s.files_auto_open = false;
        f.save(&s).expect("save");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(
            text.contains("solarized") && text.contains("future-key") && text.contains("xml"),
            "{text}"
        );
        assert!(text.contains("files_auto_open = false"), "{text}");
    }

    /// F-SEC-1: two windows changing different preferences keep both; the same one: the last change wins.
    #[test]
    fn two_windows_keep_each_others_changes() {
        let d = dir("two-windows");
        let p = d.join("settings.toml");
        let (mut a, mut sa, _) = SettingsFile::open(p.clone());
        a.save(&sa).expect("first save");
        let (mut b, mut sb, _) = SettingsFile::open(p.clone());
        sa.logging.enabled = true;
        sa.logging.rotate_mb = 100;
        a.save(&sa).expect("a turns logging on");
        sb.theme = ThemeChoice::Dark;
        b.save(&sb).expect("b changes the theme");
        let (_, disk, notice) = SettingsFile::open(p.clone());
        assert!(notice.is_none());
        assert!(disk.logging.enabled, "b's save turned a's logging off");
        assert_eq!(disk.logging.rotate_mb, 100);
        assert_eq!(disk.theme, ThemeChoice::Dark);
        // b changes another logging key: a's keys in the same table stay.
        sb.logging.lock_input = true;
        b.save(&sb).expect("b");
        let (_, disk, _) = SettingsFile::open(p);
        assert!(disk.logging.enabled && disk.logging.lock_input);
        assert_eq!(disk.logging.rotate_mb, 100);
    }

    /// A button that no longer presses Enter stays so, whatever another window ticked meanwhile.
    #[test]
    fn a_tick_for_enter_that_was_taken_away_does_not_come_back() {
        let p = dir("enter").join("settings.toml");
        let (mut a, mut sa, _) = SettingsFile::open(p.clone());
        sa.snippet_enter.insert("x".into(), "1".into());
        a.save(&sa).expect("ticked");
        let (mut b, mut sb, _) = SettingsFile::open(p.clone());
        sb.snippet_enter.insert("y".into(), "2".into());
        b.save(&sb).expect("another one, there");
        sa.snippet_enter.clear();
        a.save(&sa).expect("none, here");
        sb.snippet_enter.insert("z".into(), "3".into());
        b.save(&sb).expect("one more");
        let (_, disk, notice) = SettingsFile::open(p);
        assert!(notice.is_none());
        assert_eq!(
            disk.snippet_enter.into_keys().collect::<Vec<_>>(),
            ["y", "z"]
        );
    }

    #[test]
    fn ai_agents_are_off_by_default_and_the_switch_round_trips() {
        let d = Settings::default();
        assert!(!d.agents_enabled);
        assert!(!toml::to_string(&d).expect("ser").contains("agents_enabled"));
        let s: Settings = toml::from_str("agents_enabled = true").expect("on");
        assert!(s.agents_enabled);
    }
}
