//! The app's shortcuts: one table of every command that can have one ([`defs`]), the user's changes to it (`keys.toml`,
//! logic in `myxterm_keymap`), the key bindings made from both, and the text every place shows for a shortcut
//! ([`label`], [`caps`]). Nothing else spells a shortcut out, so what is shown and what is bound can't differ.

use crate::*;
use gpui::{App, KeyBinding, NoAction};
use myxterm_keymap::{Chord, Command, Error, Keymap};
use myxterm_l10n::{tr, trn};
use myxterm_paths::store::{self, Fingerprint, OnDisk};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, RwLock};

/// Where Ctrl+PgUp / Ctrl+PgDn belong to the program (issue #201, see `terminal_view::CTRL_PAGE_TO_PROGRAM`).
const CTRL_PAGE_PROGRAM: &str = "Terminal && ctrl_page_to_program"; // l10n: not-ui key context
/// Where Alt+1…Alt+9 belong to the program (issue #463, see `terminal_view::ALT_DIGITS_TO_PROGRAM`).
const ALT_DIGITS_PROGRAM: &str = "Terminal && alt_digits_to_program"; // l10n: not-ui key context
/// Tab moves between controls everywhere except where Tab is input (terminal, text fields, file list). Secret fields
/// count as text fields: Tab there goes to the form around them, as from the field above (BUG-074). A card that walks
/// its own buttons in its key handler has the context [`CARD_KEYS`] (BUG-234).
const CONTROLS: &str = "Workspace && !Terminal && !TextInput && !SecureInput && !FilesList && !FindBar && !UpdateSheet && !CardKeys"; // l10n: not-ui key context

/// The key context of a card or sheet whose key handler moves between its buttons: Tab reaches the handler there. As a
/// binding Tab runs before every key handler and moved the focus out of the card.
pub(crate) const CARD_KEYS: &str = "CardKeys"; // l10n: not-ui key context

/// The root's key context while "Shift+arrow keys switch tabs and scroll" is on.
pub(crate) const SHIFT_ARROWS: &str = "ShiftArrows"; // l10n: not-ui key context
/// Where the keys work then: never in a field, also not in one that does nothing with them, nor in the session list,
/// where they move long names. A web page may have a field anywhere, and in copy mode every key is copy mode's.
const SHIFT_ARROW_KEYS: &str = "ShiftArrows && !TextInput && !SecureInput && !FindBar && !SessionTree && !WebTab && !copy_mode"; // l10n: not-ui key context

/// Keeps a command's chords out of some places. Not a [`Command::place`]: the command still counts as working
/// everywhere, so nothing else gets its chord.
#[derive(Clone, Copy)]
enum Guard {
    None,
    /// Every chord of the command.
    All(&'static str),
    /// Its default chords. One the user picks is no key a program needs ([`myxterm_keymap::refused`]), so it needs none.
    Defaults(&'static str),
    /// The same, on Windows and Linux only.
    OtherDefaults(&'static str),
}

/// One command that can have a shortcut.
pub(crate) struct Def {
    /// Its name in `keys.toml`: never changed once released.
    pub id: &'static str,
    /// Its row in [`palette::commands`]; "" for the few that aren't there ([`extra`] names them).
    pub cmd: &'static str,
    mac: &'static [&'static str],
    other: &'static [&'static str],
    /// The key context it works in, "" = everywhere.
    pub place: &'static str,
    guard: Guard,
    bind: fn(&'static str, Option<&str>) -> KeyBinding,
}

impl Def {
    /// The action it runs, by name.
    #[cfg(test)]
    pub fn action(&self) -> &'static str {
        (self.bind)("f12", None).action().name()
    }
}

macro_rules! def {
    ($id:literal, $cmd:literal, $mac:expr, $other:expr, $action:expr) => {
        def!($id, $cmd, $mac, $other, $action, "", Guard::None)
    };
    ($id:literal, $cmd:literal, $mac:expr, $other:expr, $action:expr, $place:expr) => {
        def!($id, $cmd, $mac, $other, $action, $place, Guard::None)
    };
    ($id:literal, $cmd:literal, $mac:expr, $other:expr, $action:expr, $place:expr, $guard:expr) => {
        Def {
            id: $id,
            cmd: $cmd,
            mac: &$mac,
            other: &$other,
            place: $place,
            guard: $guard,
            bind: |k, c| KeyBinding::new(k, $action, c),
        }
    };
}

/// The commands of macOS (`mac`) or of Windows and Linux.
///
/// macOS: ⌘ shortcuts. Windows/Linux: Ctrl+Shift (plain Ctrl+letter belongs to the shell), like Windows Terminal. A chord
/// that types text, or that a program in a terminal needs, is no default (`myxterm_keymap::refused` keeps users to that,
/// too); the exceptions below say why. Where a command has more than one chord the first is the one shown.
pub(crate) fn defs(mac: bool) -> &'static [Def] {
    static MAC: LazyLock<Vec<Def>> = LazyLock::new(|| table(true));
    static OTHER: LazyLock<Vec<Def>> = LazyLock::new(|| table(false));
    if mac { &MAC } else { &OTHER }
}

fn table(mac: bool) -> Vec<Def> {
    table_of(crate::edition::STORE, mac)
}

#[rustfmt::skip]
pub(crate) fn table_of(store: bool, mac: bool) -> Vec<Def> {
    const TREE: &str = "SessionTree";
    const TERMINAL: &str = "Terminal"; // l10n: not-ui key context
    const WEB: &str = "WebTab";
    let mut v = vec![
        // Session menu.
        def!("new-session", "a-new", ["cmd-n"], ["ctrl-shift-n"], NewSession),
        def!("connect", "a-connect", [], [], QuickConnect),
        def!("new-local-terminal", "a-local", ["cmd-t"], ["ctrl-shift-t"], NewTab),
        def!("go-to-hosts", "a-hosts", ["cmd-shift-h"], ["ctrl-shift-h"], ShowHosts),
        def!("edit-session", "a-edit", ["cmd-e"], ["ctrl-shift-e"], EditSession),
        // SFTP-110: the selected SSH session's files, this one time without a terminal.
        def!("open-files-only", "a-files-only", [], [], OpenFilesOnly),
        def!("open-selected-in-split", "a-open-split", [], [], OpenSelectionSplit),
        def!("open-selected-shared-input", "a-open-shared", [], [], OpenSelectionShared),
        def!("duplicate-session", "a-dup", [], [], DuplicateSession),
        // Shift+F10, not in a terminal: there it is the program's key (ESC [21;2~, S14.02); the tab's menu stays on the
        // tab itself, the tree and "Tab actions…" in the palette. Not in a text field: there it is the field's own menu
        // (issue #332).
        def!("session-actions", "a-actions", ["shift-f10"], ["shift-f10"], SessionActions, "", Guard::Defaults("!Terminal && !TextInput")), // l10n: not-ui key context
        def!("import-mobaxterm", "a-imp-moba", [], [], ImportMobaXterm),
        def!("import-putty", "a-imp-putty", [], [], ImportPutty),
        def!("import-securecrt", "a-imp-crt", [], [], ImportSecureCrt),
        def!("import-xshell", "a-imp-xsh", [], [], ImportXshell),
        def!("import-windterm", "a-imp-windterm", [], [], ImportWindTerm),
        def!("external-tools", "a-external-tools", [], [], ExternalTools),
        def!("desktop-shortcut", "a-desktop-shortcut", [], [], DesktopShortcut),
        def!("folder-menu", "a-folder-menu", [], [], FolderMenu),
        def!("link-programs", "a-link-programs", [], [], LinkPrograms),
        def!("add-many-sessions", "a-add-many", [], [], AddMany),
        def!("import-csv", "a-imp-csv", [], [], ImportCsv),
        def!("import-other", "a-imp-other", [], [], ImportOther),
        def!("export-csv", "a-exp-csv", [], [], ExportCsv),
        def!("recently-deleted", "a-deleted", [], [], RecentlyDeleted),
        def!("check-hosts", "a-reach", [], [], CheckHosts),
        def!("reconnect", "a-reconnect", [], [], ReconnectDropped),
        def!("reconnect-all", "a-reconnect-all", [], [], ReconnectAllDropped),
        def!("close-tab", "a-close", ["cmd-w"], ["ctrl-shift-w"], CloseTab),
        def!("quit", "", ["cmd-q"], ["ctrl-shift-q"], Quit),
        // Edit menu. Shift+Insert / Ctrl+Insert: the Linux and Windows terminal conventions for the clipboard.
        def!("copy", "a-copy", ["cmd-c"], ["ctrl-shift-c", "ctrl-insert"], Copy),
        def!("paste", "a-paste", ["cmd-v"], ["ctrl-shift-v", "shift-insert"], Paste),
        def!("find", "a-find", ["cmd-f"], ["ctrl-shift-f"], Find),
        def!("save-output", "a-save-out", [], [], SaveOutput),
        def!("save-output-html", "a-save-html", [], [], SaveOutputHtml),
        def!("save-screen", "a-save-screen", [], [], SaveScreen),
        def!("save-output-ansi", "a-save-ansi", [], [], SaveOutputAnsi),
        def!("save-selection", "a-save-selection", [], [], SaveSelection),
        // Shell-integration prompts (TERM-010): ⌘↑/⌘↓ like Terminal.app and iTerm2; Ctrl+Shift+PgUp/PgDn elsewhere
        // (Ghostty's choice: Ctrl+Shift+↑/↓ scroll by line in Windows Terminal and GNOME Terminal; Ctrl+PgUp/PgDn
        // switch tabs here).
        def!("previous-prompt", "a-prev-prompt", ["cmd-up"], ["ctrl-shift-pageup"], PrevPrompt, TERMINAL),
        def!("next-prompt", "a-next-prompt", ["cmd-down"], ["ctrl-shift-pagedown"], NextPrompt, TERMINAL),
        def!("copy-last-output", "a-copy-output", [], [], CopyLastOutput),
        def!(
            "copy-command-output",
            "a-copy-command",
            [],
            [],
            CopyCommandAndOutput
        ),
        def!("line-times", "a-line-times", [], [], ToggleLineTimes),
        def!("copy-with-line-times", "a-copy-times", [], [], CopyWithTimes),
        // Only while the pane doesn't wrap long lines (TERM-146): otherwise the chords go to the program as before. Off
        // macOS no arrows: Ctrl+Shift+←/→ select words in shells.
        def!("long-lines", "a-long-lines", [], [], ToggleLongLines),
        def!("scroll-left", "a-scroll-left", ["cmd-alt-left"], ["ctrl-shift-home"], ScrollLeft, TERMINAL, Guard::Defaults("Terminal && long_lines")), // l10n: not-ui key context
        def!("scroll-right", "a-scroll-right", ["cmd-alt-right"], ["ctrl-shift-end"], ScrollRight, TERMINAL, Guard::Defaults("Terminal && long_lines")), // l10n: not-ui key context
        // TERM-147: only while suggestions are on; else the program gets the key.
        def!("suggest-command", "a-suggest", ["cmd-j"], ["ctrl-shift-j"], SuggestCommand, "", Guard::All("Terminal && command_suggestions")), // l10n: not-ui key context
        def!("tell-when-quiet", "a-quiet", [], [], ToggleQuietWatch),
        def!("links-on-screen", "a-links", [], [], FocusLinks),
        def!("clear-scrollback", "a-clear", ["cmd-shift-k"], ["ctrl-alt-k"], ClearScrollback),
        // UI_SPEC §6: the box is ⌘K / Ctrl+Shift+K; ⌘O and ⌘⇧P stay as aliases (design review R3 P4: one box).
        def!("search-or-connect", "a-palette", ["cmd-k", "cmd-o", "cmd-shift-p"], ["ctrl-shift-k", "ctrl-shift-o", "ctrl-shift-p"], OpenPalette),
        // Move the active tab (UI_SPEC §18: the keyboard route of dragging a tab). Not in text fields, where ⌘⇧←/→
        // select to the line's ends, nor in secret fields (no tab moves while a password is typed). Off macOS
        // Ctrl+Alt+PgUp/PgDn: Ctrl+Shift+PgUp/PgDn are the terminal's prompt jumps (TERM-010), Ctrl+Shift+←/→ select
        // words in shells (PSReadLine) and editors, and Alt+Shift switches the layout (BUG-048). PgUp/PgDn type no
        // character, so the chord is no AltGr key either.
        def!("move-tab-left", "a-tab-left", ["cmd-shift-left"], ["ctrl-alt-pageup"], MoveTabLeft, "", Guard::All("Workspace && !TextInput && !SecureInput")), // l10n: not-ui key context
        def!("move-tab-right", "a-tab-right", ["cmd-shift-right"], ["ctrl-alt-pagedown"], MoveTabRight, "", Guard::All("Workspace && !TextInput && !SecureInput")), // l10n: not-ui key context
        def!("duplicate-tab", "a-tab-dup", [], [], DuplicateTab),
        def!("duplicate-tab-new-sign-in", "a-tab-dup-new", [], [], DuplicateTabNewSignIn),
        def!("tmux-sessions", "a-tmux", [], [], TmuxSessions),
        def!("screen-sessions", "a-screen", [], [], ScreenSessions),
        def!("tmux-zoom", "a-tmux-zoom", [], [], TmuxZoom),
        def!("tmux-end-window", "a-tmux-end", [], [], TmuxEndWindow),
        def!("serial-lines", "a-serial-lines", [], [], SerialLines),
        def!("paste-history", "a-paste-history", [], [], PasteHistory),
        def!("compose-text", "a-compose", [], [], ComposeText),
        def!("containers", "a-containers", [], [], HostContainers),
        def!("hyperv", "a-hyperv", [], [], HostMachines),
        def!("processes", "a-processes", [], [], HostProcesses),
        def!("container-stock", "a-stock", [], [], HostStock),
        def!("kube", "a-kube", [], [], KubePods),
        def!("tailnet", "a-tailnet", [], [], TailnetDevices),
        def!("virt", "a-virt", [], [], VirtualMachines),
        def!("connection-details", "a-conn-details", [], [], ConnectionDetails),
        def!("terminal-colours", "a-term-scheme", [], [], TerminalColours),
        // View menu. Issue #337: the platforms' own full-screen keys. F11 is the one F-key an app takes off macOS
        // (Windows Terminal, GNOME Terminal, MobaXterm, browsers): full-screen programs in a terminal don't use it.
        def!("full-screen", "a-fullscreen", ["ctrl-cmd-f"], ["f11"], ToggleFullScreen),
        def!("sessions-sidebar", "a-sidebar", ["cmd-b"], ["ctrl-shift-b"], ToggleSidebar),
        def!("ssh-config-hosts", "a-ssh-config", [], [], ToggleSshConfigHosts),
        def!("fold-local", "a-fold-local", [], [], FoldLocal),
        def!("fold-favorites", "a-fold-favorites", [], [], FoldFavorites),
        def!("fold-ssh-config", "a-fold-ssh-config", [], [], FoldSshConfig),
        def!("sidebar-wider", "a-sidebar-wider", [], [], WidenSidebar),
        def!("sidebar-narrower", "a-sidebar-narrower", [], [], NarrowSidebar),
        def!("sort-top-level", "a-sort-top", [], [], SortTopLevel),
        def!("files-panel", "a-files", ["cmd-shift-l"], ["ctrl-shift-l"], ToggleFiles),
        def!("files-wider", "a-files-wider", [], [], WidenFiles),
        def!("files-narrower", "a-files-narrower", [], [], NarrowFiles),
        def!("transfers-taller", "a-transfers-taller", [], [], TallerTransfers),
        def!("transfers-shorter", "a-transfers-shorter", [], [], ShorterTransfers),
        def!("transfers-fold", "a-transfers-fold", [], [], FoldTransfers),
        def!("commands-panel", "a-history-panel", [], [], ToggleHistoryPanel),
        def!("files-automatically", "a-files-auto", [], [], ToggleFilesAuto),
        def!("edit-file", "a-files-edit", [], [], EditInLocalEditor),
        def!("edit-file-in-tab", "a-files-edit-tab", [], [], EditInTab),
        def!("files-as-root", "a-files-root", [], [], crate::FilesAsRoot),
        def!("preview-file", "a-files-preview", [], [], PreviewFile),
        def!("pause-transfers", "a-files-pause", [], [], PauseTransfers),
        def!("pin-command-bar", "a-bar-pin", [], [], ToggleCommandBar),
        def!("command-bar-labels", "a-bar-labels", [], [], ToggleCommandBarLabels),
        def!("snippet-bar", "a-snippet-bar", [], [], ToggleSnippetBar),
        def!("zoom-in", "a-zoom-in", ["cmd-=", "cmd-+"], ["ctrl-=", "ctrl-+"], ZoomIn),
        def!("zoom-out", "a-zoom-out", ["cmd--"], ["ctrl--"], ZoomOut),
        def!("actual-size", "a-zoom-0", ["cmd-0"], ["ctrl-0"], ZoomReset),
        def!("theme-system", "a-theme-system", [], [], ThemeSystem),
        def!("theme-dark", "a-theme-dark", [], [], ThemeDark),
        def!("theme-graphite", "a-theme-graphite", [], [], ThemeGraphite),
        def!("theme-light", "a-theme-light", [], [], ThemeLight),
        def!("theme-high-contrast", "a-theme-hc", [], [], ThemeHighContrast),
        // Pane menu. ⌘D / ⌘⇧D split like iTerm2. Off macOS Ctrl+Shift+D / Ctrl+Shift+S, a pair side by side: no
        // Alt+Shift chord there, because Alt+Shift switches the keyboard layout (BUG-048, `off_mac_no_alt_shift_chords`).
        def!("split-right", "a-split-r", ["cmd-d"], ["ctrl-shift-d"], SplitRight),
        def!("split-down", "a-split-d", ["cmd-shift-d"], ["ctrl-shift-s"], SplitDown),
        def!("pane-to-new-tab", "a-pane-to-tab", [], [], MovePaneToTab),
        def!("split-with-open-tab", "a-split-with-tab", [], [], SplitWithTab),
        // Issue #342: the active tab into a new window (design §8.6). Windows and Linux: the tab menu and the palette (no
        // free Ctrl+Shift letter there).
        def!("tab-to-new-window", "a-tab-new-window", ["cmd-alt-n"], [], MoveTabToNewWindow),
        def!("tab-to-main-window", "a-tab-main-window", [], [], MoveTabToMainWindow),
        def!("hide-to-icon", "a-tray-hide", [], [], HideToIcon),
        def!("drop-terminal", "a-drop-terminal", [], [], ToggleDropTerminal),
        def!("change-split-layout", "a-layout", [], [], CycleLayout),
        def!("equal-pane-sizes", "a-size-eq", [], [], EqualPaneSizes),
        // Keyboard resize of splits (APP_REVIEW_R1 #4): ⌃⌘ arrows move the focused pane's divider 5 %. Windows and Linux
        // have no default for it (UI_SPEC §6 amendment, BUG-048): Alt+Shift+arrows switch the layout, Ctrl+Shift+arrows
        // select words in shells and editors, Ctrl+Alt+arrows switch workspaces on GNOME and Xfce, Alt+arrows move by
        // word in shells, Super+arrows snap windows. There the divider is dragged, or "Move divider …" in the palette.
        def!("divider-left", "a-size-l", ["ctrl-cmd-left"], [], ResizePaneLeft, TERMINAL),
        def!("divider-right", "a-size-r", ["ctrl-cmd-right"], [], ResizePaneRight, TERMINAL),
        def!("divider-up", "a-size-u", ["ctrl-cmd-up"], [], ResizePaneUp, TERMINAL),
        def!("divider-down", "a-size-d", ["ctrl-cmd-down"], [], ResizePaneDown, TERMINAL),
        def!("who-and-where", "a-who", [], [], ShowPaneIdentity),
        def!("answer-ssh-agent", "a-agent", [], [], AnswerAgent),
        // Alt+[ and Alt+] only while the tab is split: else they are the program's (nano's matching bracket, #463).
        def!("next-pane", "a-next", ["cmd-]"], ["alt-]"], NextPane, "", Guard::OtherDefaults(SPLIT_TAB)),
        def!("previous-pane", "a-prev", ["cmd-["], ["alt-["], PrevPane, "", Guard::OtherDefaults(SPLIT_TAB)),
        def!("logging", "a-log", [], [], ToggleLogging),
        def!("recording", "a-record", [], [], ToggleRecording),
        def!("next-tab", "a-next-tab", ["cmd-shift-]", "ctrl-tab"], ["ctrl-pagedown", "ctrl-tab"], NextTab),
        def!("previous-tab", "a-prev-tab", ["cmd-shift-[", "ctrl-shift-tab"], ["ctrl-pageup", "ctrl-shift-tab"], PrevTab),
        def!("open-tabs", "a-tabs", [], [], ShowOpenTabs),
        def!("dismiss-pane-notes", "a-notes", [], [], DismissPaneNotes),
        // Rename the active tab from anywhere (owner test 2026-12-01: F2 is brightness on a Mac keyboard and belongs to
        // the remote program inside a terminal). Shift-qualified, so a terminal never loses a chord (UI_SPEC §6).
        def!("rename-tab", "a-rename-tab", ["cmd-shift-r"], ["ctrl-shift-f2"], RenameTab),
        def!("lock-tab-title", "a-lock-title", [], [], ToggleTitleLock),
        def!("pin-tab", "a-tab-pin", [], [], TogglePinTab),
        def!("tiles-two", "a-tiles-2", [], [], TilesTwo),
        def!("tiles-four", "a-tiles-4", [], [], TilesFour),
        def!("tiles-all", "a-tiles-all", [], [], TilesAll),
        def!("tiles-apart", "a-tiles-apart", [], [], TilesApart),
        def!("new-tab-group", "a-group-new", [], [], NewTabGroup),
        def!("add-to-tab-group", "a-group-add", [], [], AddTabToGroup),
        def!("fold-tab-group", "a-group-fold", [], [], FoldTabGroup),
        def!("tab-group-actions", "a-group-actions", [], [], TabGroupActions),
        def!("tabs-at-the-side", "a-tabs-side", [], [], ToggleTabsSide),
        def!("tab-actions", "a-tab-actions", [], [], TabActions),
        // ⌘1…⌘9 on macOS; Alt+1…Alt+9 on Windows/Linux (GNOME Terminal, Konsole).
        def!("tab-1", "", ["cmd-1"], ["alt-1"], SelectTab1),
        def!("tab-2", "", ["cmd-2"], ["alt-2"], SelectTab2),
        def!("tab-3", "", ["cmd-3"], ["alt-3"], SelectTab3),
        def!("tab-4", "", ["cmd-4"], ["alt-4"], SelectTab4),
        def!("tab-5", "", ["cmd-5"], ["alt-5"], SelectTab5),
        def!("tab-6", "", ["cmd-6"], ["alt-6"], SelectTab6),
        def!("tab-7", "", ["cmd-7"], ["alt-7"], SelectTab7),
        def!("tab-8", "", ["cmd-8"], ["alt-8"], SelectTab8),
        def!("last-tab", "", ["cmd-9"], ["alt-9"], SelectTab9),
        // Serial BREAK (SER-001). Off macOS a Ctrl+Shift function key: never a shell chord, AltGr text or a key pressed
        // by accident, and no Alt+Shift (BUG-048).
        // SAFE-002. ⌘⇧R is "Rename tab" on macOS since 2026-12-01.
        def!("watch-only", "a-watch", ["cmd-alt-l"], ["ctrl-shift-r"], ToggleWatchOnly, TERMINAL),
        // TERM-117. No letter: Ctrl and Alt with one belong to shells (UI_SPEC §6).
        def!("copy-mode", "a-copy-mode", ["ctrl-shift-space"], ["ctrl-shift-space"], CopyMode, TERMINAL),
        def!("pick-text", "a-pick-text", [], [], PickText, TERMINAL),
        def!("send-break", "", ["cmd-alt-b"], ["ctrl-shift-f9"], SendBreak, TERMINAL),
        // Telnet / serial "Send saved password" (VAULT_R1 §5): one press, one send; never automatic.
        def!("send-saved-password", "", ["cmd-alt-p"], ["ctrl-shift-f8"], SendSavedPassword, TERMINAL),
        // AUTO-107: does nothing unless the button is there.
        def!("send-root-password", "", ["cmd-alt-u"], ["ctrl-shift-f7"], SendRootPassword, TERMINAL),
        // A web tab (PROTO-008 review M6): from the page to its card or strip and back. F6 is the platforms' "next
        // region" key; ⌘L / Ctrl+L is the browsers' "to the address bar". Both are reserved before the page.
        def!("web-tab-controls", "", ["f6", "cmd-l"], ["f6", "ctrl-l"], FocusWebControls, WEB),
        // Tools menu.
        def!("own-highlighting", "a-own-highlighting", [], [], OwnHighlighting),
        def!("type-clipboard", "a-type-clipboard", [], [], TypeClipboard),
        def!("notifications", "a-notices", [], [], ShowNotices),
        def!("command-history", "a-history", [], [], CommandHistory),
        def!("credentials", "a-creds", [], [], OpenCredentials),
        def!("ssh-keys", "a-keys", [], [], OpenSshKeys),
        def!("tunnels", "a-tunnels", [], [], OpenTunnels),
        def!("network-tools", "a-nettools", [], [], OpenNetTools),
        def!("recordings", "a-recordings", [], [], OpenRecordings),
        def!("host-monitor", "a-monitor-panel", [], [], ToggleMonitorPanel),
        def!("snippets", "a-snippets-panel", [], [], ToggleSnippetsPanel),
        def!("runbook", "a-runbook", [], [], ToggleRunbookPanel),
        def!("session-details", "a-details", [], [], ToggleSessionDetails),
        def!("run-on-hosts", "a-run-on", [], [], RunOnHosts),
        def!("board-of-hosts", "a-board", [], [], BoardOfHosts),
        def!("multi-input", "a-multi", ["cmd-alt-i"], ["ctrl-shift-i"], ToggleMultiInput),
        def!("multi-input-include", "a-mi-include", [], [], MultiInputIncludePane),
        def!("multi-input-exclude", "a-mi-exclude", [], [], MultiInputExcludePane),
        def!("multi-input-not-now", "a-mi-not-now", [], [], MultiInputNotNow),
        def!("settings", "a-settings", ["cmd-,"], ["ctrl-shift-,"], OpenSettings),
        def!("save-workspace", "a-save-ws", [], [], SaveWorkspace),
        def!("workspaces", "a-workspaces", [], [], OpenWorkspaces),
        def!("save-template", "a-save-template", [], [], SaveTemplate),
        def!("connect-waiting-tabs", "a-connect-cold", [], [], ConnectColdTabs),
        // Issue #337: Commander for the current SSH tab ("M" as in Midnight Commander; free on both platforms).
        def!("commander", "a-commander", ["cmd-shift-m"], ["ctrl-shift-m"], OpenCommander),
        // Help menu.
        def!("updates", "a-updates", [], [], OpenUpdates),
        def!("check-for-updates", "a-check-updates", [], [], CheckForUpdates),
        def!("keyboard-shortcuts", "a-shortcuts", [], [], ShowShortcuts),
        def!("change-shortcuts", "a-change-keys", [], [], ChangeShortcuts),
        def!("help", "a-help", [], [], OpenHelp),
        def!("help-powershell", "a-help-powershell", [], [], HelpPowerShell),
        def!("my-data", "a-my-data", [], [], OpenMyData),
        def!("lock", "a-lock", ["ctrl-cmd-l"], ["ctrl-shift-f12"], LockApp),
        def!("about", "a-about", [], [], OpenAbout),
        // The Sessions tree (SESSION_TREE_R1 §1.8): its own keys while it has focus, never in a terminal. Some are also a
        // command's everywhere else (⌘F, ⌘V): the tree's win in the tree.
        def!("tree-filter", "", ["cmd-f"], ["ctrl-shift-f"], FocusSessionFilter, TREE),
        def!("tree-new-folder", "", ["cmd-shift-n"], ["ctrl-shift-n"], NewFolder, TREE),
        def!("tree-undo", "", ["cmd-z"], ["ctrl-z"], TreeUndo, TREE),
        def!("tree-select-all", "", ["cmd-a"], ["ctrl-a"], TreeSelectAll, TREE),
        def!("tree-cut", "", ["cmd-x"], ["ctrl-x"], TreeCut, TREE),
        def!("tree-paste", "", ["cmd-v"], ["ctrl-v"], TreePaste, TREE),
    ];
    if mac {
        // XQuartz, Minimize and Hide are macOS's.
        v.push(def!("start-xquartz", "a-xquartz", [], [], StartXQuartz));
        v.push(def!("minimize", "", ["cmd-m"], [], Minimize));
        v.push(def!("hide-app", "", ["cmd-h"], [], HideApp));
        v.push(def!("hide-others", "", ["cmd-alt-h"], [], HideOthers));
    }
    if store {
        // No local terminal here: the chord for a new tab asks where to connect.
        v.retain(|d| d.id != "connect" && crate::edition::has_command(true, d.cmd));
        v.push(def!("about-edition", "a-edition", [], [], AboutEdition));
        v.insert(1, def!("connect", "a-connect", ["cmd-t"], ["ctrl-shift-t"], QuickConnect));
    }
    #[cfg(feature = "agents")]
    {
        v.push(def!("stop-all-agents", "a-agents-stop", [], [], StopAllAgents));
        v.push(def!("ai-agents", "a-agents-page", [], [], OpenAgentsPage));
    }
    v
}

/// The same table for the logic: ids, defaults and places.
pub(crate) fn commands(mac: bool) -> &'static [Command] {
    fn of(mac: bool) -> Vec<Command> {
        (defs(mac).iter())
            .map(|d| Command {
                id: d.id,
                default: if mac { d.mac } else { d.other },
                place: d.place,
            })
            .collect()
    }
    static MAC: LazyLock<Vec<Command>> = LazyLock::new(|| of(true));
    static OTHER: LazyLock<Vec<Command>> = LazyLock::new(|| of(false));
    if mac { &MAC } else { &OTHER }
}

/// This computer's commands.
pub(crate) fn here() -> &'static [Command] {
    commands(platform::IS_MAC)
}

/// The menu a command belongs to on the page, and its name, for those that have no row in [`palette::commands`].
pub(crate) fn extra(id: &str) -> Option<(&'static str, String)> {
    let tab = |n: u8| tr!("Go to tab {n}", n = n);
    Some(match id {
        "quit" => (
            palette::SESSION,
            tr!(ctx = "keyboard shortcuts", "Quit MyXterm").into(),
        ),
        "minimize" => (
            palette::VIEW,
            tr!(ctx = "keyboard shortcuts", "Minimize").into(),
        ),
        "hide-app" => (palette::VIEW, tr!(ctx = "app menu", "Hide MyXterm").into()),
        "hide-others" => (palette::VIEW, tr!(ctx = "app menu", "Hide Others").into()),
        "tab-1" => (palette::PANE, tab(1)),
        "tab-2" => (palette::PANE, tab(2)),
        "tab-3" => (palette::PANE, tab(3)),
        "tab-4" => (palette::PANE, tab(4)),
        "tab-5" => (palette::PANE, tab(5)),
        "tab-6" => (palette::PANE, tab(6)),
        "tab-7" => (palette::PANE, tab(7)),
        "tab-8" => (palette::PANE, tab(8)),
        "last-tab" => (palette::PANE, tr!("Go to the last tab").into()),
        "send-break" => (palette::PANE, tr!("Send BREAK (serial)").into()),
        "send-saved-password" => (palette::PANE, tr!("Send the saved password").into()),
        "send-root-password" => (palette::PANE, tr!(safety, "Send root password").into()),
        "web-tab-controls" => (
            palette::PANE,
            tr!("Web tab: between page and its bar").into(),
        ),
        "tree-filter" => (TREE_GROUP, tr!("Filter the sessions").into()),
        "tree-new-folder" => (TREE_GROUP, tr!(ctx = "files toolbar", "New folder").into()),
        "tree-undo" => (TREE_GROUP, tr!("Undo the last move").into()),
        "tree-select-all" => (
            TREE_GROUP,
            tr!(ctx = "text field menu", "Select all").into(),
        ),
        "tree-cut" => (TREE_GROUP, tr!(ctx = "text field menu", "Cut").into()),
        "tree-paste" => (TREE_GROUP, tr!(ctx = "keyboard shortcuts", "Paste").into()),
        _ => return None,
    })
}

/// What the page and its questions call a command: its menu label.
pub(crate) fn name(id: &str) -> String {
    let cmd = defs(platform::IS_MAC).iter().find(|d| d.id == id);
    let cmd = cmd.map_or("", |d| d.cmd);
    (palette::commands().iter().find(|c| c.id == cmd))
        .map(|c| c.label.to_string())
        .or_else(|| extra(id).map(|(_, name)| name))
        .unwrap_or_else(|| id.to_string())
}

/// The group of the session tree's own commands: one more than the menus have.
pub(crate) const TREE_GROUP: &str = "Sessions sidebar"; // l10n: not-ui group id

/// Every binding of the app for `map`, in the order they must be added: a later one wins, so the commands of one place
/// come after those that work everywhere, and what gives a key back to the program comes last.
pub(crate) fn bindings_of(map: &Keymap, mac: bool) -> Vec<KeyBinding> {
    let mut b = Vec::new();
    for placed in [false, true] {
        for (d, c) in defs(mac).iter().zip(commands(mac)) {
            if d.place.is_empty() == placed {
                continue;
            }
            let defaults: Vec<Chord> = c.default.iter().filter_map(|k| Chord::parse(k)).collect();
            for chord in map.keys(c) {
                let own = defaults.contains(&chord);
                let context = match d.guard {
                    Guard::All(at) => Some(at),
                    Guard::Defaults(at) if own => Some(at),
                    Guard::OtherDefaults(at) if own && !mac => Some(at),
                    _ => (!d.place.is_empty()).then_some(d.place),
                };
                for form in chord.reported(mac) {
                    let form = kept(&form.to_string());
                    // `KeyBinding::new` panics on what GPUI can't read; a line of the user's file never gets there.
                    if gpui::Keystroke::parse(form).is_ok() {
                        b.push((d.bind)(form, context));
                    }
                }
            }
        }
    }
    if mac {
        // ⌘C and ⌘V in the file lists and their name fields are the app's own commands. They stay there when the user
        // gives those commands other keys: the panel's menu names them.
        if map.changed("copy") {
            b.push(KeyBinding::new("cmd-c", Copy, Some("FilesPanel"))); // l10n: not-ui key context
        }
        if map.changed("paste") {
            b.push(KeyBinding::new("cmd-v", Paste, Some("TextInput"))); // l10n: not-ui key context
        }
    }
    b.push(KeyBinding::new("tab", FocusNextControl, Some(CONTROLS)));
    b.push(KeyBinding::new(
        "shift-tab",
        FocusPrevControl,
        Some(CONTROLS),
    ));
    // Settings > "Shift+arrow keys switch tabs and scroll": beside the tab commands' own chords, whatever those are.
    b.push(KeyBinding::new(
        "shift-right",
        NextTab,
        Some(SHIFT_ARROW_KEYS),
    ));
    b.push(KeyBinding::new(
        "shift-left",
        PrevTab,
        Some(SHIFT_ARROW_KEYS),
    ));
    if !mac {
        // Issue #201: with "Ctrl+PgUp / Ctrl+PgDn switch tabs" off, a terminal's context carries the flag and these
        // hide the tab keys there, so the program gets them (vim -p). Ctrl+Tab / Ctrl+Shift+Tab still switch tabs.
        for key in ["ctrl-pagedown", "ctrl-pageup"] {
            b.push(KeyBinding::new(key, NoAction, Some(CTRL_PAGE_PROGRAM)));
        }
        // Issue #463: the same for Alt+1…Alt+9.
        for n in 1..=9 {
            let key = format!("alt-{n}"); // l10n: not-ui key name
            b.push(KeyBinding::new(
                kept(&key),
                NoAction,
                Some(ALT_DIGITS_PROGRAM),
            ));
        }
        // The Files panel's list, off macOS (BUG-230): its menu names Ctrl+C, and its Ctrl+Shift+N is the app's New
        // session everywhere else.
        b.push(KeyBinding::new("ctrl-c", Copy, Some("FilesPanel"))); // l10n: not-ui key context
        b.push(KeyBinding::new("ctrl-c", Copy, Some("Compare"))); // l10n: not-ui key context
        b.push(KeyBinding::new(
            "ctrl-shift-n",
            NewFolder,
            Some("FilesPanel"), // l10n: not-ui key context
        ));
    }
    b
}

/// `text`, kept for as long as the app runs, once however often it is asked for: GPUI takes the keys of a binding as
/// `'static`.
fn kept(text: &str) -> &'static str {
    static KEPT: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut all = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = all.get(text) {
        return t;
    }
    let t: &'static str = Box::leak(text.into());
    all.insert(t);
    t
}

/// What a chord looks like: the text of menus and tooltips, and its keycaps.
pub(crate) struct Shown {
    pub label: &'static str,
    pub caps: &'static [&'static str],
    /// The keycaps where room is short: "⇧" for "Shift".
    pub short: &'static [&'static str],
}

/// [`Shown`] for `chord`, made once per chord and kept: places that draw it want `'static` text. The memory is bounded by
/// how many different chords somebody records.
pub(crate) fn shown(chord: &Chord, mac: bool) -> &'static Shown {
    type Known = HashMap<(Chord, bool), &'static Shown>;
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    known.entry((chord.clone(), mac)).or_insert_with(|| {
        let label: &'static str = Box::leak(label_of(chord, mac).into_boxed_str());
        let caps: &'static [&'static str] = palette::shortcut_keys(label).leak();
        let short: Vec<&'static str> = (caps.iter())
            .map(|k| if *k == "Shift" { "⇧" } else { *k }) // l10n: not-ui key names
            .collect();
        Box::leak(Box::new(Shown {
            label,
            caps,
            short: short.leak(),
        }))
    })
}

/// "⌘⇧K", or "Ctrl+Shift+K" off macOS.
fn label_of(c: &Chord, mac: bool) -> String {
    let key = match c.key.as_str() {
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        "enter" if mac => "↩".into(),
        "escape" => "Esc".into(), // l10n: not-ui key name
        "backspace" if mac => "⌫".into(),
        "delete" => "Del".into(), // l10n: not-ui key name
        // A named key: "Tab", "F5".
        k if k.chars().count() > 1 => k[..1].to_uppercase() + &k[1..],
        k => k.to_uppercase(),
    };
    let mut out = String::new();
    let marks = if mac {
        [(c.ctrl, "⌃"), (c.cmd, "⌘"), (c.alt, "⌥"), (c.shift, "⇧")]
    } else {
        [
            (c.ctrl, "Ctrl+"),
            (c.cmd, "Win+"),
            (c.alt, "Alt+"),
            (c.shift, "Shift+"),
        ]
    };
    for (on, mark) in marks {
        if on {
            out.push_str(mark);
        }
    }
    out + &key
}

/// Where the user's changes come from.
#[derive(Debug, Clone, PartialEq)]
enum Source {
    /// Nowhere: before [`load`], in demo mode, or without a home folder. Changes last until the app ends.
    Memory,
    File(PathBuf),
    /// The file is there and can't be read: the defaults are used, and it is left alone.
    Broken(PathBuf, String),
}

struct State {
    map: Keymap,
    source: Source,
    disk: Fingerprint,
    /// The first chord of every command that has one, by its id and by its palette id.
    first: HashMap<&'static str, &'static Shown>,
}

static STATE: LazyLock<RwLock<State>> = LazyLock::new(|| {
    let map = Keymap::default();
    RwLock::new(State {
        first: first_chords(&map),
        map,
        source: Source::Memory,
        disk: Fingerprint::MISSING,
    })
});

fn first_chords(map: &Keymap) -> HashMap<&'static str, &'static Shown> {
    let mut out = HashMap::new();
    for (d, c) in defs(platform::IS_MAC).iter().zip(here()) {
        if let Some(chord) = map.keys(c).first() {
            let s = shown(chord, platform::IS_MAC);
            out.insert(d.id, s);
            if !d.cmd.is_empty() {
                out.insert(d.cmd, s);
            }
        }
    }
    out
}

fn state() -> std::sync::RwLockReadGuard<'static, State> {
    STATE.read().unwrap_or_else(|e| e.into_inner())
}

/// The user's keymap now.
pub(crate) fn current() -> Keymap {
    state().map.clone()
}

/// The palette row whose command `id` is: "Stop waiting for quiet" is the same switch as "Tell me when it goes quiet",
/// so one shortcut works for both.
fn row_of(id: &str) -> &str {
    match id {
        "a-quiet-stop" => "a-quiet",
        id => id,
    }
}

/// The shortcut of a command (by its id here or in the palette), "" when it has none.
pub(crate) fn label(id: &str) -> &'static str {
    let id = row_of(id);
    debug_assert!(known(id), "no command {id}");
    state().first.get(id).map_or("", |s| s.label)
}

/// [`label`] as keycaps.
pub(crate) fn caps(id: &str) -> &'static [&'static str] {
    let id = row_of(id);
    debug_assert!(known(id), "no command {id}");
    state().first.get(id).map_or(&[], |s| s.caps)
}

/// [`caps`] where room is short.
pub(crate) fn short_caps(id: &str) -> &'static [&'static str] {
    let id = row_of(id);
    debug_assert!(known(id), "no command {id}");
    state().first.get(id).map_or(&[], |s| s.short)
}

/// [`label`] on this system; the usual shortcut there for the other one. For text that is laid out for both in tests.
pub(crate) fn label_on(id: &str, mac: bool) -> &'static str {
    if mac == platform::IS_MAC {
        return label(id);
    }
    let c = commands(mac).iter().find(|c| c.id == id);
    (c.and_then(|c| Chord::parse(c.default.first()?))).map_or("", |k| shown(&k, mac).label)
}

/// Every shortcut of a command, "F6 / ⌘L"; "" when it has none.
pub(crate) fn labels(id: &str) -> String {
    let map = &state().map;
    let Some(c) = here().iter().find(|c| c.id == id) else {
        return String::new();
    };
    let all: Vec<&str> = (map.keys(c).iter())
        .map(|k| shown(k, platform::IS_MAC).label)
        .collect();
    all.join(" / ")
}

/// How a sentence says to run a command: its shortcut, or where it is when it has none.
pub(crate) fn how(id: &str) -> String {
    how_with(label(id), id)
}

/// [`how`] with a shortcut already looked up.
pub(crate) fn how_with(key: &str, id: &str) -> String {
    if key.is_empty() {
        tr!(
            "\u{201c}{command}\u{201d} in the search box",
            command = name(id)
        )
    } else {
        key.to_string()
    }
}

fn known(id: &str) -> bool {
    // Of either edition: the lists are made whole and then cut to the edition's.
    static ALL: LazyLock<Vec<Def>> = LazyLock::new(|| {
        [table_of(false, true), table_of(false, false)]
            .into_iter()
            .flatten()
            .collect()
    });
    id == "a-edition"
        || ALL
            .iter()
            .any(|d| d.id == id || (!d.cmd.is_empty() && d.cmd == id))
}

/// `text` with the command's shortcut after it, for tooltips: "Settings…  ⌘,".
pub(crate) fn with_key(text: &str, id: &str) -> String {
    match label(id) {
        "" => text.to_string(),
        key => tr!("{name}  {keys}", name = text, keys = key),
    }
}

static NOTICE: Mutex<Option<String>> = Mutex::new(None);

/// What [`load`] had to say, for the first window.
pub(crate) fn set_notice(text: Option<String>) {
    *NOTICE.lock().unwrap_or_else(|e| e.into_inner()) = text;
}

pub(crate) fn take_notice() -> Option<String> {
    NOTICE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Reads the user's changes. At start, before the first binding is made. What to tell the user, if the file or a part of
/// it can't be used: one sentence, whatever the number of lines.
pub(crate) fn load() -> Option<String> {
    // Locked by a policy: the usual shortcuts, as a locked setting has its default.
    if workspace::settings_page::Policy::current()
        .lock_of(SETTING)
        .is_some()
    {
        return None;
    }
    let path = (std::env::var_os("MYXTERM_DEMO").is_none())
        .then(myxterm_sessions::data_dir)
        .flatten()
        .map(|d| d.join(FILE))?;
    load_from(path)
}

/// The row in Settings, and the name a policy locks it by.
pub(crate) const SETTING: &str = "keyboard_shortcuts";

const FILE: &str = "keys.toml"; // l10n: not-ui file name

/// The first lines of the file, for whoever opens it.
const HEADER: &str = "# Changed keyboard shortcuts of MyXterm (Settings > Keyboard). A command that isn't here has its usual ones.\n# command = [\"ctrl-shift-y\"]   [] = no shortcut\n\n"; // l10n: not-ui file comment

fn load_from(path: PathBuf) -> Option<String> {
    let read = store::read_for_load(&path)
        .map_err(|e| e.to_string())
        .and_then(|b| {
            let disk = Fingerprint::of(b.as_deref());
            parse(b.as_deref()).map(|(m, p)| (m, p, disk))
        });
    let mut s = STATE.write().unwrap_or_else(|e| e.into_inner());
    let notice = match read {
        Ok((map, problems, disk)) => {
            s.map = map;
            s.disk = disk;
            s.source = Source::File(path);
            for p in &problems {
                eprintln!("myxterm: {FILE}: {p}"); // l10n: not-ui log text
            }
            (!problems.is_empty()).then(|| {
                let mut ids: Vec<&str> = (problems.iter())
                    .map(|p| p.split(':').next().unwrap_or_default())
                    .collect();
                ids.dedup();
                let more = ids.len() > 4;
                ids.truncate(4);
                let mut ids = ids.join(", ");
                if more {
                    ids.push('…');
                }
                trn!(
                    n = problems.len(),
                    one = "{n} line of keys.toml can't be used; that command keeps its usual shortcut: {ids}",
                    other = "{n} lines of keys.toml can't be used; those commands keep their usual shortcuts: {ids}",
                    ids = ids
                )
            })
        }
        Err(e) => {
            s.map = Keymap::default();
            s.source = Source::Broken(path, e);
            broken(&s.source)
        }
    };
    s.first = first_chords(&s.map);
    notice
}

fn parse(bytes: Option<&[u8]>) -> Result<(Keymap, Vec<String>), String> {
    let text = std::str::from_utf8(bytes.unwrap_or_default()).map_err(|e| e.to_string())?;
    Keymap::read(text, here(), platform::IS_MAC)
}

fn broken(source: &Source) -> Option<String> {
    let Source::Broken(_, e) = source else {
        return None;
    };
    Some(tr!(
        "keys.toml couldn't be read ({e}); it was left as it is, and the usual shortcuts apply. Correct or delete it to change shortcuts here.",
        e = e
    ))
}

/// Why shortcuts can't be changed now, if the file is the reason.
pub(crate) fn trouble() -> Option<String> {
    broken(&state().source)
}

/// Tries a file that couldn't be read again: it may have been repaired. Whether the shortcuts are other ones now.
pub(crate) fn retry() -> bool {
    let path = match &state().source {
        Source::Broken(p, _) => p.clone(),
        _ => return false,
    };
    load_from(path);
    !matches!(state().source, Source::Broken(..))
}

/// One change on the page.
#[derive(Debug, Clone)]
pub(crate) enum Edit {
    Add {
        id: &'static str,
        chord: Chord,
        /// Take it from the command that has it.
        take: bool,
    },
    Remove {
        id: &'static str,
        chord: Chord,
    },
    Reset(&'static str),
    ResetAll,
}

#[derive(Debug)]
pub(crate) enum Fail {
    Keys(Error),
    /// The file couldn't be written, in words. Nothing was changed.
    File(String),
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Fail {
        Fail::File(e.to_string())
    }
}

fn change(map: &mut Keymap, edit: &Edit) -> Result<Vec<Chord>, Fail> {
    let (all, mac) = (here(), platform::IS_MAC);
    match edit {
        Edit::Add { id, chord, take } => {
            (map.add(all, id, chord.clone(), *take, mac)).map_err(Fail::Keys)?
        }
        Edit::Remove { id, chord } => map.remove(all, id, chord),
        Edit::Reset(id) => return Ok(map.reset(all, id)),
        Edit::ResetAll => map.reset_all(),
    }
    Ok(Vec::new())
}

/// Makes a change, saves it, and only then uses it: what the page shows is what the next start has. A change another
/// MyXterm made to the file meanwhile is kept. Returns the default chords that a reset couldn't give back, because
/// another command has them now.
pub(crate) fn edit(edit: &Edit) -> Result<Vec<Chord>, Fail> {
    let mut guard = STATE.write().unwrap_or_else(|e| e.into_inner());
    let s = &mut *guard;
    let mut map = s.map.clone();
    let mut lost = Vec::new();
    match &s.source {
        Source::Memory => lost = change(&mut map, edit)?,
        Source::Broken(..) => return Err(Fail::File(broken(&s.source).unwrap_or_default())),
        Source::File(path) => {
            myxterm_sessions::data_writable().map_err(Fail::File)?;
            s.disk = store::save_checked(path, s.disk, true, |on_disk| {
                if let OnDisk::Changed(Some(b)) = on_disk {
                    let changed_elsewhere = |e| {
                        Fail::File(tr!(
                            "keys.toml was changed by another program and can't be read ({e}); it was left as it is",
                            e = e
                        ))
                    };
                    map = parse(Some(&b)).map_err(changed_elsewhere)?.0;
                }
                lost = change(&mut map, edit)?;
                Ok::<_, Fail>(format!("{HEADER}{}", map.write()).into_bytes())
            })?;
        }
    }
    s.first = first_chords(&map);
    s.map = map;
    Ok(lost)
}

/// Uses the current shortcuts in every window, without a restart. The text fields' own keys go in again after the app's,
/// as at start: at the same depth the later one wins, so a field keeps ⌘V.
pub(crate) fn apply(cx: &mut App) {
    cx.clear_key_bindings();
    bind(cx);
    menus(cx);
    cx.refresh_windows();
}

/// All bindings of the app: the shortcuts, then the text fields' keys.
pub(crate) fn bind(cx: &mut App) {
    bindings(cx);
    text_input::bind_keys(cx);
    cx.bind_keys(crate::editor_view::key_bindings());
}

#[cfg(test)]
#[path = "keybinds_tests.rs"]
mod tests;
