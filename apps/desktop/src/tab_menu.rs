//! The tab context menu and the tab-strip menu (TAB_MENU_R1): which rows a tab gets, in which order, with which
//! access key and shortcut, and the index logic behind "Close other tabs" / "Close tabs to the right". Pure, so the
//! applicability rules are tested without a window.
//!
//! Rules (review R1): a row the tab's *kind* can't do is hidden; a row only the current *state* blocks is greyed with
//! the reason. Pane-scoped commands (split down, multi-input, logging) stay in the Pane menu and the strip. At most
//! 12 rows: a tab whose rows would pass that folds its two Copy rows into a "Copy ›" section. Shortcuts show only on
//! the active tab's menu (on a background tab they would act on another tab).

use myxterm_l10n::tr;

/// What kind of tab the menu is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabKind {
    /// A terminal tab whose panes are all local shells.
    Local,
    /// A terminal tab with a remote session in its focused pane (SSH, Telnet, mosh, serial).
    Remote,
    Rdp,
    /// Two-panel Commander: its title is its host binding, so it is never renamed.
    Commander,
    /// Tunnels, Credentials, Settings, Updates, About, Network tools, Run on hosts.
    Tool,
    /// A saved tab not connected yet (WS-001): Connect, rename, move, edit, close.
    Cold,
}

/// Names one forward of one connection (issue #335, Fable M2): a row from before a reconnect names an old
/// generation, and the workspace drops what it asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FwdKey {
    pub generation: u64,
    pub id: u64,
}

/// A forward as the tab menu shows it (gathered by the workspace).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FwdRow {
    /// `None`: a line to read only (system OpenSSH, another tab's, not running, the connection ended).
    pub key: Option<FwdKey>,
    /// Its label and state, short: `L 8080 → db:5432 · listening on 127.0.0.1:8080`.
    pub line: String,
    /// The full state with the host, for its own section (Fable S3).
    pub detail: String,
    /// Copy's row label and what it puts on the clipboard (a typed address, never `localhost` or a wildcard; Fable
    /// M11).
    pub copy: Option<(String, String)>,
    /// It is up or starting: Stop is offered.
    pub stop: bool,
    /// It is stopped or failed: Start is offered, greyed with the reason when it may not start now (Fable M12).
    pub start: Option<Result<(), &'static str>>,
    /// The tab's temporary SOCKS proxy: listed first, so it is always on the section's first page (Fable B3).
    pub proxy: bool,
}

/// The Forwards part of [`Facts`], as the workspace gathers it for one pane.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FwdMenu {
    pub rows: Vec<FwdRow>,
    pub waiting: bool,
    pub proxy: Option<Result<(), &'static str>>,
    pub proxy_armed: Option<String>,
}

/// What the menu needs to know about the tab (gathered by the workspace at render time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Facts {
    pub kind: TabKind,
    /// The tab is the active one: shortcuts are shown.
    pub active: bool,
    /// A pane of the tab is dropped (its reconnect bar shows), or the remote desktop's connection ended.
    pub dropped: bool,
    /// Duplicate: `Err(reason)` greys it (serial port, unsaved Telnet).
    pub duplicate: Result<(), &'static str>,
    /// Edit session…: `Err(reason)` greys it (not a saved session).
    pub edit: Result<(), &'static str>,
    /// Open Files: `None` hides it (not SSH), `Err` greys it.
    pub files: Option<Result<(), &'static str>>,
    /// Copy host address: `None` hides it (local, serial).
    pub address: bool,
    /// Copy SSH command: `None` hides it (not SSH), `Err` greys it (a field failed validation).
    pub ssh_command: Option<Result<(), &'static str>>,
    /// The tab's saved session signs in with a login password MyXterm stores: "Change saved password…".
    pub password: bool,
    /// A remote session of the tab is up (terminal panes or the RDP connection): Disconnect is offered.
    pub live_remote: bool,
    /// PROTO-107: an RDP tab that is connected with sound: whether it is muted. `None` hides the row.
    pub muted: Option<bool>,
    /// PROTO-107: a connected RDP tab that shares folders of this computer.
    pub sharing: bool,
    /// TERM-121: a remote desktop that takes keys now: "Type clipboard as keys…".
    pub typing: bool,
    /// Tabs "Close other tabs" would close (Hosts excluded).
    pub others: usize,
    /// Tabs "Close tabs to the left" would close.
    pub left: usize,
    /// Tabs "Close tabs to the right" would close.
    pub right: usize,
    /// The tab can move one place left / right (never past the pinned Hosts tab).
    pub can_left: bool,
    pub can_right: bool,
    /// Issue #335: the session's forwards as the tab shows them; empty (and no proxy row) hides the row.
    pub forwards: Vec<FwdRow>,
    /// Issue #335: a PROD session's network listeners wait for "Allow network listeners (this app run)".
    pub forwards_waiting: bool,
    /// Issue #335: "Open a SOCKS proxy" for this pane. `None` hides it (not the built-in engine, or one is open);
    /// `Err` greys it with the reason.
    pub proxy: Option<Result<(), &'static str>>,
    /// Issue #335 (Fable M9): on PROD the first press arms it; this is the armed row's text (host, PROD, consequence).
    pub proxy_armed: Option<String>,
    /// Issue #360: "Open as administrator" on a local tab. `None` hides it (not Windows), `Err` greys it with the
    /// reason (portable, Scoop, Store, a folder others can change).
    pub admin: Option<Result<(), &'static str>>,
    /// Issue #342: a terminal tab with more than one pane can move its focused pane out ("Move pane to new tab").
    pub panes: usize,
    /// Issue #342: the other terminal tabs this one can join ("Join into"), in strip order; `Err` greys a full one.
    pub join_targets: Vec<(String, Result<(), &'static str>)>,
    /// APP-126: the tab is pinned.
    pub pinned: bool,
    /// The name of the group the tab is in.
    pub group: Option<String>,
    /// The other groups of its window it can join, in strip order.
    pub groups: Vec<String>,
    /// Issue #342: a close sheet, rename or split drag is open: the moves are greyed with this reason.
    pub moves: Result<(), &'static str>,
    /// Issue #342 step 2b: "Move tab to new window"; `Err` greys it with the reason (only terminal tabs move, a sheet
    /// is open, the tab is already alone in its window).
    pub new_window: Result<(), &'static str>,
    /// The tab is in a detached window: "Move tab to main window" (`Err` greys it). `None` hides it.
    pub main_window: Option<Result<(), &'static str>>,
}

/// Which rows the open tab menu shows: its own, or one of its in-place sections (each with a Back row).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Section {
    #[default]
    Main,
    Close,
    Move,
    /// APP-126: a new group, the groups to join, leaving.
    Group,
    /// The colours of a group (in the menu of its label).
    Colour,
    Copy,
    /// Issue #335: the session's forwards (and Open Files, when the menu would pass 12 rows), from this place in the
    /// list on: 0 is the first page, each "More ›" adds [`MAX_FORWARD_ROWS`] (Fable B3).
    Forwards(usize),
    /// Issue #335: one forward's controls (Copy, Stop, Start).
    Forward(FwdKey),
}

/// A row's action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// A cold tab: connect it (its own deliberate act; PROD included).
    ConnectTab,
    Reconnect,
    Duplicate,
    Rename,
    EditSession,
    OpenFiles,
    SplitRight,
    CopyAddress,
    CopySsh,
    /// "Change saved password…" for the session's stored login password (without opening the editor).
    ChangePassword,
    MoveLeft,
    MoveRight,
    Disconnect,
    /// PROTO-107: mutes or unmutes this RDP tab's sound.
    ToggleMute,
    /// PROTO-107: ends the folder sharing of this RDP tab.
    StopSharing,
    /// TERM-121: the clipboard's text as key presses into this remote desktop.
    TypeClipboard,
    Close,
    /// Opens the "close several tabs" section (others / left / right) in place of the menu's rows.
    CloseMore,
    /// Opens the "Move tab" section (left / right) in place of the menu's rows.
    MoveMore,
    /// APP-126: pins the tab, or lets it go.
    TogglePin,
    /// Opens the "Group" section.
    GroupMore,
    /// A new group with this tab in it; its name is typed right away.
    NewGroup,
    /// The tab joins the group at this place in `Facts::groups`.
    JoinGroup(u8),
    LeaveGroup,
    /// The menu of a group's label.
    FoldGroup,
    RenameGroup,
    /// Opens the "Colour" section.
    ColourMore,
    /// The colour at this place of `Colour::ALL`.
    ColourGroup(u8),
    GroupLeft,
    GroupRight,
    /// The group goes, its tabs stay.
    Ungroup,
    CloseGroup,
    /// Opens the "Copy" section (host address / SSH command) when the menu would pass 12 rows.
    CopyMore,
    /// Issue #335: opens the "Forwards" section.
    ForwardsMore,
    /// A forward's line in that section (its state; nothing to run).
    ForwardInfo,
    /// "More ›": the Forwards section from this place in the list on (Fable B3).
    ForwardsPage(usize),
    /// Opens one forward's section.
    ForwardOpen(FwdKey),
    /// Copies the forward's address (the row says exactly what).
    ForwardCopy(FwdKey),
    /// Stops the forward: its listener closes and every connection it carries is cut.
    ForwardStop(FwdKey),
    /// Starts a stopped or failed forward again, with the same rule.
    ForwardStart(FwdKey),
    /// Opens this pane's temporary SOCKS proxy (loopback only); on PROD the first press arms it.
    OpenProxy,
    /// A PROD session's network listeners: allowed until the app quits, from the next connection (M6.7).
    AllowNetworkForwards,
    /// Back from that section.
    Back,
    CloseLeft,
    CloseOthers,
    CloseRight,
    /// Issue #360: the local tab's shell in a separate administrator window (the consent prompt).
    OpenAsAdmin,
    // The tab strip's empty area (and the Hosts tab).
    NewLocal,
    /// Issue #360: a new administrator window with the default local shell (the consent prompt).
    NewAsAdmin,
    NewSession,
    Connect,
    /// The tab closed last comes back: local shells start, a remote session comes back not connected (its card).
    ReopenClosed,
    /// The "+" menu (issue #356): the recent saved session at this place in the list the menu was opened with.
    OpenSaved(u8),
    /// Issue #342: the focused pane becomes a tab of its own.
    PaneToTab,
    /// Issue #342: every pane of this tab joins the split of the terminal tab at this place in `Facts::join_targets`.
    JoinInto(u8),
    /// Issue #342 step 2b: the tab into a new window of its own.
    ToNewWindow,
    /// Issue #342 step 2b: the tab from its detached window back to the main window.
    ToMainWindow,
}

impl Action {
    /// Whether the row opens a section in the menu's place (→ does it too).
    pub fn opens_section(self) -> bool {
        matches!(
            self,
            Action::CloseMore
                | Action::MoveMore
                | Action::GroupMore
                | Action::ColourMore
                | Action::CopyMore
                | Action::ForwardsMore
                | Action::ForwardsPage(_)
                | Action::ForwardOpen(_)
        )
    }

    /// Whether the action is about what the user must see next, so a background tab is activated first (R1 Q4).
    /// Copy and the closes complete without the tab.
    pub fn activates(self) -> bool {
        matches!(
            self,
            Action::Reconnect
                | Action::ConnectTab
                | Action::Rename
                | Action::EditSession
                | Action::ChangePassword
                | Action::OpenFiles
                | Action::SplitRight
                // It may ask for a second press.
                | Action::StopSharing
                | Action::TypeClipboard
        )
    }
}

/// One menu row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub action: Action,
    pub label: String,
    /// Access key (lower case), shown at the right of the row.
    pub key: &'static str,
    /// `Err(reason)`: greyed, the reason shown with the row.
    pub enabled: Result<(), &'static str>,
    /// This platform's shortcut text, only when it acts on this tab right now.
    pub shortcut: Option<&'static str>,
    /// Rows of one group sit together; a separator goes between groups.
    pub group: u8,
}

fn row(action: Action, label: impl Into<String>, k: &'static str, group: u8) -> Row {
    Row {
        action,
        label: label.into(),
        key: k,
        enabled: Ok(()),
        shortcut: None,
        group,
    }
}

/// The shortcut of a command for a menu row, if it has one.
fn key_of(id: &str) -> Option<&'static str> {
    Some(crate::keybinds::label(id)).filter(|k| !k.is_empty())
}

/// Moves the item at `from` to `to` (both in range), shifting the ones between. Returns where the item that was at
/// `keep` is now, so the active tab stays active.
pub(crate) fn move_item<T>(v: &mut Vec<T>, from: usize, to: usize, keep: usize) -> usize {
    let item = v.remove(from);
    v.insert(to, item);
    if keep == from {
        to
    } else if from < keep && keep <= to {
        keep - 1
    } else if to <= keep && keep < from {
        keep + 1
    } else {
        keep
    }
}

/// Why Reconnect is greyed on a remote tab whose sessions are all up.
pub(crate) fn nothing_dropped() -> &'static str {
    tr!("No dropped connection in this tab")
}

/// Why Reopen closed tab is greyed.
pub(crate) fn nothing_closed() -> &'static str {
    tr!("No tab closed in this window yet")
}

/// How many closed tabs "Reopen closed tab" remembers (newest first; older ones are forgotten).
pub(crate) const CLOSED_MAX: usize = 10;

/// Remembers a closed tab for Reopen closed tab: newest last, the oldest forgotten past [`CLOSED_MAX`].
pub(crate) fn remember_closed<T>(stack: &mut Vec<T>, closed: T) {
    stack.push(closed);
    if stack.len() > CLOSED_MAX {
        stack.remove(0);
    }
}

/// The rows of a tab's menu, in order (R1 final list).
pub(crate) fn rows(f: &Facts) -> Vec<Row> {
    let terminal = matches!(f.kind, TabKind::Local | TabKind::Remote);
    let shortcut = |id: &str| key_of(id).filter(|_| f.active);
    let mut out = Vec::new();
    // 1. Reconnect: a remote tab always lists it, greyed with the reason while nothing is dropped (RC1 S5.04: a hidden
    // row looks like a missing feature). A local shell offers it only once it has ended. PROD panes arm first.
    if f.kind == TabKind::Remote || (terminal && f.dropped) {
        out.push(Row {
            enabled: if f.dropped {
                Ok(())
            } else {
                Err(nothing_dropped())
            },
            ..row(
                Action::Reconnect,
                tr!(ctx = "tab menu", "Reconnect"),
                "r",
                1,
            )
        });
    }
    // An RDP tab reconnects while it is connected and once it ended: to the sign-in card in one step (issue #475).
    if f.kind == TabKind::Rdp && (f.live_remote || f.dropped) {
        out.push(row(
            Action::Reconnect,
            tr!(ctx = "tab menu", "Reconnect"),
            "r",
            1,
        ));
    }
    if f.kind == TabKind::Cold {
        out.push(row(
            Action::ConnectTab,
            tr!(ctx = "tab menu", "Connect"),
            "k",
            1,
        ));
    }
    // 2. The tab itself.
    if terminal {
        out.push(Row {
            enabled: f.duplicate,
            ..row(
                Action::Duplicate,
                tr!(ctx = "tab menu", "Duplicate tab"),
                "d",
                2,
            )
        });
    }
    if f.kind == TabKind::Local
        && let Some(admin) = f.admin
    {
        out.push(Row {
            enabled: admin,
            ..row(
                Action::OpenAsAdmin,
                tr!(ctx = "tab menu", "Open as administrator"),
                "a",
                2,
            )
        });
    }
    if matches!(
        f.kind,
        TabKind::Local | TabKind::Remote | TabKind::Rdp | TabKind::Cold
    ) {
        out.push(Row {
            shortcut: shortcut("a-rename-tab"),
            ..row(Action::Rename, tr!(ctx = "tab menu", "Rename tab…"), "n", 2)
        });
    }
    // Every tab but Hosts has the section: the window moves are there, greyed with the reason where they don't apply.
    {
        out.push(row(
            Action::MoveMore,
            tr!(ctx = "tab menu", "Pin, group or move tab \u{203a}"),
            "m",
            2,
        ));
    }
    if matches!(f.kind, TabKind::Remote | TabKind::Rdp | TabKind::Cold) {
        out.push(Row {
            enabled: f.edit,
            ..row(
                Action::EditSession,
                tr!(ctx = "tab menu", "Edit session…"),
                "e",
                2,
            )
        });
        if f.password {
            out.push(row(
                Action::ChangePassword,
                tr!(ctx = "tab menu", "Change saved password…"),
                "p",
                2,
            ));
        }
    }
    // 3. Tools on the tab's visible pane.
    if f.kind == TabKind::Remote
        && let Some(files) = f.files
    {
        out.push(Row {
            enabled: files,
            shortcut: shortcut("a-files"),
            ..row(
                Action::OpenFiles,
                tr!(ctx = "tab menu", "Open Files (SFTP)"),
                "f",
                3,
            )
        });
    }
    if f.kind == TabKind::Remote && (!f.forwards.is_empty() || f.proxy.is_some()) {
        out.push(row(
            Action::ForwardsMore,
            tr!(ctx = "tab menu", "Forwards \u{203a}"),
            "w",
            3,
        ));
    }
    if terminal {
        out.push(Row {
            shortcut: shortcut("a-split-r"),
            ..row(
                Action::SplitRight,
                tr!(ctx = "tab menu", "Split right"),
                "s",
                3,
            )
        });
    }
    if f.kind == TabKind::Rdp
        && let Some(muted) = f.muted
    {
        let label = if muted {
            tr!(ctx = "tab menu", "Unmute sound")
        } else {
            tr!(ctx = "tab menu", "Mute sound")
        };
        out.push(row(Action::ToggleMute, label, "u", 3));
    }
    if f.kind == TabKind::Rdp && f.sharing {
        out.push(row(
            Action::StopSharing,
            tr!(ctx = "tab menu", "Stop sharing folders"),
            "f",
            3,
        ));
    }
    if f.typing {
        out.push(row(
            Action::TypeClipboard,
            tr!("Type clipboard as keys…"),
            "k",
            3,
        ));
    }
    // 4. Copy (never gated: copying acts on no host).
    if matches!(f.kind, TabKind::Remote | TabKind::Rdp) && f.address {
        out.push(row(
            Action::CopyAddress,
            tr!(ctx = "tab menu", "Copy host address"),
            "a",
            4,
        ));
    }
    if f.kind == TabKind::Remote
        && let Some(ssh) = f.ssh_command
    {
        out.push(Row {
            enabled: ssh,
            ..row(
                Action::CopySsh,
                tr!(ctx = "tab menu", "Copy SSH command"),
                "h",
                4,
            )
        });
    }
    // 5. Ending, last and furthest from the pointer. Disconnect keeps the tab; live sessions always go through the
    // close sheet. Closing several tabs is one row that opens its own section, so no tab's menu passes 12 rows.
    if matches!(f.kind, TabKind::Remote | TabKind::Rdp) && f.live_remote {
        out.push(row(
            Action::Disconnect,
            tr!(ctx = "tab menu", "Disconnect"),
            "x",
            5,
        ));
    }
    out.push(Row {
        shortcut: shortcut("a-close"),
        ..row(Action::Close, tr!(ctx = "tab menu", "Close tab"), "c", 5)
    });
    if f.others > 0 {
        out.push(row(
            Action::CloseMore,
            tr!(ctx = "tab menu", "Close other tabs \u{203a}"),
            "o",
            5,
        ));
    }
    // No menu passes 12 rows. First Open Files moves into the Forwards section (its shortcut works as before): the
    // Forwards row every built-in SSH tab has must not cost the common tab its Copy rows (Fable S1).
    if out.len() > MAX_ROWS
        && let Some(at) = out.iter().position(|r| r.action == Action::OpenFiles)
        && let Some(fw) = out.iter_mut().find(|r| r.action == Action::ForwardsMore)
    {
        fw.label = files_and_forwards_label().into();
        out.remove(at);
    }
    // Still over: the two Copy rows become one section row.
    if out.len() > MAX_ROWS
        && let Some(at) = out.iter().position(|r| r.action == Action::CopyAddress)
        && out.get(at + 1).is_some_and(|r| r.action == Action::CopySsh)
    {
        out.splice(
            at..at + 2,
            [row(
                Action::CopyMore,
                tr!(ctx = "tab menu", "Copy \u{203a}"),
                "y",
                4,
            )],
        );
    }
    out
}

/// The Forwards row's label once Open Files has moved into it (compared by value, so it is the same in any language).
fn files_and_forwards_label() -> &'static str {
    tr!(ctx = "tab menu", "Files and forwards \u{203a}")
}

/// The "Forwards" section (issue #335) from place `from` of the list on: Back, Open Files when the main menu had no
/// room for it, one line per forward with its state (the proxy's first), "More ›" when the page is full, and on the
/// first page, for a PROD session whose network listeners wait, the row that allows them for this app run and the
/// row that opens a SOCKS proxy.
pub(crate) fn forward_rows(f: &Facts, from: usize) -> Vec<Row> {
    let mut out = vec![row(
        Action::Back,
        tr!(ctx = "tab menu", "\u{2039} Back"),
        "b",
        0,
    )];
    // A list that shrank since the page was opened shows its last page (Fable N3).
    let list = forwards_in_order(f);
    let from = page_start(list.len(), from);
    // Open Files sits on the first page when the main menu had no room for it.
    let folded = from == 0
        && rows(f)
            .iter()
            .any(|r| r.action == Action::ForwardsMore && r.label == files_and_forwards_label());
    if let Some(files) = folded
        .then(|| {
            rows(&Facts {
                forwards: Vec::new(),
                proxy: None,
                ..f.clone()
            })
        })
        .and_then(|all| all.into_iter().find(|r| r.action == Action::OpenFiles))
    {
        out.push(Row { group: 1, ..files });
    }
    // Fable S2, B3: a page keeps the menu's cap; the rest are one "More ›" away, so every forward has its controls.
    let end = list.len().min(from + MAX_FORWARD_ROWS);
    out.extend(list[from..end].iter().map(|fw| match fw.key {
        Some(k) => row(
            Action::ForwardOpen(k),
            format!("{} \u{203a}", fw.line),
            "",
            2,
        ),
        None => row(Action::ForwardInfo, fw.line.clone(), "", 2),
    }));
    if list.len() > end {
        out.push(row(
            Action::ForwardsPage(end),
            tr!(
                ctx = "tab menu",
                "More ({n}) \u{203a}",
                n = list.len() - end
            ),
            "n",
            2,
        ));
    }
    // Allow and the proxy row are on the first page only (the proxy's own row is first in the list).
    if from > 0 {
        return out;
    }
    if f.forwards_waiting {
        out.push(row(
            Action::AllowNetworkForwards,
            tr!(ctx = "tab menu", "Allow network listeners (this app run)"),
            "a",
            3,
        ));
    }
    if let Some(proxy) = f.proxy {
        let label = match &f.proxy_armed {
            Some(armed) => armed.clone(),
            None => tr!(ctx = "tab menu", "Open a SOCKS proxy on this computer").into(),
        };
        out.push(Row {
            enabled: proxy,
            ..row(Action::OpenProxy, label, "p", 3)
        });
    }
    out
}

/// What a press on "Open a SOCKS proxy" does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxyPress {
    /// It opens the proxy.
    Open,
    /// PROD's first press: the row is armed and says what a second press does.
    Arm,
    /// A second press too soon after arming (a double-click, a bounce): nothing; the row stays armed.
    TooSoon,
}

/// A second press sooner than this after arming is not a second decision (Fable B2).
pub(crate) const PROXY_ARM_MIN: std::time::Duration = std::time::Duration::from_millis(500);

/// What a press on "Open a SOCKS proxy" does (Fable M9, B2): on PROD the first press only arms the row; a second on the
/// same pane, at least [`PROXY_ARM_MIN`] later and with nothing else done in the menu in between, opens it. Elsewhere
/// one press opens it. `armed`: the armed pane and how long ago it was armed.
pub(crate) fn proxy_press(
    prod: bool,
    armed: Option<(u64, std::time::Duration)>,
    pane: u64,
) -> ProxyPress {
    match armed {
        _ if !prod => ProxyPress::Open,
        Some((p, ago)) if p == pane && ago >= PROXY_ARM_MIN => ProxyPress::Open,
        Some((p, _)) if p == pane => ProxyPress::TooSoon,
        _ => ProxyPress::Arm,
    }
}

/// The most forward rows one page of the Forwards section lists (Fable S2, B3): with Back, Open Files, "More ›",
/// Allow and the proxy row it stays within [`MAX_ROWS`].
pub(crate) const MAX_FORWARD_ROWS: usize = 7;

/// The section's forwards in the order it lists them: the proxy's own row first (Fable B3), then the rest as given.
fn forwards_in_order(f: &Facts) -> Vec<&FwdRow> {
    f.forwards
        .iter()
        .filter(|r| r.proxy)
        .chain(f.forwards.iter().filter(|r| !r.proxy))
        .collect()
}

/// The start of the page that holds place `from` of a list of `n` (a list that shrank shows its last page).
fn page_start(n: usize, from: usize) -> usize {
    from.min(n.saturating_sub(1)) / MAX_FORWARD_ROWS * MAX_FORWARD_ROWS
}

/// The page of the Forwards section that lists forward `k` (0 when it is gone): where Back from its section goes.
pub(crate) fn forward_page_of(f: &Facts, k: FwdKey) -> usize {
    let list = forwards_in_order(f);
    let at = list.iter().position(|r| r.key == Some(k)).unwrap_or(0);
    page_start(list.len(), at)
}

/// Where Back goes from the Forwards page that starts at `from`: the page before it, or the main menu from the first.
pub(crate) fn forwards_back(from: usize) -> Option<usize> {
    (from > 0).then(|| from.saturating_sub(MAX_FORWARD_ROWS) / MAX_FORWARD_ROWS * MAX_FORWARD_ROWS)
}

/// One forward's section (issue #335): Back, its full state with the host (to read), then what it can do now:
/// Copy, and Stop or Start. A forward that is gone (another generation, or no longer listed) has only Back.
pub(crate) fn forward_detail_rows(f: &Facts, key: FwdKey) -> Vec<Row> {
    let mut out = vec![row(
        Action::Back,
        tr!(ctx = "tab menu", "\u{2039} Back"),
        "b",
        0,
    )];
    let Some(fw) = f.forwards.iter().find(|r| r.key == Some(key)) else {
        out.push(row(
            Action::ForwardInfo,
            tr!(
                ctx = "tab menu",
                "This forward is gone: the connection changed."
            ),
            "",
            1,
        ));
        return out;
    };
    out.push(row(Action::ForwardInfo, fw.detail.clone(), "", 1));
    if let Some((label, _)) = &fw.copy {
        out.push(row(Action::ForwardCopy(key), label.clone(), "c", 2));
    }
    if fw.stop {
        // Fable M8: it says what it does; no confirmation, PROD included (it reduces exposure).
        out.push(row(
            Action::ForwardStop(key),
            tr!(ctx = "tab menu", "Stop (cuts its connections)"),
            "s",
            3,
        ));
    }
    if let Some(start) = fw.start {
        out.push(Row {
            enabled: start,
            ..row(
                Action::ForwardStart(key),
                tr!(ctx = "tab menu", "Start"),
                "s",
                3,
            )
        });
    }
    out
}

/// The most rows a tab menu shows (R1).
pub(crate) const MAX_ROWS: usize = 12;

/// The "Copy" section: host address, SSH command, Back.
pub(crate) fn copy_rows(f: &Facts) -> Vec<Row> {
    let mut out = vec![row(
        Action::Back,
        tr!(ctx = "tab menu", "\u{2039} Back"),
        "b",
        0,
    )];
    out.extend(
        rows(&Facts {
            password: false,
            ..f.clone()
        })
        .into_iter()
        .filter(|r| matches!(r.action, Action::CopyAddress | Action::CopySsh))
        .map(|r| Row { group: 1, ..r }),
    );
    out
}

/// The rows of a section of the menu (`Main`: [`rows`]).
pub(crate) fn section_rows(f: &Facts, s: Section) -> Vec<Row> {
    match s {
        Section::Main => rows(f),
        Section::Close => close_rows(f),
        Section::Move => move_rows(f),
        Section::Group => group_rows(f),
        Section::Colour => Vec::new(), // of a group's label only
        Section::Copy => copy_rows(f),
        Section::Forwards(from) => forward_rows(f, from),
        Section::Forward(k) => forward_detail_rows(f, k),
    }
}

/// "Pin tab" or "Unpin tab".
pub(crate) fn pin_label(pinned: bool) -> &'static str {
    if pinned {
        tr!(ctx = "tab menu", "Unpin tab")
    } else {
        tr!(ctx = "tab menu", "Pin tab")
    }
}

/// The "Group" section (APP-126): a new group, the groups of this window, leaving the tab's own.
pub(crate) fn group_rows(f: &Facts) -> Vec<Row> {
    let mut out = vec![
        row(Action::Back, tr!(ctx = "tab menu", "\u{2039} Back"), "b", 0),
        Row {
            shortcut: key_of("a-group-new").filter(|_| f.active),
            ..row(
                Action::NewGroup,
                tr!(ctx = "tab menu", "New group…"),
                "n",
                1,
            )
        },
    ];
    if let Some(name) = &f.group {
        out.push(row(
            Action::LeaveGroup,
            tr!(
                ctx = "tab menu",
                "Take out of \u{201c}{group}\u{201d}",
                group = name
            ),
            "t",
            1,
        ));
    }
    let room = MAX_ROWS.saturating_sub(out.len());
    for (i, (name, k)) in f.groups.iter().zip(JOIN_KEYS).take(room).enumerate() {
        out.push(row(
            Action::JoinGroup(u8::try_from(i).unwrap_or(u8::MAX)),
            tr!(
                ctx = "tab menu",
                "Add to \u{201c}{group}\u{201d}",
                group = name
            ),
            k,
            2,
        ));
    }
    out
}

/// What the menu of a group's label needs to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GroupFacts {
    pub folded: bool,
    /// How many tabs it has in this window.
    pub tabs: usize,
    pub colour: myxterm_tab_groups::Colour,
    pub can_left: bool,
    pub can_right: bool,
}

/// The name of a group's colour.
pub(crate) fn colour_name(c: myxterm_tab_groups::Colour) -> &'static str {
    use myxterm_tab_groups::Colour;
    match c {
        Colour::Blue => tr!(ctx = "tab group colour", "Blue"),
        Colour::Violet => tr!(ctx = "tab group colour", "Violet"),
        Colour::Green => tr!(ctx = "tab group colour", "Green"),
        Colour::Orange => tr!(ctx = "tab group colour", "Orange"),
        Colour::Grey => tr!(ctx = "tab group colour", "Grey"),
    }
}

/// "Fold group" or "Unfold group".
pub(crate) fn fold_label(folded: bool) -> &'static str {
    if folded {
        tr!(ctx = "tab menu", "Unfold group")
    } else {
        tr!(ctx = "tab menu", "Fold group")
    }
}

/// The menu of a group's label (APP-126).
pub(crate) fn label_rows(f: &GroupFacts, s: Section) -> Vec<Row> {
    if s == Section::Colour {
        let mut out = vec![row(
            Action::Back,
            tr!(ctx = "tab menu", "\u{2039} Back"),
            "b",
            0,
        )];
        for ((i, c), k) in myxterm_tab_groups::Colour::ALL
            .into_iter()
            .enumerate()
            .zip(JOIN_KEYS)
        {
            // The one it has is marked in words' place, not by the colour alone.
            let mark = if c == f.colour { "\u{2713} " } else { "" };
            out.push(row(
                Action::ColourGroup(u8::try_from(i).unwrap_or(u8::MAX)),
                format!("{mark}{}", colour_name(c)), // l10n: not-ui a check mark before a name
                k,
                1,
            ));
        }
        return out;
    }
    let mut out = vec![
        Row {
            shortcut: key_of("a-group-fold"),
            ..row(Action::FoldGroup, fold_label(f.folded), "f", 1)
        },
        row(
            Action::RenameGroup,
            tr!(ctx = "tab menu", "Rename group…"),
            "n",
            1,
        ),
        row(
            Action::ColourMore,
            tr!(ctx = "tab menu", "Colour \u{203a}"),
            "o",
            1,
        ),
    ];
    if f.can_left {
        out.push(row(
            Action::GroupLeft,
            tr!(ctx = "tab menu", "Move group left"),
            "l",
            2,
        ));
    }
    if f.can_right {
        out.push(row(
            Action::GroupRight,
            tr!(ctx = "tab menu", "Move group right"),
            "r",
            2,
        ));
    }
    out.push(row(
        Action::Ungroup,
        tr!(ctx = "tab menu", "Ungroup (the tabs stay)"),
        "u",
        3,
    ));
    out.push(row(
        Action::CloseGroup,
        tr!(
            ctx = "tab menu",
            "Close the group's tabs ({count})",
            count = f.tabs
        ),
        "c",
        4,
    ));
    out
}

/// The "Pin, group or move" section: pin, group, one place left / right (hidden at an end), Back. Shortcuts as everywhere
/// (active tab).
pub(crate) fn move_rows(f: &Facts) -> Vec<Row> {
    let shortcut = |id: &str| key_of(id).filter(|_| f.active);
    let mut out = vec![
        row(Action::Back, tr!(ctx = "tab menu", "\u{2039} Back"), "b", 0),
        Row {
            shortcut: shortcut("a-tab-pin"),
            ..row(Action::TogglePin, pin_label(f.pinned), "n", 1)
        },
        row(
            Action::GroupMore,
            tr!(ctx = "tab menu", "Group \u{203a}"),
            "g",
            1,
        ),
    ];
    if f.can_left {
        out.push(Row {
            shortcut: shortcut("a-tab-left"),
            ..row(
                Action::MoveLeft,
                tr!(ctx = "tab menu", "Move tab left"),
                "l",
                1,
            )
        });
    }
    if f.can_right {
        out.push(Row {
            shortcut: shortcut("a-tab-right"),
            ..row(
                Action::MoveRight,
                tr!(ctx = "tab menu", "Move tab right"),
                "r",
                1,
            )
        });
    }
    // Issue #342 step 2b: the tab into a window of its own, and back. The same session moves; nothing reconnects.
    out.push(Row {
        shortcut: shortcut("a-tab-new-window"),
        enabled: f.new_window,
        ..row(
            Action::ToNewWindow,
            tr!(ctx = "tab menu", "Move tab to new window"),
            "w",
            1,
        )
    });
    if let Some(m) = f.main_window {
        out.push(Row {
            enabled: m,
            ..row(
                Action::ToMainWindow,
                tr!(ctx = "tab menu", "Move tab to main window"),
                "a",
                1,
            )
        });
    }
    // Issue #342: the focused pane out into its own tab, and this tab into another tab's split. Nothing reconnects.
    if f.panes > 1 {
        out.push(Row {
            enabled: f.moves,
            ..row(
                Action::PaneToTab,
                tr!(ctx = "tab menu", "Move pane to new tab"),
                "p",
                2,
            )
        });
    }
    // The section stays within MAX_ROWS: as many joins as there is room for.
    let room = MAX_ROWS.saturating_sub(out.len());
    for (i, ((label, fits), k)) in f
        .join_targets
        .iter()
        .zip(JOIN_KEYS)
        .take(JOIN_ROWS.min(room))
        .enumerate()
    {
        let n = u8::try_from(i).unwrap_or(u8::MAX);
        out.push(Row {
            enabled: f.moves.and(*fits),
            ..row(
                Action::JoinInto(n),
                tr!(
                    ctx = "tab menu",
                    "Join into \u{201c}{tab}\u{201d}",
                    tab = label
                ),
                k,
                3,
            )
        });
    }
    out
}

/// The most "Join into" rows the Move section shows (it stays within [`MAX_ROWS`]).
pub(crate) const JOIN_ROWS: usize = 8;
const JOIN_KEYS: [&str; JOIN_ROWS] = ["1", "2", "3", "4", "5", "6", "7", "8"];

/// The "Close other tabs" section: all others, to the left, to the right (each hidden when it closes nothing), and
/// Back. Every one goes through the close guard.
pub(crate) fn close_rows(f: &Facts) -> Vec<Row> {
    let mut out = vec![row(
        Action::Back,
        tr!(ctx = "tab menu", "\u{2039} Back"),
        "b",
        0,
    )];
    if f.others > 0 {
        out.push(row(
            Action::CloseOthers,
            tr!(
                ctx = "tab menu",
                "Close all other tabs ({count})",
                count = f.others
            ),
            "o",
            1,
        ));
    }
    if f.left > 0 {
        out.push(row(
            Action::CloseLeft,
            tr!(
                ctx = "tab menu",
                "Close tabs to the left ({count})",
                count = f.left
            ),
            "l",
            1,
        ));
    }
    if f.right > 0 {
        out.push(row(
            Action::CloseRight,
            tr!(
                ctx = "tab menu",
                "Close tabs to the right ({count})",
                count = f.right
            ),
            "t",
            1,
        ));
    }
    out
}

/// The tab strip's empty area (and Shift+F10 on the Hosts tab): global commands, shortcuts always shown.
/// `closed`: tabs closed in this window that can come back (RC1 S5.04); none greys "Reopen closed tab" with the reason.
/// `admin` (issue #360): "New terminal as administrator", `None` hidden (not Windows), `Err` greyed with the reason.
pub(crate) fn strip_rows(closed: usize, admin: Option<Result<(), &'static str>>) -> Vec<Row> {
    let mut out = vec![Row {
        shortcut: key_of("a-local"),
        ..row(
            Action::NewLocal,
            tr!(ctx = "tab menu", "New local terminal"),
            "t",
            1,
        )
    }];
    if crate::edition::STORE {
        out.clear();
    }
    if let Some(admin) = admin {
        out.push(Row {
            enabled: admin,
            ..row(
                Action::NewAsAdmin,
                tr!(ctx = "tab menu", "New terminal as administrator"),
                "a",
                1,
            )
        });
    }
    out.extend([
        Row {
            shortcut: key_of("a-new"),
            ..row(
                Action::NewSession,
                tr!(ctx = "tab menu", "New session…"),
                "n",
                1,
            )
        },
        row(Action::Connect, tr!(ctx = "tab menu", "Connect…"), "c", 1),
        Row {
            enabled: if closed > 0 {
                Ok(())
            } else {
                Err(nothing_closed())
            },
            ..row(
                Action::ReopenClosed,
                tr!(ctx = "tab menu", "Reopen closed tab"),
                "r",
                2,
            )
        },
    ]);
    out
}

/// How many recent saved sessions the "+" menu lists.
pub(crate) const PLUS_RECENT_MAX: usize = 8;

/// The access keys of the "+" menu's sessions, in order.
const PLUS_KEYS: [&str; PLUS_RECENT_MAX] = ["1", "2", "3", "4", "5", "6", "7", "8"];

/// Why a session row of the "+" menu is greyed.
pub(crate) fn no_longer_saved() -> &'static str {
    tr!("This session is no longer saved")
}

/// The "+" menu (right click on "+", or its arrow; issue #356): the three ways to open a tab, then the recent saved
/// sessions, newest first, with keys 1-8. `sessions`: each one's name, `None` when it is gone since (greyed).
pub(crate) fn plus_rows(
    sessions: &[Option<String>],
    admin: Option<Result<(), &'static str>>,
) -> Vec<Row> {
    let mut out = strip_rows(0, admin);
    out.retain(|r| r.action != Action::ReopenClosed);
    for (i, (name, k)) in sessions.iter().zip(PLUS_KEYS).enumerate() {
        let n = u8::try_from(i).unwrap_or(u8::MAX);
        out.push(match name {
            Some(name) => row(Action::OpenSaved(n), name.clone(), k, 2),
            None => Row {
                enabled: Err(no_longer_saved()),
                ..row(
                    Action::OpenSaved(n),
                    tr!(ctx = "tab menu", "(deleted session)"),
                    k,
                    2,
                )
            },
        });
    }
    out
}

/// The enabled row whose access key is `k` (a plain letter, no modifiers).
pub(crate) fn action_for_key(rows: &[Row], k: &str) -> Option<Action> {
    rows.iter()
        .find(|r| r.key == k && r.enabled.is_ok())
        .map(|r| r.action)
}

/// "Close other tabs": every tab but `ti` and the pinned Hosts tab.
pub(crate) fn others(n: usize, ti: usize, is_home: impl Fn(usize) -> bool) -> Vec<usize> {
    (0..n).filter(|&j| j != ti && !is_home(j)).collect()
}

/// "Close tabs to the left": the tabs before `ti`, Hosts excluded.
pub(crate) fn left_of(n: usize, ti: usize, is_home: impl Fn(usize) -> bool) -> Vec<usize> {
    (0..ti.min(n)).filter(|&j| !is_home(j)).collect()
}

/// "Close tabs to the right": the tabs after `ti`, Hosts excluded.
pub(crate) fn right_of(n: usize, ti: usize, is_home: impl Fn(usize) -> bool) -> Vec<usize> {
    (ti.saturating_add(1)..n).filter(|&j| !is_home(j)).collect()
}

/// Where the tabs with `keys` are in the tab list `now` (keys in tab order), skipping any that closed (R1 M1: a
/// menu or close sheet captured keys, not positions, so a tab opened or closed meanwhile can't shift the action).
pub(crate) fn resolve(keys: &[u64], now: &[u64]) -> Vec<usize> {
    keys.iter()
        .filter_map(|k| now.iter().position(|n| n == k))
        .collect()
}

/// The folder a duplicated local shell starts in: the shell's last reported directory (OSC 7, unverified), only when
/// it is an absolute path that is a directory on this machine; else the shell's default.
pub(crate) fn local_dir(reported: Option<&str>) -> Option<std::path::PathBuf> {
    let p = std::path::Path::new(reported?);
    (p.is_absolute() && p.is_dir()).then(|| p.to_path_buf())
}

/// Longest custom tab title, in characters.
pub(crate) const MAX_TITLE: usize = 64;

/// A typed tab name: control characters dropped, trimmed, capped. `None` (empty) restores the automatic title.
pub(crate) fn custom_title(raw: &str) -> Option<String> {
    let clean: String = raw.chars().filter(|c| !c.is_control()).collect();
    let t: String = clean.trim().chars().take(MAX_TITLE).collect();
    let t = t.trim_end().to_string();
    (!t.is_empty()).then_some(t)
}

/// A word for a POSIX shell: as is when it holds only safe characters, else single-quoted.
fn sh_word(w: &str) -> String {
    if !w.is_empty()
        && w.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '.' | '-' | '_' | '@' | ':' | '%' | ',' | '/' | '[' | ']')
        })
    {
        w.to_string()
    } else {
        format!("'{}'", w.replace('\'', r"'\''"))
    }
}

/// One jump host `[user@]host[:port]`, validated with the same rules as the destination.
fn valid_jump(j: &str) -> bool {
    let (user, rest) = match j.rsplit_once('@') {
        Some((u, r)) => (Some(u), r),
        None => (None, j),
    };
    if user.is_some_and(|u| !crate::connect::valid_user(u)) {
        return false;
    }
    let host = match rest.strip_prefix('[') {
        // [v6]:port
        Some(r) => match r.split_once(']') {
            Some((h, tail)) => {
                if !(tail.is_empty()
                    || tail
                        .strip_prefix(':')
                        .is_some_and(|p| p.parse::<u16>().is_ok()))
                {
                    return false;
                }
                h
            }
            None => return false,
        },
        None => match rest.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => {
                if p.parse::<u16>().is_err() {
                    return false;
                }
                h
            }
            _ => rest,
        },
    };
    crate::connect::valid_host(host)
}

/// "Copy SSH command" (R1 M6): `ssh [-p PORT] [-J JUMP[,JUMP]] [USER@]HOST`, built from the typed fields only, never
/// from the launch command (no ControlPath, proxy, identity file, options or anything credential-shaped). Every field
/// is validated first (they are untrusted: a saved host can be `$(bad)`), then quoted for a POSIX shell.
pub(crate) fn ssh_command(
    user: Option<&str>,
    host: &str,
    port: Option<u16>,
    jump: Option<&str>,
) -> Result<String, &'static str> {
    if !crate::connect::valid_host(host) {
        return Err(tr!("The host name has characters a shell would misread"));
    }
    if user.is_some_and(|u| !crate::connect::valid_user(u)) {
        return Err(tr!("The user name has characters a shell would misread"));
    }
    let jumps: Vec<&str> = jump
        .map(|j| {
            j.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if jumps.iter().any(|j| !valid_jump(j)) {
        return Err(tr!("A jump host has characters a shell would misread"));
    }
    let mut out = String::from("ssh");
    if let Some(p) = port.filter(|p| *p != 22) {
        out.push_str(&format!(" -p {p}"));
    }
    if !jumps.is_empty() {
        out.push_str(" -J ");
        out.push_str(&sh_word(&jumps.join(",")));
    }
    out.push(' ');
    let dest = match user {
        Some(u) => format!("{u}@{host}"),
        None => host.to_string(),
    };
    out.push_str(&sh_word(&dest));
    Ok(out)
}

/// Who and where an SSH pane is, compared to tell two tabs apart (TAB_LOOK_R1 M3).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Place<'a> {
    pub user: Option<&'a str>,
    pub host: &'a str,
    pub port: u16,
}

impl<'a> Place<'a> {
    /// Of an address as shown or saved: `user@host:port`.
    pub(crate) fn of_label(label: &'a str) -> Place<'a> {
        let (user, rest) = match label.rsplit_once('@') {
            Some((u, h)) => (Some(u), h),
            None => (None, label),
        };
        let (host, port) = match rest.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => match p.parse() {
                Ok(p) => (h, p),
                Err(_) => (rest, 22),
            },
            _ => (rest, 22),
        };
        Place { user, host, port }
    }

    /// The same host signed in to as somebody else: the host alone would call both the same thing.
    pub(crate) fn other_user_of(&self, o: &Place<'_>) -> bool {
        self.port == o.port && self.host.eq_ignore_ascii_case(o.host) && self.user != o.user
    }
}

/// The title of an unsaved session's tab: the host alone, a short handle (the strip under it says the whole), unless
/// another open pane is on that host as another user.
pub(crate) fn unsaved_title(label: &str, other_user_open: bool) -> String {
    match label.rsplit_once('@') {
        Some((_, host)) if !other_user_open => host.to_string(),
        _ => label.to_string(),
    }
}

/// The host of an address for "Copy host address" (R1 Q6: host only, no user, no port).
pub(crate) fn host_only(address: &str) -> String {
    let a = address.rsplit_once('@').map_or(address, |(_, h)| h);
    if let Some(r) = a.strip_prefix('[') {
        return r.split_once(']').map_or(r, |(h, _)| h).to_string();
    }
    match a.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && p.parse::<u16>().is_ok() => h.to_string(),
        _ => a.to_string(),
    }
}

#[cfg(test)]
mod plus_tests {
    use super::*;

    /// Issue #360: "New terminal as administrator" sits under "New local terminal" in both New-tab menus on
    /// Windows, greyed with the reason where this copy can't offer it, and is absent elsewhere.
    #[test]
    #[cfg_attr(feature = "mac-app-store", ignore = "a row of the Windows build")]
    fn the_new_tab_menus_offer_an_administrator_terminal_on_windows_only() {
        for rows in [strip_rows(0, Some(Ok(()))), plus_rows(&[], Some(Ok(())))] {
            assert_eq!(rows[0].action, Action::NewLocal);
            assert_eq!(rows[1].action, Action::NewAsAdmin);
            assert_eq!(rows[1].group, 1);
            assert_eq!(action_for_key(&rows, "a"), Some(Action::NewAsAdmin));
        }
        let greyed = strip_rows(0, Some(Err("portable")));
        assert_eq!(greyed[1].enabled, Err("portable"));
        assert_eq!(
            action_for_key(&greyed, "a"),
            None,
            "a greyed row's key does nothing"
        );
        assert!(
            !strip_rows(0, None)
                .iter()
                .chain(plus_rows(&[], None).iter())
                .any(|r| r.action == Action::NewAsAdmin)
        );
    }

    /// Issue #356: the "+" menu has the three ways to open a tab and at most eight recent sessions, keyed 1-8; a
    /// session deleted since is greyed with the reason, and its key does nothing.
    #[test]
    fn the_plus_menu_lists_the_commands_and_up_to_eight_sessions() {
        let none = plus_rows(&[], None);
        // A missing function is no row there (review MAS code R1, M2): Help and About say why.
        let mut commands = vec![Action::NewLocal, Action::NewSession, Action::Connect];
        commands.retain(|a| !(crate::edition::STORE && *a == Action::NewLocal));
        assert_eq!(none.iter().map(|r| r.action).collect::<Vec<_>>(), commands);
        let first = commands.len();
        let names: Vec<Option<String>> = (0..12).map(|i| Some(format!("host-{i}"))).collect();
        let rows = plus_rows(&names, None);
        assert_eq!(rows.len(), first + PLUS_RECENT_MAX);
        assert_eq!(rows[first].label, "host-0");
        assert_eq!(rows[first].key, "1");
        assert_eq!(rows[first + 7].label, "host-7");
        assert_eq!(rows[first + 7].key, "8");
        assert!(rows[first..].iter().all(|r| r.group == 2));
        assert_eq!(action_for_key(&rows, "8"), Some(Action::OpenSaved(7)));
        assert_eq!(
            action_for_key(&rows, "t"),
            (!crate::edition::STORE).then_some(Action::NewLocal)
        );
        let gone = plus_rows(&[Some("a".into()), None], None);
        assert_eq!(gone[first + 1].enabled, Err(no_longer_saved()));
        assert_eq!(action_for_key(&gone, "2"), None);
        assert_eq!(action_for_key(&gone, "1"), Some(Action::OpenSaved(0)));
        // Access keys stay unique.
        let mut keys: Vec<&str> = rows.iter().map(|r| r.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), rows.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(kind: TabKind) -> Facts {
        Facts {
            kind,
            active: true,
            dropped: false,
            duplicate: Ok(()),
            edit: Ok(()),
            files: Some(Ok(())),
            address: true,
            ssh_command: Some(Ok(())),
            password: false,
            live_remote: true,
            muted: None,
            sharing: false,
            typing: false,
            others: 3,
            left: 1,
            right: 2,
            pinned: false,
            group: None,
            groups: Vec::new(),
            can_left: false,
            can_right: false,
            forwards: Vec::new(),
            forwards_waiting: false,
            proxy: None,
            proxy_armed: None,
            admin: None,
            panes: 1,
            join_targets: Vec::new(),
            moves: Ok(()),
            new_window: Ok(()),
            main_window: None,
        }
    }

    fn fwd(id: u64, line: &str) -> FwdRow {
        FwdRow {
            key: Some(FwdKey { generation: 1, id }),
            line: line.into(),
            detail: format!("{line}, through db-host"),
            copy: Some(("Copy 127.0.0.1:8080".into(), "127.0.0.1:8080".into())),
            stop: true,
            start: None,
            proxy: false,
        }
    }

    /// Issue #335 (Fable M8, M11, M12, S2): one forward's section says what each row does; a forward that is gone has
    /// only Back; the list keeps the menu's cap and names the rest.
    #[test]
    fn a_forwards_section_has_its_controls_and_its_cap() {
        let mut f = facts(TabKind::Remote);
        // No other tabs: the main menu has room for Open Files, so the section starts with the forwards (with the
        // Move row every tab has since issue #342, a full menu folds Open Files into the section first).
        f.others = 0;
        f.forwards = vec![fwd(7, "L 8080 → db:5432 · listening on 127.0.0.1:8080")];
        let k = FwdKey {
            generation: 1,
            id: 7,
        };
        let s = forward_rows(&f, 0);
        assert_eq!(s[1].action, ForwardOpen(k));
        let d = section_rows(&f, Section::Forward(k));
        assert_eq!(
            d.iter().map(|r| r.action).collect::<Vec<_>>(),
            vec![Back, ForwardInfo, ForwardCopy(k), ForwardStop(k)]
        );
        assert!(d[1].label.contains("through db-host"));
        assert_eq!(d[2].label, "Copy 127.0.0.1:8080");
        assert_eq!(d[3].label, "Stop (cuts its connections)");
        // Stopped, and not allowed to start now: Start greyed with the reason (M12).
        f.forwards[0].stop = false;
        f.forwards[0].copy = None;
        f.forwards[0].start = Some(Err("Allow it in Edit session > Advanced SSH first"));
        let d = forward_detail_rows(&f, k);
        let start = d
            .iter()
            .find(|r| r.action == ForwardStart(k))
            .expect("Start");
        assert!(start.enabled.is_err());
        assert!(
            !d.iter()
                .any(|r| matches!(r.action, ForwardStop(_) | ForwardCopy(_)))
        );
        // Another generation (a reconnect since the menu opened): only Back and a line.
        let old = FwdKey {
            generation: 0,
            id: 7,
        };
        let d = forward_detail_rows(&f, old);
        assert_eq!(
            d.iter().map(|r| r.action).collect::<Vec<_>>(),
            vec![Back, ForwardInfo]
        );
        // Info lines (another tab's, system OpenSSH) open nothing.
        f.forwards = vec![FwdRow {
            key: None,
            ..fwd(1, "Forwarded by the tab \"db\"")
        }];
        assert_eq!(forward_rows(&f, 0)[1].action, ForwardInfo);
    }

    /// Issue #335 (Fable S2, B3): sixteen rules, a running proxy, a waiting PROD and Open Files folded in: every page
    /// keeps the cap; the proxy's own row is on the first page; every forward is reachable through "More ›"; Back
    /// from a page goes to the page before it, and from a forward to its own page.
    #[test]
    fn every_forward_is_reachable_within_the_cap() {
        let mut big = facts(TabKind::Remote);
        big.dropped = true;
        big.password = true;
        big.can_left = true;
        big.forwards = (1..=16).map(|i| fwd(i, &format!("L {i}"))).collect();
        let proxy = FwdKey {
            generation: 1,
            id: 99,
        };
        big.forwards.push(FwdRow {
            key: Some(proxy),
            proxy: true,
            ..fwd(99, "SOCKS proxy (this tab)")
        });
        big.forwards_waiting = true;
        big.proxy = None; // one is open
        assert!(rows(&big).len() <= MAX_ROWS);
        let mut seen = Vec::new();
        let mut from = 0;
        let mut pages = Vec::new();
        loop {
            let s = section_rows(&big, Section::Forwards(from));
            assert!(s.len() <= MAX_ROWS, "page {from}: {} rows", s.len());
            assert_eq!(s[0].action, Back);
            let mut keys: Vec<_> = s.iter().map(|r| r.key).filter(|k| !k.is_empty()).collect();
            let n = keys.len();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), n, "page {from}: unique keys");
            seen.extend(s.iter().filter_map(|r| match r.action {
                ForwardOpen(k) => Some(k),
                _ => None,
            }));
            pages.push(from);
            match s.iter().find_map(|r| match r.action {
                ForwardsPage(next) => Some(next),
                _ => None,
            }) {
                Some(next) => {
                    assert_eq!(action_for_key(&s, "n"), Some(ForwardsPage(next)));
                    from = next;
                }
                None => break,
            }
        }
        assert_eq!(pages, [0, 7, 14]);
        let first = forward_rows(&big, 0);
        assert_eq!(
            first[1].action, OpenFiles,
            "Open Files folded in: first page"
        );
        assert_eq!(first[2].action, ForwardOpen(proxy), "the proxy first");
        assert!(first.iter().any(|r| r.action == AllowNetworkForwards));
        assert!(
            !forward_rows(&big, 7)
                .iter()
                .any(|r| matches!(r.action, OpenFiles | AllowNetworkForwards))
        );
        let mut all: Vec<_> = big.forwards.iter().filter_map(|r| r.key).collect();
        all.sort_by_key(|k| k.id);
        seen.sort_by_key(|k| k.id);
        assert_eq!(seen, all, "every live forward has its controls");
        // Back: page by page, then the main menu; from a forward, its own page.
        assert_eq!(forwards_back(14), Some(7));
        assert_eq!(forwards_back(7), Some(0));
        assert_eq!(forwards_back(0), None);
        assert_eq!(forward_page_of(&big, proxy), 0);
        assert_eq!(
            forward_page_of(
                &big,
                FwdKey {
                    generation: 1,
                    id: 16
                }
            ),
            14
        );
        assert_eq!(
            forward_page_of(
                &big,
                FwdKey {
                    generation: 1,
                    id: 7
                }
            ),
            7
        );
        // A list that shrank since: a page past its end shows the last page.
        big.forwards.truncate(3);
        let shrunk = forward_rows(&big, 14);
        assert!(shrunk.iter().any(|r| r.action == AllowNetworkForwards));
        assert_eq!(
            shrunk,
            forward_rows(&big, 0),
            "the first page, Open Files included"
        );
        assert_eq!(shrunk[1].action, OpenFiles);
        // With no proxy open, the row that opens one is on the first page.
        big.proxy = Some(Ok(()));
        big.forwards = (1..=16).map(|i| fwd(i, &format!("L {i}"))).collect();
        let first = forward_rows(&big, 0);
        assert!(first.len() <= MAX_ROWS, "{}", first.len());
        assert_eq!(first.last().unwrap().action, OpenProxy);
    }

    /// Issue #335 (Fable S1, deviation 4): "Forwards ›" is on every built-in SSH tab now. The common connected tab
    /// (movable, other tabs open, no stored password, no saved forwards) keeps its Copy rows: Open Files folds into
    /// "Files and forwards ›" first. Pinned row by row.
    #[test]
    fn the_common_ssh_tab_keeps_its_copy_rows() {
        let mut f = facts(TabKind::Remote);
        f.can_left = true;
        f.can_right = true;
        f.proxy = Some(Ok(()));
        assert_eq!(
            actions(&f),
            [
                Reconnect,
                Duplicate,
                Rename,
                MoveMore,
                EditSession,
                ForwardsMore,
                SplitRight,
                CopyAddress,
                CopySsh,
                Disconnect,
                Close,
                CloseMore
            ]
        );
        assert_eq!(rows(&f)[5].label, "Files and forwards \u{203a}");
        assert_eq!(forward_rows(&f, 0)[1].action, OpenFiles);
        // Not movable within the strip (the only tab besides Hosts): the Move row stays (issue #342: Move tab to new
        // window), so Open Files still folds and the Copy rows stay.
        let mut alone = f.clone();
        alone.can_left = false;
        alone.can_right = false;
        let a = actions(&alone);
        assert!(!a.contains(&OpenFiles) && a.contains(&ForwardsMore) && a.contains(&CopyAddress));
        assert_eq!(actions(&alone), actions(&f));
        // With a stored password both fold: Files into Forwards, then Copy.
        f.password = true;
        let a = actions(&f);
        assert_eq!(a.len(), MAX_ROWS);
        assert!(a.contains(&CopyMore) && !a.contains(&OpenFiles));
        assert_eq!(
            section_rows(&f, Section::Copy)
                .iter()
                .map(|r| r.action)
                .collect::<Vec<_>>(),
            [Back, CopyAddress, CopySsh]
        );
    }

    /// Issue #335 (Fable M9, release gate): one press on PROD never opens the proxy; the second on the same pane does;
    /// arming another pane or nothing doesn't count.
    #[test]
    fn one_press_on_prod_never_opens_the_proxy() {
        use std::time::Duration;
        let later = PROXY_ARM_MIN + Duration::from_millis(1);
        assert_eq!(proxy_press(true, None, 7), ProxyPress::Arm);
        assert_eq!(proxy_press(true, Some((8, later)), 7), ProxyPress::Arm);
        assert_eq!(proxy_press(true, Some((7, later)), 7), ProxyPress::Open);
        assert_eq!(proxy_press(false, None, 7), ProxyPress::Open);
        // Fable B2: a double-click or a bounce is not a second decision.
        assert_eq!(
            proxy_press(true, Some((7, Duration::from_millis(50))), 7),
            ProxyPress::TooSoon
        );
        assert_eq!(
            proxy_press(true, Some((7, PROXY_ARM_MIN)), 7),
            ProxyPress::Open
        );
    }

    /// Issue #335 (Fable M9, M5): the proxy row shows for a tab with no saved forwards (quick connect), and its armed
    /// text replaces the label; greyed with the policy's reason when locked.
    #[test]
    fn the_proxy_row_shows_without_saved_forwards_and_arms() {
        let mut f = facts(TabKind::Remote);
        f.proxy = Some(Ok(()));
        assert!(actions(&f).contains(&ForwardsMore));
        let s = forward_rows(&f, 0);
        assert_eq!(s.last().unwrap().action, OpenProxy);
        assert_eq!(action_for_key(&s, "p"), Some(OpenProxy));
        f.proxy_armed = Some("PROD db: press again".into());
        assert_eq!(
            forward_rows(&f, 0).last().unwrap().label,
            "PROD db: press again"
        );
        f.proxy = Some(Err("locked"));
        assert_eq!(forward_rows(&f, 0).last().unwrap().enabled, Err("locked"));
        f.proxy = None;
        assert!(!actions(&f).contains(&ForwardsMore));
    }

    fn actions(f: &Facts) -> Vec<Action> {
        rows(f).iter().map(|r| r.action).collect()
    }

    /// Issue #360: a local tab offers "Open as administrator" right after Duplicate (greyed with the reason where
    /// this copy can't); remote, RDP, cold and tool tabs never do, and nothing shows it off Windows.
    #[test]
    fn only_a_local_tab_opens_as_administrator() {
        let local = Facts {
            admin: Some(Ok(())),
            ..facts(TabKind::Local)
        };
        let a = actions(&local);
        let at = a
            .iter()
            .position(|x| *x == Action::OpenAsAdmin)
            .expect("offered");
        assert_eq!(a[at - 1], Action::Duplicate);
        assert!(rows(&local).len() <= MAX_ROWS);
        assert_eq!(
            action_for_key(&rows(&local), "a"),
            Some(Action::OpenAsAdmin)
        );
        let greyed = rows(&Facts {
            admin: Some(Err("portable")),
            ..facts(TabKind::Local)
        });
        let r = greyed
            .iter()
            .find(|r| r.action == Action::OpenAsAdmin)
            .expect("shown");
        assert_eq!(r.enabled, Err("portable"));
        assert!(
            !actions(&facts(TabKind::Local)).contains(&Action::OpenAsAdmin),
            "None: hidden"
        );
        for kind in [
            TabKind::Remote,
            TabKind::Rdp,
            TabKind::Cold,
            TabKind::Tool,
            TabKind::Commander,
        ] {
            let f = Facts {
                admin: Some(Ok(())),
                ..facts(kind)
            };
            assert!(!actions(&f).contains(&Action::OpenAsAdmin), "{kind:?}");
        }
    }

    /// Issue #335: a tab whose session has forwards gets "Forwards ›" with Files' tools; the section lists each
    /// forward's state and, for a waiting PROD session, the one row that allows its network listeners. The fullest
    /// menu still keeps 12 rows (Open Files moves into the section, its shortcut unchanged).
    #[test]
    fn forwards_get_a_section_and_the_menu_keeps_its_cap() {
        let mut f = facts(TabKind::Remote);
        // With room in the menu (no other tabs: the Move row every tab has since issue #342 costs one), Open Files
        // stays beside the section row; the fullest menu below has other tabs again.
        f.others = 0;
        f.forwards = vec![FwdRow {
            key: None,
            ..fwd(1, "L 8080 → db:5432 · listening on 127.0.0.1:8080")
        }];
        let a = actions(&f);
        let at = a.iter().position(|x| *x == ForwardsMore).expect("row");
        assert_eq!(a[at - 1], OpenFiles);
        assert_eq!(a[at + 1], SplitRight);
        assert!(!actions(&facts(TabKind::Remote)).contains(&ForwardsMore));
        assert!(
            !actions(&Facts {
                forwards: f.forwards.clone(),
                ..facts(TabKind::Local)
            })
            .contains(&ForwardsMore)
        );
        let s = section_rows(&f, Section::Forwards(0));
        assert_eq!(
            s.iter().map(|r| r.action).collect::<Vec<_>>(),
            vec![Back, ForwardInfo]
        );
        assert!(s[1].label.contains("listening"));
        f.forwards_waiting = true;
        let s = forward_rows(&f, 0);
        assert_eq!(s.last().unwrap().action, AllowNetworkForwards);
        assert_eq!(action_for_key(&s, "a"), Some(AllowNetworkForwards));
        // The fullest menu.
        let mut full = f.clone();
        full.others = 3;
        full.dropped = true;
        full.password = true;
        full.can_left = true;
        let r = rows(&full);
        assert_eq!(
            r.len(),
            MAX_ROWS,
            "{:?}",
            r.iter().map(|r| &r.label).collect::<Vec<_>>()
        );
        assert!(!r.iter().any(|r| r.action == OpenFiles));
        assert!(r.iter().any(|r| r.label == "Files and forwards \u{203a}"));
        let s = forward_rows(&full, 0);
        assert_eq!(s[1].action, OpenFiles);
        assert_eq!(s[1].shortcut, key_of("a-files"));
        // Keys stay unique in every section.
        for sec in [Section::Main, Section::Forwards(0)] {
            let rows = section_rows(&full, sec);
            let mut keys: Vec<_> = rows
                .iter()
                .map(|r| r.key)
                .filter(|k| !k.is_empty())
                .collect();
            let n = keys.len();
            keys.sort();
            keys.dedup();
            assert_eq!(keys.len(), n, "{sec:?}");
        }
    }

    use Action::*;

    #[test]
    fn each_kind_gets_only_the_rows_it_can_do() {
        // A split SSH tab with one pane dropped and one live: the worst case.
        let mut ssh = facts(TabKind::Remote);
        ssh.dropped = true;
        assert_eq!(
            actions(&ssh),
            [
                Reconnect,
                Duplicate,
                Rename,
                MoveMore,
                EditSession,
                OpenFiles,
                SplitRight,
                CopyAddress,
                CopySsh,
                Disconnect,
                Close,
                CloseMore
            ]
        );
        // Telnet / serial: no Files, no SSH command; serial has no address either.
        let mut serial = facts(TabKind::Remote);
        serial.files = None;
        serial.ssh_command = None;
        serial.address = false;
        assert_eq!(
            actions(&serial),
            [
                Reconnect,
                Duplicate,
                Rename,
                MoveMore,
                EditSession,
                SplitRight,
                Disconnect,
                Close,
                CloseMore
            ]
        );
        // Nothing live (all dropped): no Disconnect.
        serial.live_remote = false;
        assert!(!actions(&serial).contains(&Disconnect));
        // A local shell has nothing to disconnect: Close tab is the same act.
        assert_eq!(
            actions(&facts(TabKind::Local)),
            [Duplicate, Rename, MoveMore, SplitRight, Close, CloseMore]
        );
        assert_eq!(
            actions(&facts(TabKind::Rdp)),
            [
                Reconnect,
                Rename,
                MoveMore,
                EditSession,
                CopyAddress,
                Disconnect,
                Close,
                CloseMore
            ]
        );
        // PROTO-107: with sound, one more row; the fullest RDP menu keeps the cap.
        let mut loud = facts(TabKind::Rdp);
        loud.muted = Some(false);
        loud.password = true;
        assert!(!actions(&loud).contains(&StopSharing));
        loud.sharing = true;
        let r = rows(&loud);
        assert!(r.len() <= MAX_ROWS);
        assert_eq!(action_for_key(&r, "f"), Some(StopSharing));
        assert!(!actions(&loud).contains(&TypeClipboard));
        loud.typing = true;
        let r = rows(&loud);
        assert!(r.len() <= MAX_ROWS);
        assert_eq!(action_for_key(&r, "k"), Some(TypeClipboard));
        assert!(
            TypeClipboard.activates(),
            "it types into the tab on the screen"
        );
        assert!(StopSharing.activates(), "it may ask for a second press");
        assert_eq!(action_for_key(&r, "u"), Some(ToggleMute));
        let label = |f: &Facts| {
            let r = rows(f);
            let r = r.iter().find(|r| r.action == ToggleMute);
            r.map(|r| r.label.clone())
        };
        assert_eq!(label(&loud).as_deref(), Some("Mute sound"));
        loud.muted = Some(true);
        assert_eq!(label(&loud).as_deref(), Some("Unmute sound"));
        loud.kind = TabKind::Remote;
        assert_eq!(label(&loud), None);
        assert!(
            !ToggleMute.activates(),
            "a background tab is muted where it is"
        );
        // On its sign-in card there is nothing to reconnect; an ended desktop goes there (issue #475).
        let mut rdp = facts(TabKind::Rdp);
        rdp.live_remote = false;
        assert_eq!(actions(&rdp)[0], Rename);
        rdp.dropped = true;
        assert_eq!(actions(&rdp)[0], Reconnect);
        assert!(!actions(&rdp).contains(&Disconnect));
        for k in [TabKind::Commander, TabKind::Tool] {
            // Pin, group or move tab ›: the window moves, greyed with the reason (issue #342: only terminal tabs move).
            assert_eq!(actions(&facts(k)), [MoveMore, Close, CloseMore], "{k:?}");
        }
    }

    /// "Change saved password…" only for a tab whose saved session has a stored login password (SSH, Telnet, serial,
    /// RDP, a cold tab), next to Edit session; never more than 12 rows: the Copy rows fold into a section then.
    #[test]
    fn change_saved_password_shows_only_with_a_stored_password() {
        for k in [TabKind::Remote, TabKind::Rdp, TabKind::Cold] {
            let mut f = facts(k);
            assert!(!actions(&f).contains(&ChangePassword), "{k:?}");
            f.password = true;
            let a = actions(&f);
            let at = a
                .iter()
                .position(|x| *x == ChangePassword)
                .expect("offered");
            assert_eq!(a[at - 1], EditSession, "{k:?}: right after Edit session");
            assert_eq!(action_for_key(&rows(&f), "p"), Some(ChangePassword));
            assert!(ChangePassword.activates());
        }
        for k in [TabKind::Local, TabKind::Commander, TabKind::Tool] {
            let mut f = facts(k);
            f.password = true;
            assert!(!actions(&f).contains(&ChangePassword), "{k:?}");
        }
        // The fullest SSH tab (dropped, movable, a stored password): 12 rows, Copy folded into its section.
        let mut ssh = facts(TabKind::Remote);
        ssh.dropped = true;
        ssh.can_left = true;
        ssh.password = true;
        let r = rows(&ssh);
        assert_eq!(r.len(), MAX_ROWS);
        let a = actions(&ssh);
        assert!(a.contains(&CopyMore) && !a.contains(&CopyAddress) && !a.contains(&CopySsh));
        let copy: Vec<Action> = section_rows(&ssh, Section::Copy)
            .iter()
            .map(|r| r.action)
            .collect();
        assert_eq!(copy, [Back, CopyAddress, CopySsh]);
        // Without the password row the same tab keeps its Copy rows where they were.
        ssh.password = false;
        let a = actions(&ssh);
        assert!(a.contains(&CopyAddress) && a.contains(&CopySsh) && !a.contains(&CopyMore));
    }

    #[test]
    fn the_close_section_lists_others_left_and_right_and_hides_empty_ones() {
        let f = facts(TabKind::Remote);
        let a: Vec<Action> = close_rows(&f).iter().map(|r| r.action).collect();
        assert_eq!(a, [Back, CloseOthers, CloseLeft, CloseRight]);
        assert_eq!(close_rows(&f)[2].label, "Close tabs to the left (1)");
        let mut first = f.clone();
        first.left = 0;
        let a: Vec<Action> = close_rows(&first).iter().map(|r| r.action).collect();
        assert_eq!(a, [Back, CloseOthers, CloseRight]);
        // Only tab besides Hosts: no section at all.
        let mut alone = f;
        alone.others = 0;
        alone.left = 0;
        alone.right = 0;
        assert!(!actions(&alone).contains(&CloseMore));
        let keys: Vec<&str> = close_rows(&facts(TabKind::Tool))
            .iter()
            .map(|r| r.key)
            .collect();
        assert_eq!(keys, ["b", "o", "l", "t"]);
    }

    #[test]
    fn no_kind_exceeds_twelve_rows_and_access_keys_are_unique() {
        for k in [
            TabKind::Local,
            TabKind::Remote,
            TabKind::Rdp,
            TabKind::Commander,
            TabKind::Tool,
        ] {
            let mut f = facts(k);
            f.dropped = true;
            f.can_left = true;
            f.can_right = true;
            f.password = true;
            let r = rows(&f);
            assert!(r.len() <= MAX_ROWS, "{k:?}: {} rows", r.len());
            let mut keys: Vec<&str> = r.iter().map(|r| r.key).collect();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), r.len(), "{k:?}: duplicate access key");
            // Groups only ever go forward (separators between them), and Close is last-group.
            assert!(r.windows(2).all(|w| w[0].group <= w[1].group));
            assert_eq!(
                r.iter().find(|r| r.action == Close).map(|r| r.group),
                Some(5)
            );
        }
        let s = strip_rows(0, None);
        let mut want = vec![NewLocal, NewSession, Connect, ReopenClosed];
        want.retain(|a| !(crate::edition::STORE && *a == NewLocal));
        assert_eq!(s.iter().map(|r| r.action).collect::<Vec<_>>(), want);
        let mut keys: Vec<&str> = s.iter().map(|r| r.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), s.len(), "strip: duplicate access key");
    }

    #[test]
    fn state_greys_with_a_reason_and_kind_hides() {
        let mut f = facts(TabKind::Remote);
        f.duplicate = Err("A serial port can only be open in one tab");
        f.edit = Err("Not a saved session");
        f.ssh_command = Some(Err("bad"));
        let r = rows(&f);
        let get = |a| r.iter().find(|x| x.action == a).unwrap();
        assert!(get(Duplicate).enabled.is_err());
        assert!(get(EditSession).enabled.is_err());
        assert!(get(CopySsh).enabled.is_err());
        // A greyed row's key does nothing.
        assert_eq!(action_for_key(&r, "d"), None);
        assert_eq!(action_for_key(&r, "c"), Some(Close));
        // RC1 S5.04: nothing dropped greys Reconnect with the reason; it is never hidden on a remote tab.
        assert_eq!(get(Reconnect).enabled, Err(nothing_dropped()));
        assert_eq!(
            rows(&f)[0].action,
            Reconnect,
            "first, where it is when dropped"
        );
        assert_eq!(
            action_for_key(&r, "r"),
            None,
            "a greyed row's key does nothing"
        );
        f.dropped = true;
        assert_eq!(action_for_key(&rows(&f), "r"), Some(Reconnect));
        f.dropped = false;
        // A local shell that is still running has nothing to reconnect: no row.
        assert!(!actions(&facts(TabKind::Local)).contains(&Reconnect));
        // Nothing to close beyond this tab: the section is hidden, not greyed.
        f.others = 0;
        f.left = 0;
        f.right = 0;
        let a = actions(&f);
        assert!(!a.contains(&CloseMore));
    }

    /// RC1 S5.04: the strip menu offers Reopen closed tab, greyed with the reason until a tab was closed; the
    /// history keeps the newest [`CLOSED_MAX`] and gives back the newest first.
    #[test]
    fn reopen_closed_tab_is_offered_and_remembers_the_newest() {
        let row = |n: usize| {
            strip_rows(n, None)
                .into_iter()
                .find(|r| r.action == ReopenClosed)
                .expect("Reopen closed tab row")
        };
        assert_eq!(row(0).enabled, Err(nothing_closed()));
        assert_eq!(action_for_key(&strip_rows(0, None), "r"), None);
        assert_eq!(row(1).enabled, Ok(()));
        assert_eq!(
            action_for_key(&strip_rows(1, None), "r"),
            Some(ReopenClosed)
        );
        let mut stack = Vec::new();
        for i in 0..CLOSED_MAX + 3 {
            remember_closed(&mut stack, i);
        }
        assert_eq!(stack.len(), CLOSED_MAX);
        assert_eq!(stack.pop(), Some(CLOSED_MAX + 2), "newest first");
        assert_eq!(stack.first(), Some(&3), "the oldest were forgotten");
    }

    #[test]
    fn moving_keeps_the_active_tab_active_and_keys_with_their_tabs() {
        // Keys stand for tabs; `keep` is the active index.
        let start = vec![0u64, 10, 20, 30, 40];
        for (from, to, keep, want_order, want_keep) in [
            (1, 3, 1, vec![0, 20, 30, 10, 40], 3), // the active tab itself moves
            (1, 3, 2, vec![0, 20, 30, 10, 40], 1), // active shifts left
            (3, 1, 2, vec![0, 30, 10, 20, 40], 3), // active shifts right
            (1, 2, 4, vec![0, 20, 10, 30, 40], 4), // outside the range: unchanged
            (4, 1, 0, vec![0, 40, 10, 20, 30], 0), // Hosts (0) stays active and first
        ] {
            let mut v = start.clone();
            let k = move_item(&mut v, from, to, keep);
            assert_eq!(v, want_order, "{from}->{to}");
            assert_eq!(k, want_keep, "{from}->{to} keep {keep}");
            assert_eq!(v[k], start[keep], "the same tab is active");
        }
        // Identity-based targets: a menu or close sheet captured key 20 still finds it after the move.
        let mut v = start.clone();
        move_item(&mut v, 1, 4, 0);
        assert_eq!(resolve(&[20], &v), [1]);
    }

    /// APP-126: pin and group in the tab's menu, and the menu of a group's label; each within the cap, every key once.
    #[test]
    fn the_group_menus() {
        let mut f = facts(TabKind::Remote);
        assert_eq!(move_rows(&f)[1].label, "Pin tab");
        f.pinned = true;
        assert_eq!(move_rows(&f)[1].label, "Unpin tab");
        f.group = Some("Core".into());
        f.groups = (0..20).map(|i| format!("g{i}")).collect();
        let rows = group_rows(&f);
        assert!(rows.len() <= MAX_ROWS);
        assert_eq!(
            rows[..4].iter().map(|r| r.action).collect::<Vec<_>>(),
            [Back, NewGroup, LeaveGroup, JoinGroup(0)]
        );
        assert!(rows[2].label.contains("Core") && rows[3].label.contains("g0"));
        let g = GroupFacts {
            folded: true,
            tabs: 3,
            colour: myxterm_tab_groups::Colour::Green,
            can_left: true,
            can_right: true,
        };
        let main = label_rows(&g, Section::Main);
        assert_eq!(main[0].label, "Unfold group");
        assert!(main.last().is_some_and(|r| r.label.contains('3')));
        let colours = label_rows(&g, Section::Colour);
        assert_eq!(colours.len(), 1 + myxterm_tab_groups::Colour::ALL.len());
        assert_eq!(colours[3].label, "\u{2713} Green");
        for rows in [rows, main, colours] {
            let mut keys: Vec<&str> = rows.iter().map(|r| r.key).collect();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), rows.len());
        }
    }

    #[test]
    fn the_move_section_and_its_shortcuts() {
        let mut f = facts(TabKind::Remote);
        // Issue #342 step 2b: the section is always there; with nowhere to go in the strip it has the window move.
        assert!(actions(&f).contains(&MoveMore));
        assert_eq!(
            move_rows(&f).iter().map(|r| r.action).collect::<Vec<_>>(),
            [Back, TogglePin, GroupMore, ToNewWindow]
        );
        f.can_left = true;
        f.can_right = true;
        let r = move_rows(&f);
        assert_eq!(
            r.iter().map(|r| r.action).collect::<Vec<_>>(),
            [Back, TogglePin, GroupMore, MoveLeft, MoveRight, ToNewWindow]
        );
        assert_eq!(r[3].shortcut, key_of("a-tab-left"));
        assert_eq!(r[5].shortcut, key_of("a-tab-new-window"));
        f.active = false;
        assert!(move_rows(&f).iter().all(|r| r.shortcut.is_none()));
        f.can_right = false;
        assert_eq!(move_rows(&f).len(), 5);
        // In a detached window: back to the main window too. A tab that can't move has both greyed, with the reason.
        f.main_window = Some(Ok(()));
        assert!(move_rows(&f).iter().any(|r| r.action == ToMainWindow));
        f.new_window = Err("why");
        f.main_window = Some(Err("why"));
        for a in [ToNewWindow, ToMainWindow] {
            let r = move_rows(&f)
                .into_iter()
                .find(|r| r.action == a)
                .expect("row");
            assert_eq!(r.enabled, Err("why"), "{a:?}");
        }
        if crate::platform::IS_MAC {
            assert_eq!(crate::keybinds::label("a-tab-new-window"), "⌘⌥N");
        } else {
            assert_eq!(
                crate::keybinds::label("a-tab-new-window"),
                "",
                "Windows and Linux: no chord, the palette and the tab menu"
            );
        }
        // The section stays within MAX_ROWS with the most joins.
        let mut full = facts(TabKind::Remote);
        full.can_left = true;
        full.can_right = true;
        full.panes = 2;
        full.main_window = Some(Ok(()));
        full.join_targets = (0..JOIN_ROWS).map(|i| (format!("t{i}"), Ok(()))).collect();
        assert!(move_rows(&full).len() <= MAX_ROWS);
        if crate::platform::IS_MAC {
            assert_eq!(
                (
                    crate::keybinds::label("a-tab-left"),
                    crate::keybinds::label("a-tab-right")
                ),
                ("⌘⇧←", "⌘⇧→")
            );
        } else {
            assert_eq!(
                (
                    crate::keybinds::label("a-tab-left"),
                    crate::keybinds::label("a-tab-right")
                ),
                ("Ctrl+Alt+PgUp", "Ctrl+Alt+PgDn")
            );
        }
        let cmds = crate::palette::commands();
        assert!(
            cmds.iter()
                .any(|c| c.id == "a-tab-left" && c.shortcut == crate::keybinds::label("a-tab-left"))
        );
        assert!(
            cmds.iter()
                .any(|c| c.id == "a-tab-right"
                    && c.shortcut == crate::keybinds::label("a-tab-right"))
        );
        // Every row still fits: worst case with the Move row.
        let mut worst = facts(TabKind::Remote);
        worst.dropped = true;
        worst.can_left = true;
        assert_eq!(rows(&worst).len(), 12);
    }

    #[test]
    fn rename_has_a_shortcut_that_works_anywhere_on_each_os() {
        let f = facts(TabKind::Remote);
        let r = rows(&f);
        let rename = r.iter().find(|r| r.action == Rename).unwrap();
        assert_eq!(rename.shortcut, key_of("a-rename-tab"));
        if crate::platform::IS_MAC {
            assert_eq!(crate::keybinds::label("a-rename-tab"), "⌘⇧R");
        } else {
            assert_eq!(crate::keybinds::label("a-rename-tab"), "Ctrl+Shift+F2");
        }
        let cmds = crate::palette::commands();
        assert!(cmds.iter().any(
            |c| c.id == "a-rename-tab" && c.shortcut == crate::keybinds::label("a-rename-tab")
        ));
    }

    #[test]
    fn shortcuts_show_only_on_the_active_tab() {
        let mut f = facts(TabKind::Remote);
        assert!(rows(&f).iter().any(|r| r.shortcut.is_some()));
        f.active = false;
        assert!(rows(&f).iter().all(|r| r.shortcut.is_none()));
        assert!(
            strip_rows(1, None)
                .iter()
                .filter(|r| !matches!(r.action, Connect | ReopenClosed))
                .all(|r| r.shortcut.is_some())
        );
    }

    #[test]
    fn background_actions_activate_only_when_the_result_is_on_the_tab() {
        for a in [Reconnect, Rename, EditSession, OpenFiles, SplitRight] {
            assert!(a.activates(), "{a:?}");
        }
        for a in [
            CopyAddress,
            CopySsh,
            Disconnect,
            Close,
            CloseOthers,
            CloseLeft,
            CloseRight,
            Duplicate,
        ] {
            assert!(!a.activates(), "{a:?}");
        }
    }

    #[test]
    fn close_others_and_right_skip_hosts_and_the_tab_itself() {
        // [Hosts, a, b, c, d]
        let home = |j: usize| j == 0;
        assert_eq!(others(5, 2, home), vec![1, 3, 4]);
        assert_eq!(right_of(5, 2, home), vec![3, 4]);
        assert_eq!(right_of(5, 4, home), Vec::<usize>::new());
        assert_eq!(others(2, 1, home), Vec::<usize>::new());
        assert_eq!(left_of(5, 2, home), vec![1]);
        assert_eq!(
            left_of(5, 1, home),
            Vec::<usize>::new(),
            "Hosts never closes"
        );
        assert_eq!(left_of(5, 4, home), vec![1, 2, 3]);
        assert_eq!(left_of(5, 2, |j| j == 3), vec![0, 1]);
        assert_eq!(left_of(3, 9, home), vec![1, 2]);
        // Hosts anywhere (never closed by a bulk close).
        let home3 = |j: usize| j == 3;
        assert_eq!(others(5, 0, home3), vec![1, 2, 4]);
        assert_eq!(right_of(5, 1, home3), vec![2, 4]);
        assert_eq!(right_of(1, usize::MAX, home), Vec::<usize>::new());
    }

    #[test]
    fn a_captured_target_never_shifts_to_another_tab() {
        // Menu opened on "c" (key 30) at index 3; "Close tabs to the right" captured d, e.
        let before = [0, 10, 20, 30, 40, 50];
        let target = [30];
        let right: Vec<u64> = right_of(before.len(), 3, |j| j == 0)
            .iter()
            .map(|&i| before[i])
            .collect();
        assert_eq!(right, [40, 50]);
        // A tab opens before it (Commander inserts mid-list) and another closes.
        let now = [0, 10, 15, 30, 50];
        assert_eq!(resolve(&target, &now), [3]);
        assert_eq!(
            resolve(&right, &now),
            [4],
            "the closed tab is skipped, never replaced"
        );
        // The target itself closed: nothing runs.
        assert_eq!(resolve(&target, &[0, 10, 20]), Vec::<usize>::new());
    }

    #[test]
    fn rename_is_cleaned_capped_and_empty_restores() {
        assert_eq!(custom_title("  web 1 "), Some("web 1".into()));
        assert_eq!(custom_title("   "), None);
        assert_eq!(custom_title(""), None);
        assert_eq!(custom_title("a\u{1b}[31mb\nc"), Some("a[31mbc".into()));
        let long = "x".repeat(200);
        assert_eq!(custom_title(&long).unwrap().chars().count(), MAX_TITLE);
    }

    #[test]
    fn ssh_command_is_built_from_validated_fields_and_quoted() {
        assert_eq!(
            ssh_command(Some("root"), "db1.lab", None, None).unwrap(),
            "ssh root@db1.lab"
        );
        assert_eq!(ssh_command(None, "db1", Some(22), None).unwrap(), "ssh db1");
        assert_eq!(
            ssh_command(
                Some("ops"),
                "10.0.0.5",
                Some(2222),
                Some("jump1, admin@jump2:2200")
            )
            .unwrap(),
            "ssh -p 2222 -J jump1,admin@jump2:2200 ops@10.0.0.5"
        );
        // A user name with `@` (issue #261): OpenSSH splits the destination at the last `@`.
        assert_eq!(
            ssh_command(Some("a@b.com"), "h", None, Some("admin@target@jump")).unwrap(),
            "ssh -J admin@target@jump a@b.com@h"
        );
        // DOMAIN\user is legal and gets quoted.
        assert_eq!(
            ssh_command(Some("CORP\\ann"), "h", None, None).unwrap(),
            "ssh 'CORP\\ann@h'"
        );
        // Hostile fields never reach the clipboard.
        for (u, h, j) in [
            (None, "$(bad)", None),
            (None, "-oProxyCommand=x", None),
            (None, "a;b", None),
            (Some("x`id`"), "h", None),
            (Some("-l"), "h", None),
            (None, "h", Some("j;rm")),
            (None, "h", Some("-oProxyCommand=x")),
            (None, "h", Some("u@$(x)")),
            (None, "h", Some("j:notaport")),
            (None, "h c", None),
        ] {
            assert!(ssh_command(u, h, None, j).is_err(), "{u:?} {h} {j:?}");
        }
    }

    #[test]
    fn a_duplicated_local_shell_starts_in_its_directory_when_it_exists_here() {
        let tmp = std::env::temp_dir();
        let tmp = tmp.to_str().unwrap();
        assert_eq!(local_dir(Some(tmp)), Some(std::path::PathBuf::from(tmp)));
        assert_eq!(local_dir(Some("/no/such/dir/myxterm-test")), None);
        assert_eq!(local_dir(Some("relative/dir")), None);
        assert_eq!(local_dir(Some("")), None);
        assert_eq!(local_dir(None), None);
    }

    #[test]
    fn host_only_drops_user_and_port() {
        assert_eq!(host_only("root@db1:2222"), "db1");
        assert_eq!(host_only("db1"), "db1");
        assert_eq!(host_only("u@[fe80::1]:22"), "fe80::1");
        assert_eq!(host_only("fe80::1"), "fe80::1");
        assert_eq!(host_only("10.0.0.1:3389"), "10.0.0.1");
    }
}
