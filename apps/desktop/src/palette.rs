//! The command list shared by the command bar, the menus (in-window and macOS) and the command palette, and the
//! palette's fuzzy matcher. One list, so they can never disagree about what exists or which shortcut it has.

use crate::host_index::HostHits;
use crate::*;
use myxterm_l10n::tr;

pub struct Cmd {
    pub id: &'static str,
    pub section: &'static str,
    pub icon: &'static str,
    pub label: &'static str,
    /// Its shortcut now, for this platform ("" when none).
    pub shortcut: &'static str,
    pub action: fn() -> Box<dyn gpui::Action>,
    /// Shown in its menu. `false`: palette only (a menu is at its 12-row cap).
    pub menu: bool,
    /// In its menu's one submenu ([`side_title`]) under this name, instead of a row of its own (`menu` is `false`).
    pub side: Option<&'static str>,
}

/// The title of the submenu of a menu's [`Cmd::side`] commands.
pub fn side_title(menu: &str) -> &'static str {
    match menu {
        SESSION => tr!(ctx = "menu title", "Import from"),
        VIEW => tr!(ctx = "menu title", "Theme"),
        _ => "", // l10n: not-ui no other menu has a submenu
    }
}

/// The rows of the menus in groups, in the order the menus show them: every menu, drawn here or by macOS, puts a line
/// between two groups. A table of its own, by command id: what a command is stays in [`commands`]. A submenu is here by
/// its first command.
const MENU_GROUPS: &[&[&str]] = &[
    // Session
    &["a-new", "a-connect", "a-local", "a-hosts"],
    &["a-edit", "a-dup", "a-actions"],
    &["a-imp-moba"],
    // Close alone: never beside Reconnect (MENU_GROUPS_R1 M1).
    &["a-reconnect"],
    &["a-close"],
    // Edit
    &["a-copy", "a-paste", "a-type-clipboard", "a-copy-output"],
    &["a-find", "a-prev-prompt", "a-next-prompt", "a-links"],
    &["a-save-out", "a-save-html"],
    &["a-clear"],
    &["a-palette"],
    // View
    &[
        "a-sidebar",
        "a-ssh-config",
        "a-files",
        "a-history-panel",
        "a-bar-pin",
    ],
    &["a-zoom-in", "a-zoom-out", "a-zoom-0"],
    &["a-theme-system"],
    &["a-fullscreen", "a-focus-view"],
    // Pane
    &["a-split-r", "a-split-d", "a-layout"],
    &["a-log", "a-notes"],
    &["a-next", "a-prev"],
    &[
        "a-next-tab",
        "a-prev-tab",
        "a-tabs",
        "a-rename-tab",
        "a-tab-actions",
    ],
    // Tools
    &["a-creds", "a-keys"],
    &[
        "a-tunnels",
        "a-nettools",
        "a-containers",
        "a-commander",
        "a-xquartz",
    ],
    &["a-history", "a-run-on", "a-multi"],
    &["a-save-ws", "a-workspaces"],
    &["a-settings"],
    // Help
    &["a-help", "a-shortcuts", "a-change-keys", "a-my-data"],
    &["a-notices", "a-updates", "a-check-updates"],
    &["a-lock"],
    &["a-edition", "a-about"],
];

/// The group of a menu row; `None` for a command [`MENU_GROUPS`] doesn't know.
fn group(id: &str) -> Option<usize> {
    MENU_GROUPS.iter().position(|g| g.contains(&id))
}

/// The commands in the submenu of a menu, in the order shown.
pub fn side_rows(menu: &str) -> Vec<Cmd> {
    let all = commands().into_iter();
    all.filter(|c| c.section == menu && c.side.is_some())
        .collect()
}

/// The rows of a menu (one of [`MENUS`]), in the order shown. The one with a [`Cmd::side`] name stands for the submenu
/// ([`side_title`], [`side_rows`]). A command without a group comes last.
pub fn menu_rows(menu: &str) -> Vec<Cmd> {
    menu_rows_of(commands(), menu)
}

pub(crate) fn menu_rows_of(all: Vec<Cmd>, menu: &str) -> Vec<Cmd> {
    let mut submenu = false;
    let mut rows: Vec<Cmd> = (all.into_iter())
        .filter(|c| c.section == menu)
        .filter(|c| c.menu || c.side.is_some() && !std::mem::replace(&mut submenu, true))
        // macOS has Settings… in the app menu.
        .filter(|c| !(crate::platform::IS_MAC && c.id == "a-settings"))
        .collect();
    let place = |id: &str| (MENU_GROUPS.iter().copied().flatten()).position(|x| *x == id);
    rows.sort_by_key(|c| place(c.id).unwrap_or(usize::MAX));
    rows
}

/// For each of `rows` (the rows of one menu as shown): whether a line goes above it. A hidden row leaves no stray one.
pub fn group_lines<'a>(rows: impl IntoIterator<Item = &'a Cmd>) -> Vec<bool> {
    let mut last = None;
    rows.into_iter()
        .map(|c| {
            let g = group(c.id);
            last.replace(g).is_some_and(|l| l != g)
        })
        .collect()
}

/// The in-window menus (Windows/Linux) and the native macOS menus, in menu-bar order (DES-006).
pub const MENUS: [&str; 6] = [SESSION, EDIT, VIEW, PANE, TOOLS, HELP];

// The menu ids: English words that the code compares and groups by, whatever the UI language is. What is drawn is
// `menu_title(id)`.
pub const SESSION: &str = "Session"; // l10n: not-ui menu id
pub const EDIT: &str = "Edit"; // l10n: not-ui menu id
pub const VIEW: &str = "View"; // l10n: not-ui menu id
pub const PANE: &str = "Pane"; // l10n: not-ui menu id
pub const TOOLS: &str = "Tools"; // l10n: not-ui menu id
pub const HELP: &str = "Help"; // l10n: not-ui menu id

/// The title a menu shows, in the UI language. [`MENUS`] and `Cmd::section` stay the English ids that the code
/// compares and groups by; only what is drawn goes through here.
pub fn menu_title(id: &str) -> &'static str {
    match id {
        SESSION => tr!(ctx = "menu title", "Session"),
        EDIT => tr!(ctx = "menu title", "Edit"),
        VIEW => tr!(ctx = "menu title", "View"),
        PANE => tr!(ctx = "menu title", "Pane"),
        TOOLS => tr!(ctx = "menu title", "Tools"),
        HELP => tr!(ctx = "menu title", "Help"),
        _ => "", // l10n: not-ui an unknown id has no title
    }
}

/// The English label of a command (by id), whatever the UI language is: the palette also matches it (design §9).
pub fn english_label(id: &str) -> &'static str {
    static EN: std::sync::OnceLock<Vec<(&'static str, &'static str)>> = std::sync::OnceLock::new();
    let t = EN.get_or_init(|| {
        myxterm_l10n::english(|| commands().iter().map(|c| (c.id, c.label)).collect())
    });
    t.iter().find(|(i, _)| *i == id).map_or("", |(_, l)| *l)
}

/// Other words people type for a command (its label has none of them). Read by the palette only.
fn search_words(id: &str) -> Option<&'static str> {
    Some(match id {
        "a-files" => tr!(
            ctx = "palette search words",
            "sftp scp ftp upload download transfer browser"
        ),
        "a-creds" => tr!(ctx = "palette search words", "password login secret vault"),
        "a-kube" => tr!(
            ctx = "palette search words",
            "k8s kubectl cluster containers"
        ),
        "a-virt" => tr!(
            ctx = "palette search words",
            "pve hypervisor vm lxc start stop"
        ),
        "a-search-output" => tr!(
            ctx = "palette search words",
            "find grep output history text session log"
        ),
        "a-tailnet" => tr!(ctx = "palette search words", "tailnet vpn network machines"),
        "a-keys" => tr!(
            ctx = "palette search words",
            "fingerprint host key private key ssh-agent"
        ),
        "a-multi" => tr!(
            ctx = "palette search words",
            "broadcast type in all terminals multi-exec"
        ),
        "a-run-on" => tr!(
            ctx = "palette search words",
            "broadcast batch script many servers"
        ),
        "a-settings" => tr!(
            ctx = "palette search words",
            "preferences options font colour right-click"
        ),
        "a-term-scheme" => tr!(
            ctx = "palette search words",
            "dark terminal light terminal colour scheme color theme palette background"
        ),
        "a-snippets-panel" => tr!(ctx = "palette search words", "macro saved command"),
        "a-history-panel" => tr!(
            ctx = "palette search words",
            "macro snippets history cpu memory"
        ),
        "a-monitor-panel" => tr!(ctx = "palette search words", "cpu memory disk load top"),
        "a-nettools" => tr!(
            ctx = "palette search words",
            "ping port scan network scanner traceroute dns packet capture tcpdump wireshark pcap sniffer tftp http file server firmware"
        ),
        "a-connect" => tr!(ctx = "palette search words", "quick connect ssh telnet"),
        "a-new" => tr!(
            ctx = "palette search words",
            "add host server ssh rdp vnc serial"
        ),
        "a-reconnect" | "a-reconnect-all" => {
            tr!(ctx = "palette search words", "restart connection lost")
        }
        "a-log" => tr!(
            ctx = "palette search words",
            "record session output to a file"
        ),
        "a-record" | "a-recordings" => tr!(
            ctx = "palette search words",
            "capture play replay asciinema asciicast video of the terminal"
        ),
        "a-lock" => tr!(
            ctx = "palette search words",
            "lock screen, hide, cover the windows, away, password, privacy"
        ),
        "a-tab-dup" => tr!(
            ctx = "palette search words",
            "clone second session same host"
        ),
        "a-tab-new-window" => tr!(ctx = "palette search words", "detach undock"),
        "a-drop-terminal" => tr!(
            ctx = "palette search words",
            "quake guake hotkey global quick hide"
        ),
        "a-split-r" => tr!(
            ctx = "palette search words",
            "side by side vertical columns"
        ),
        "a-split-d" => tr!(ctx = "palette search words", "horizontal rows"),
        "a-zoom-in" => tr!(ctx = "palette search words", "bigger font text size"),
        "a-panel-sets" => tr!(
            ctx = "palette search words",
            "layout preset view focus workstation operations investigation file management arrange"
        ),
        "a-pane-look" => tr!(
            ctx = "palette search words",
            "font size character set encoding utf-8 highlighting colour color scheme read-only this pane tab"
        ),
        "a-find" => tr!(ctx = "palette search words", "search text"),
        "a-suggest" => tr!(
            ctx = "palette search words",
            "autocomplete complete completion autosuggestion history snippet"
        ),
        "a-quiet" | "a-quiet-stop" => tr!(
            ctx = "palette search words",
            "notify alert monitor silence idle done finished"
        ),
        "a-palette" => tr!(ctx = "palette search words", "command palette find command"),
        _ => return None,
    })
}

/// Whether `query` (lower case) starts at the beginning of a word of `words`.
fn has_word_start(words: &str, query: &str) -> bool {
    let words = words.to_lowercase();
    words.match_indices(query).any(|(i, _)| {
        i == 0
            || words[..i]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric())
    })
}

/// [`search_words`] in English, whatever the UI language is.
fn english_search_words(id: &str) -> Option<&'static str> {
    static EN: std::sync::OnceLock<Vec<(&'static str, &'static str)>> = std::sync::OnceLock::new();
    let t = EN.get_or_init(|| {
        myxterm_l10n::english(|| {
            (commands().iter())
                .filter_map(|c| search_words(c.id).map(|w| (c.id, w)))
                .collect()
        })
    });
    t.iter().find(|(i, _)| *i == id).map(|(_, w)| *w)
}

/// Every app command, grouped by `section` (one of [`MENUS`]) in menu order. The command bar, the menus, the macOS
/// menu bar and the palette are all built from this one list.
pub fn commands() -> Vec<Cmd> {
    commands_of(crate::edition::STORE)
}

/// The commands of one edition (a parameter, so the App Store edition's list is tested in every build).
pub(crate) fn commands_of(store: bool) -> Vec<Cmd> {
    macro_rules! c {
        ($id:literal, $sec:expr, $icon:literal, $label:expr, $action:expr) => {
            Cmd {
                id: $id,
                section: $sec,
                icon: $icon,
                label: $label,
                shortcut: crate::keybinds::label($id),
                action: || Box::new($action),
                menu: true,
                side: None,
            }
        };
    }
    // Palette only: same row, not in the menu.
    macro_rules! p {
        ($($t:tt)*) => {
            Cmd {
                menu: false,
                ..c!($($t)*)
            }
        };
    }
    // In the menu's submenu under this name.
    macro_rules! i {
        ($name:expr, $($t:tt)*) => {
            Cmd {
                side: Some($name),
                ..p!($($t)*)
            }
        };
    }
    let mut v = vec![
        c!("a-new", SESSION, "plus", tr!("New session…"), NewSession),
        c!("a-connect", SESSION, "bolt", tr!("Connect…"), QuickConnect),
        c!(
            "a-local",
            SESSION,
            "terminal",
            tr!("New local terminal"),
            NewTab
        ),
        c!("a-hosts", SESSION, "home", tr!("Go to Hosts"), ShowHosts),
        c!(
            "a-edit",
            SESSION,
            "gear",
            tr!("Edit selected session…"),
            EditSession
        ),
        p!(
            "a-files-only",
            SESSION,
            "folder",
            tr!(ctx = "session menu", "Open files only"),
            OpenFilesOnly
        ),
        // #342 item 3 (MULTI_HOST_SPLIT.md §3a): the tree's selection as one split tab.
        p!(
            "a-open-split",
            SESSION,
            "grid",
            tr!("Open selected in split"),
            OpenSelectionSplit
        ),
        p!(
            "a-open-shared",
            SESSION,
            "multi-input",
            tr!("Open selected, shared input"),
            OpenSelectionShared
        ),
        c!(
            "a-dup",
            SESSION,
            "copy",
            tr!("Duplicate selected session"),
            DuplicateSession
        ),
        c!(
            "a-actions",
            SESSION,
            "list",
            tr!("Session actions…"),
            SessionActions
        ),
        i!(
            "MobaXterm…", // l10n: not-ui product name
            "a-imp-moba",
            SESSION,
            "import",
            tr!("Import from MobaXterm…"),
            ImportMobaXterm
        ),
        i!(
            "PuTTY…", // l10n: not-ui product name
            "a-imp-putty",
            SESSION,
            "import",
            tr!("Import from PuTTY…"),
            ImportPutty
        ),
        i!(
            "SecureCRT…", // l10n: not-ui product name
            "a-imp-crt",
            SESSION,
            "import",
            tr!("Import from SecureCRT…"),
            ImportSecureCrt
        ),
        i!(
            "Xshell…", // l10n: not-ui product name
            "a-imp-xsh",
            SESSION,
            "import",
            tr!("Import from Xshell…"),
            ImportXshell
        ),
        i!(
            "WindTerm…", // l10n: not-ui product name
            "a-imp-windterm",
            SESSION,
            "import",
            tr!("Import from WindTerm…"),
            ImportWindTerm
        ),
        i!(
            tr!(ctx = "import source", "CSV table…"),
            "a-imp-csv",
            SESSION,
            "import",
            tr!("Import from a CSV table…"),
            ImportCsv
        ),
        i!(
            tr!(ctx = "import source", "Other programs…"),
            "a-imp-other",
            SESSION,
            "import",
            tr!("Import from another program…"),
            ImportOther
        ),
        p!(
            "a-external-tools",
            SESSION,
            "bolt",
            tr!("External tools…"),
            ExternalTools
        ),
        p!(
            "a-desktop-shortcut",
            SESSION,
            "link",
            tr!("Desktop shortcut…"),
            DesktopShortcut
        ),
        p!(
            "a-folder-menu",
            SESSION,
            "folder",
            tr!("Open folders in MyXterm…"),
            FolderMenu
        ),
        p!(
            "a-link-programs",
            SESSION,
            "link",
            tr!("Open ssh:// links here…"),
            LinkPrograms
        ),
        p!(
            "a-add-many",
            SESSION,
            "plus",
            tr!("Add many sessions…"),
            AddMany
        ),
        p!(
            "a-exp-csv",
            SESSION,
            "download",
            tr!("Export sessions as CSV…"),
            ExportCsv
        ),
        p!(
            "a-deleted",
            SESSION,
            "trash",
            tr!("Recently deleted sessions…"),
            RecentlyDeleted
        ),
        p!(
            "a-reach",
            SESSION,
            "pulse",
            tr!(ctx = "session menu", "Check selected hosts"),
            CheckHosts
        ),
        c!(
            "a-reconnect",
            SESSION,
            "refresh",
            tr!("Reconnect this tab"),
            ReconnectDropped
        ),
        p!(
            "a-reconnect-all",
            SESSION,
            "refresh",
            tr!("Reconnect all dropped tabs"),
            ReconnectAllDropped
        ),
        c!(
            "a-close",
            SESSION,
            "close",
            tr!("Close tab or pane"),
            CloseTab
        ),
        c!("a-copy", EDIT, "copy", tr!("Copy"), Copy),
        c!("a-paste", EDIT, "file", tr!("Paste"), Paste),
        p!(
            "a-own-highlighting",
            EDIT,
            "pencil",
            tr!("Your own highlighting…"),
            OwnHighlighting
        ),
        // TERM-121: for a remote desktop's sign-in screen and consoles, where no paste arrives.
        c!(
            "a-type-clipboard",
            EDIT,
            "keyboard",
            tr!("Type clipboard as keys…"),
            TypeClipboard
        ),
        c!("a-find", EDIT, "search", tr!("Find in scrollback"), Find),
        // TERM-014: save the output on demand, right above Clear scrollback (people save, then clear; R1 Q7).
        c!(
            "a-save-out",
            EDIT,
            "download",
            tr!("Save output to file…"),
            SaveOutput
        ),
        c!(
            "a-save-html",
            EDIT,
            "download",
            tr!("Save output as HTML…"),
            SaveOutputHtml
        ),
        p!(
            "a-save-screen",
            EDIT,
            "download",
            tr!("Save visible screen to file…"),
            SaveScreen
        ),
        p!(
            "a-save-ansi",
            EDIT,
            "download",
            tr!("Save output with colours…"),
            SaveOutputAnsi
        ),
        p!(
            "a-save-selection",
            EDIT,
            "download",
            tr!("Save selection to file…"),
            SaveSelection
        ),
        c!(
            "a-prev-prompt",
            EDIT,
            "arrow-up",
            tr!("Previous prompt"),
            PrevPrompt
        ),
        c!(
            "a-next-prompt",
            EDIT,
            "arrow-down",
            tr!("Next prompt"),
            NextPrompt
        ),
        c!(
            "a-copy-output",
            EDIT,
            "copy",
            tr!("Copy last command output"),
            CopyLastOutput
        ),
        // TERM-148: palette only (the menus are at their 12-row cap).
        p!(
            "a-copy-command",
            EDIT,
            "copy",
            tr!("Copy command and its output"),
            CopyCommandAndOutput
        ),
        // TERM-123: palette only (the menus are at their 12-row cap).
        p!(
            "a-line-times",
            EDIT,
            "clock",
            tr!("Line times in this pane"),
            ToggleLineTimes
        ),
        // SAFE-002: the menus are full; the plate on the strip unlocks too.
        p!(
            "a-watch",
            EDIT,
            "lock",
            tr!("Watch only (lock input)"),
            ToggleWatchOnly
        ),
        // TERM-117.
        p!(
            "a-copy-mode",
            EDIT,
            "copy",
            tr!(ctx = "command", "Copy mode"),
            CopyMode
        ),
        p!(
            "a-pick-text",
            EDIT,
            "copy",
            tr!("Pick text on the screen"),
            PickText
        ),
        // TERM-147: the menus are full.
        p!(
            "a-suggest",
            EDIT,
            "clock",
            tr!("Suggest a command"),
            SuggestCommand
        ),
        p!(
            "a-copy-times",
            EDIT,
            "copy",
            tr!("Copy with line times"),
            CopyWithTimes
        ),
        // TERM-146: also in the pane's right-click menu.
        p!(
            "a-long-lines",
            EDIT,
            "arrow-right",
            tr!("Do not wrap long lines"),
            ToggleLongLines
        ),
        // TERM-108: also in the pane's right-click menu.
        p!(
            "a-pane-look",
            EDIT,
            "gear",
            tr!("This terminal's settings\u{2026}"),
            ThisTerminal
        ),
        p!(
            "a-scroll-left",
            EDIT,
            "chevron-left",
            tr!("Scroll to the left"),
            ScrollLeft
        ),
        p!(
            "a-scroll-right",
            EDIT,
            "chevron-right",
            tr!("Scroll to the right"),
            ScrollRight
        ),
        // TERM-145: one switch, listed under the name of what it would do now (the pane menu is at its row cap).
        p!(
            "a-quiet",
            EDIT,
            "clock",
            tr!("Tell me when it goes quiet"),
            ToggleQuietWatch
        ),
        p!(
            "a-quiet-stop",
            EDIT,
            "clock",
            tr!("Stop waiting for quiet"),
            ToggleQuietWatch
        ),
        c!("a-links", EDIT, "link", tr!("Links on screen…"), FocusLinks),
        c!(
            "a-clear",
            EDIT,
            "refresh",
            tr!("Clear scrollback"),
            ClearScrollback
        ),
        // SER-102: palette only.
        p!(
            "a-serial-lines",
            EDIT,
            "bolt",
            tr!("Serial port lines…"),
            SerialLines
        ),
        // TERM-118: palette only, the Edit menu is full.
        p!(
            "a-paste-history",
            EDIT,
            "list",
            tr!("Paste history\u{2026}"),
            PasteHistory
        ),
        p!(
            "a-compose",
            EDIT,
            "pencil",
            tr!("Compose text\u{2026}"),
            ComposeText
        ),
        c!(
            "a-palette",
            EDIT,
            "search",
            tr!("Search or connect…"),
            OpenPalette
        ),
        c!(
            "a-fullscreen",
            VIEW,
            "maximize",
            tr!(ctx = "view menu", "Full screen"),
            ToggleFullScreen
        ),
        c!(
            "a-focus-view",
            VIEW,
            "maximize",
            tr!(ctx = "view menu", "Focus view"),
            ToggleFocusView
        ),
        // APP-010: palette only (View is at its 12-row cap).
        p!(
            "a-panel-sets",
            VIEW,
            "panel-right",
            tr!("Panel sets\u{2026}"),
            OpenPanelSets
        ),
        c!(
            "a-sidebar",
            VIEW,
            "sidebar",
            tr!("Sessions sidebar"),
            ToggleSidebar
        ),
        c!(
            "a-ssh-config",
            VIEW,
            "list",
            tr!("Hosts from ~/.ssh/config"),
            ToggleSshConfigHosts
        ),
        // The keyboard's way to a click on the header of a group in the sidebar.
        p!(
            "a-fold-local",
            VIEW,
            "sidebar",
            tr!("Fold or unfold Local"),
            FoldLocal
        ),
        p!(
            "a-fold-favorites",
            VIEW,
            "sidebar",
            tr!("Fold or unfold Favorites"),
            FoldFavorites
        ),
        p!(
            "a-fold-ssh-config",
            VIEW,
            "sidebar",
            tr!("Fold or unfold ~/.ssh/config"),
            FoldSshConfig
        ),
        // Issue #448: the keyboard's way to what dragging the sidebar's edge does.
        p!(
            "a-sidebar-wider",
            VIEW,
            "sidebar",
            tr!("Widen the sidebar"),
            WidenSidebar
        ),
        p!(
            "a-sidebar-narrower",
            VIEW,
            "sidebar",
            tr!("Narrow the sidebar"),
            NarrowSidebar
        ),
        p!(
            "a-sort-top",
            VIEW,
            "arrow-down",
            tr!("Sort top level by name"),
            SortTopLevel
        ),
        c!(
            "a-files",
            VIEW,
            "panel-right",
            tr!("Files panel"),
            ToggleFiles
        ),
        // The keyboard's way to what dragging its handle does.
        p!(
            "a-files-wider",
            VIEW,
            "panel-right",
            tr!("Widen the Files panel"),
            WidenFiles
        ),
        p!(
            "a-files-narrower",
            VIEW,
            "panel-right",
            tr!("Narrow the Files panel"),
            NarrowFiles
        ),
        p!(
            "a-transfers-taller",
            VIEW,
            "panel-right",
            tr!("Taller transfer list"),
            TallerTransfers
        ),
        p!(
            "a-transfers-shorter",
            VIEW,
            "panel-right",
            tr!("Shorter transfer list"),
            ShorterTransfers
        ),
        p!(
            "a-transfers-fold",
            VIEW,
            "panel-right",
            tr!("Fold or unfold transfers"),
            FoldTransfers
        ),
        // Issue #202.
        c!(
            "a-history-panel",
            VIEW,
            "list",
            tr!("Commands, monitor, snippets"),
            ToggleHistoryPanel
        ),
        // SESS-128: palette only (View is at its 12-row cap); a page of the panel above.
        p!(
            "a-details",
            VIEW,
            "list",
            tr!("Session details"),
            ToggleSessionDetails
        ),
        // Palette only since the Commands panel went in (View is at its 12-row cap): also in Settings.
        p!(
            "a-files-auto",
            VIEW,
            "panel-right",
            tr!("Open Files automatically"),
            ToggleFilesAuto
        ),
        // SFTP-006: palette only (F4 and the Edit button in the Files panel; the View menu has no room).
        p!(
            "a-files-edit",
            VIEW,
            "file",
            tr!("Edit in local editor"),
            EditInLocalEditor
        ),
        // SFTP-101: it only shows the card, or ends the mode.
        p!(
            "a-files-root",
            VIEW,
            "lock",
            tr!("Files as root (sudo)"),
            crate::FilesAsRoot
        ),
        p!(
            "a-files-preview",
            VIEW,
            "eye",
            tr!("Preview the selected file"),
            PreviewFile
        ),
        p!(
            "a-files-pause",
            VIEW,
            "panel-right",
            tr!("Pause or resume transfers"),
            PauseTransfers
        ),
        c!(
            "a-bar-pin",
            VIEW,
            "pin",
            tr!("Pin or unpin command bar"),
            ToggleCommandBar
        ),
        // Palette only since issue #337 (View is at its 12-row cap and Full screen went in): also in Settings.
        p!(
            "a-bar-labels",
            VIEW,
            "list",
            tr!("Command bar labels"),
            ToggleCommandBarLabels
        ),
        c!("a-zoom-in", VIEW, "plus", tr!("Zoom in"), ZoomIn),
        c!("a-zoom-out", VIEW, "minus", tr!("Zoom out"), ZoomOut),
        c!("a-zoom-0", VIEW, "refresh", tr!("Actual size"), ZoomReset),
        // Asked for by a user (2026-12-25): a light window with a dark terminal, without a trip to Settings.
        p!(
            "a-term-scheme",
            VIEW,
            "terminal",
            tr!("Colours of all terminals\u{2026}"),
            TerminalColours
        ),
        i!(
            tr!(ctx = "theme", "System"),
            "a-theme-system",
            VIEW,
            "eye",
            tr!("Theme: follow system"),
            ThemeSystem
        ),
        i!(
            tr!(ctx = "theme menu", "Dark"),
            "a-theme-dark",
            VIEW,
            "eye",
            tr!("Theme: dark"),
            ThemeDark
        ),
        i!(
            tr!(ctx = "theme", "Graphite"),
            "a-theme-graphite",
            VIEW,
            "eye",
            tr!("Theme: graphite"),
            ThemeGraphite
        ),
        i!(
            tr!(ctx = "theme menu", "Light"),
            "a-theme-light",
            VIEW,
            "eye",
            tr!("Theme: light"),
            ThemeLight
        ),
        i!(
            tr!(ctx = "setting value", "High contrast"),
            "a-theme-hc",
            VIEW,
            "eye",
            tr!("Theme: high contrast"),
            ThemeHighContrast
        ),
        // TERM-101: what its key does, for a desktop that keeps the key and for finding it at all.
        p!(
            "a-drop-terminal",
            VIEW,
            "terminal",
            tr!("Show drop-down terminal"),
            ToggleDropTerminal
        ),
        // Palette only: the icon's own menu has it, too.
        p!(
            "a-tray-hide",
            VIEW,
            "minus",
            crate::workspace::tray_view::hide_label(),
            HideToIcon
        ),
        p!(
            "a-tabs-side",
            VIEW,
            "sidebar",
            tr!("Tabs as a list at the side"),
            ToggleTabsSide
        ),
        // TERM-120, palette only: the View menu is at its cap.
        p!(
            "a-tiles-2",
            VIEW,
            "columns",
            tr!("Tiles: two tabs side by side"),
            TilesTwo
        ),
        p!(
            "a-tiles-4",
            VIEW,
            "columns",
            tr!("Tiles: four tabs as a grid"),
            TilesFour
        ),
        p!(
            "a-tiles-all",
            VIEW,
            "columns",
            tr!("Tiles: all tabs as a grid"),
            TilesAll
        ),
        p!(
            "a-tiles-apart",
            VIEW,
            "columns",
            tr!("Tiles: back to tabs"),
            TilesApart
        ),
        c!(
            "a-split-r",
            PANE,
            "split-right",
            tr!("Split right"),
            SplitRight
        ),
        c!(
            "a-split-d",
            PANE,
            "split-down",
            tr!("Split down"),
            SplitDown
        ),
        // Also in the pane's right-click menu, and under Move tab in the tab menu (the menu bar's Pane menu is full).
        p!(
            "a-pane-to-tab",
            PANE,
            "split-right",
            tr!("Move pane to new tab"),
            MovePaneToTab
        ),
        // Issue #213: opens the tab menu's list of the tabs this one can join.
        p!(
            "a-split-with-tab",
            PANE,
            "split-right",
            tr!("Split with an open tab\u{2026}"),
            SplitWithTab
        ),
        // Issue #342: the tab menu has them too (Pin, group or move tab ›).
        p!(
            "a-tab-new-window",
            PANE,
            "desktop",
            tr!("Move tab to new window"),
            MoveTabToNewWindow
        ),
        p!(
            "a-tab-main-window",
            PANE,
            "desktop",
            tr!("Move tab to main window"),
            MoveTabToMainWindow
        ),
        c!(
            "a-layout",
            PANE,
            "grid",
            tr!("Change split layout"),
            CycleLayout
        ),
        // Palette only: the Pane menu is at its 12-row cap; double-click on a divider is the pointer route.
        p!(
            "a-size-eq",
            PANE,
            "columns",
            tr!("Equal pane sizes"),
            EqualPaneSizes
        ),
        // Keyboard resize of the focused pane's divider (5 % a step). ⌃⌘ arrows on macOS; Windows and Linux have no safe
        // chord for it (UI_SPEC §6 amendment, BUG-048), so these rows and dragging the divider are the routes there.
        p!(
            "a-size-l",
            PANE,
            "chevron-left",
            tr!("Move divider left"),
            ResizePaneLeft
        ),
        p!(
            "a-size-r",
            PANE,
            "chevron-right",
            tr!("Move divider right"),
            ResizePaneRight
        ),
        p!(
            "a-size-u",
            PANE,
            "chevron-up",
            tr!("Move divider up"),
            ResizePaneUp
        ),
        p!(
            "a-size-d",
            PANE,
            "chevron-down",
            tr!("Move divider down"),
            ResizePaneDown
        ),
        // B45 review S1: who and where of the focused pane, whole, when its identity strip cuts it.
        p!(
            "a-who",
            PANE,
            "info",
            tr!(
                ctx = "palette: the focused pane's identity",
                "Show who and where"
            ),
            ShowPaneIdentity
        ),
        c!("a-next", PANE, "chevron-right", tr!("Next pane"), NextPane),
        c!(
            "a-prev",
            PANE,
            "chevron-left",
            tr!("Previous pane"),
            PrevPane
        ),
        // TERM-014: per pane; the strip shows LOG while it runs.
        c!(
            "a-log",
            PANE,
            "file",
            tr!("Start or stop logging"),
            ToggleLogging
        ),
        // REC-001: per pane; the strip and the tab show REC while it runs. (The Pane and Tools menus are full.)
        p!(
            "a-record",
            PANE,
            "record",
            tr!("Start or stop recording"),
            ToggleRecording
        ),
        c!(
            "a-next-tab",
            PANE,
            "chevron-right",
            tr!("Next tab"),
            NextTab
        ),
        c!(
            "a-prev-tab",
            PANE,
            "chevron-left",
            tr!("Previous tab"),
            PrevTab
        ),
        c!("a-tabs", PANE, "list", tr!("Go to open tab…"), ShowOpenTabs),
        c!(
            "a-notes",
            PANE,
            "close",
            tr!("Dismiss pane notes"),
            DismissPaneNotes
        ),
        c!("a-rename-tab", PANE, "file", tr!("Rename tab…"), RenameTab),
        // TAB_MENU_R1: the active tab's context menu from the keyboard (inside a terminal Shift+F10 is the shell's).
        c!(
            "a-tab-actions",
            PANE,
            "list",
            tr!("Tab actions…"),
            TabActions
        ),
        // TERM-110: palette only, the menus are full.
        p!(
            "a-lock-title",
            PANE,
            "file",
            tr!("Lock tab title"),
            ToggleTitleLock
        ),
        // APP-126: palette only, and in the tab menu (Pin, group or move tab ›).
        p!(
            "a-tab-pin",
            PANE,
            "pin",
            tr!("Pin or unpin tab"),
            TogglePinTab
        ),
        p!(
            "a-group-new",
            PANE,
            "folder-plus",
            tr!("New tab group from this tab…"),
            NewTabGroup
        ),
        p!(
            "a-group-add",
            PANE,
            "folder",
            tr!("Add tab to a group…"),
            AddTabToGroup
        ),
        p!(
            "a-group-fold",
            PANE,
            "chevron-down",
            tr!("Fold or unfold tab group"),
            FoldTabGroup
        ),
        p!(
            "a-group-actions",
            PANE,
            "list",
            tr!("Tab group actions…"),
            TabGroupActions
        ),
        // Palette only (the Pane menu is full at 12 rows): also in the tab menu and on their shortcuts.
        p!(
            "a-tab-left",
            PANE,
            "chevron-left",
            tr!("Move tab left"),
            MoveTabLeft
        ),
        p!(
            "a-tab-right",
            PANE,
            "chevron-right",
            tr!("Move tab right"),
            MoveTabRight
        ),
        // SESS-106: Duplicate (tab menu, D) opens a new shell on a built-in SSH tab's connection; this one signs in
        // anew (X11, or a deliberately separate connection).
        p!(
            "a-tab-dup",
            PANE,
            "copy",
            tr!("Duplicate tab"),
            DuplicateTab
        ),
        p!(
            "a-tab-dup-new",
            PANE,
            "copy",
            tr!("Duplicate, new sign-in"),
            DuplicateTabNewSignIn
        ),
        // TERM-125 (issue #202): in Tools; no shortcut in v1 (review CMD_HISTORY_R1 M1: ⌘⇧H / Ctrl+Shift+H is Go to Hosts).
        c!(
            "a-history",
            TOOLS,
            "list",
            tr!("Command history…"),
            CommandHistory
        ),
        c!("a-creds", TOOLS, "key", tr!("Credentials"), OpenCredentials),
        c!(
            "a-keys",
            TOOLS,
            "lock",
            tr!("SSH keys and known hosts"),
            OpenSshKeys
        ),
        c!("a-tunnels", TOOLS, "link", tr!("Tunnels"), OpenTunnels),
        c!(
            "a-nettools",
            TOOLS,
            "globe",
            tr!("Network tools"),
            OpenNetTools
        ),
        p!(
            "a-recordings",
            TOOLS,
            "play",
            tr!("Recordings"),
            OpenRecordings
        ),
        c!(
            "a-containers",
            TOOLS,
            "dev-container",
            tr!("Containers of this host\u{2026}"),
            HostContainers
        ),
        // Palette only: the Tools menu is full.
        p!(
            "a-kube",
            TOOLS,
            "dev-container",
            tr!("Kubernetes pods\u{2026}"),
            KubePods
        ),
        p!(
            "a-virt",
            TOOLS,
            "server",
            tr!("Proxmox virtual machines\u{2026}"),
            VirtualMachines
        ),
        p!(
            "a-search-output",
            TOOLS,
            "search",
            tr!("Search terminals, logs and recordings\u{2026}"),
            SearchOutput
        ),
        p!(
            "a-tailnet",
            TOOLS,
            "globe",
            tr!("Tailscale devices\u{2026}"),
            TailnetDevices
        ),
        p!(
            "a-tmux",
            TOOLS,
            "terminal",
            tr!("tmux sessions of this host\u{2026}"),
            TmuxSessions
        ),
        // TERM-113: for a tab that shows a tmux window; anywhere else they say so.
        p!(
            "a-tmux-zoom",
            TOOLS,
            "terminal",
            tr!("tmux: zoom pane on or off"),
            TmuxZoom
        ),
        p!(
            "a-tmux-end",
            TOOLS,
            "terminal",
            tr!("tmux: end this window\u{2026}"),
            TmuxEndWindow
        ),
        // SSH-002: palette only, for the same reason.
        p!(
            "a-conn-details",
            TOOLS,
            "info",
            tr!(ctx = "command and its list", "Connection details"),
            ConnectionDetails
        ),
        // MON-001: palette only (Tools is at its 12-row cap); View > Commands and host monitor shows the same panel.
        p!(
            "a-monitor-panel",
            TOOLS,
            "list",
            tr!("Host monitor"),
            ToggleMonitorPanel
        ),
        p!(
            "a-snippets-panel",
            TOOLS,
            "list",
            tr!("Snippets"),
            ToggleSnippetsPanel
        ),
        // AUTO-002: opens the tab with the sidebar selection; nothing runs from here.
        c!(
            "a-run-on",
            TOOLS,
            "server",
            tr!("Run command on hosts…"),
            RunOnHosts
        ),
        c!(
            "a-multi",
            TOOLS,
            "multi-input",
            tr!("Multi-input"),
            ToggleMultiInput
        ),
        // MULTI_HOST_SPLIT.md §3b: the focused pane, from the keyboard. No shortcut: including a PROD host is
        // deliberate (for one, the keyboard goes to the pane's own control, where it takes two presses).
        p!(
            "a-mi-include",
            TOOLS,
            "multi-input",
            tr!("Multi-input: include pane"),
            MultiInputIncludePane
        ),
        p!(
            "a-mi-exclude",
            TOOLS,
            "multi-input",
            tr!("Multi-input: exclude pane"),
            MultiInputExcludePane
        ),
        // The Ready strip's "Not now" from the keyboard (Fable MI-B S6): the strip's buttons are never in a
        // terminal's Tab order.
        p!(
            "a-mi-not-now",
            TOOLS,
            "multi-input",
            tr!("Multi-input: not now"),
            MultiInputNotNow
        ),
        c!(
            "a-xquartz",
            TOOLS,
            "monitor",
            tr!("Start XQuartz (X11)"),
            StartXQuartz
        ),
        c!("a-settings", TOOLS, "gear", tr!("Settings…"), OpenSettings),
        // WS-001 (WORKSPACES_R1 Q8): Tools has room; the rest is palette only.
        c!(
            "a-save-ws",
            TOOLS,
            "download",
            tr!("Save workspace…"),
            SaveWorkspace
        ),
        c!(
            "a-workspaces",
            TOOLS,
            "grid",
            tr!("Workspaces…"),
            OpenWorkspaces
        ),
        p!(
            "a-save-template",
            TOOLS,
            "copy",
            tr!("Save tabs as template…"),
            SaveTemplate
        ),
        p!(
            "a-connect-cold",
            TOOLS,
            "plug",
            tr!("Connect all eligible tabs"),
            ConnectColdTabs
        ),
        // SFTP-005: the Session menu is at its 12-row cap, so this lives in Tools (and the palette, the dock header).
        c!(
            "a-commander",
            TOOLS,
            "columns",
            tr!("Open in Commander"),
            OpenCommander
        ),
        c!(
            "a-updates",
            HELP,
            "arrow-down",
            tr!("Updates…"),
            OpenUpdates
        ),
        c!(
            "a-check-updates",
            HELP,
            "refresh",
            tr!("Check for updates"),
            CheckForUpdates
        ),
        c!("a-help", HELP, "file", tr!("Help pages"), OpenHelp),
        c!(
            "a-notices",
            HELP,
            "info",
            crate::workspace::notices::title(),
            ShowNotices
        ),
        c!(
            "a-my-data",
            HELP,
            "folder",
            tr!("Where is my data?"),
            OpenMyData
        ),
        c!(
            "a-shortcuts",
            HELP,
            "keyboard",
            tr!("Keyboard shortcuts"),
            ShowShortcuts
        ),
        c!(
            "a-change-keys",
            HELP,
            "keyboard",
            tr!("Change shortcuts…"),
            ChangeShortcuts
        ),
        c!("a-lock", HELP, "lock", tr!("Lock MyXterm"), LockApp),
        c!("a-about", HELP, "info", tr!("About MyXterm"), OpenAbout),
    ];
    // MCP-001 design 7.8 / step-3 review M10: in the palette, whatever is on screen.
    #[cfg(feature = "agents")]
    v.insert(
        // Kept with the other Tools commands: each menu is one contiguous run (DES-006).
        v.iter()
            .rposition(|c| c.section == TOOLS)
            .map_or(v.len(), |i| i + 1),
        p!(
            "a-agents-stop",
            TOOLS,
            "close",
            tr!(ctx = "palette command", "Stop all agents"),
            StopAllAgents
        ),
    );
    #[cfg(feature = "agents")]
    v.insert(
        v.iter()
            .rposition(|c| c.section == TOOLS)
            .map_or(v.len(), |i| i + 1),
        p!(
            "a-agents-page",
            TOOLS,
            "server",
            tr!(ctx = "palette command", "AI agents"),
            OpenAgentsPage
        ),
    );
    // XQuartz exists on macOS only: a greyed row elsewhere tells nobody anything.
    if !crate::platform::IS_MAC {
        v.retain(|c| c.id != "a-xquartz");
    }
    v.retain(|c| crate::edition::has_command(store, c.id));
    if store {
        let about = v.iter().position(|c| c.id == "a-about").unwrap_or(v.len());
        v.insert(
            about,
            c!(
                "a-edition",
                HELP,
                "info",
                tr!("About this edition"),
                AboutEdition
            ),
        );
    }
    v
}

/// Fuzzy score of `query` against `text` (higher is better), or `None` when some query word does not match.
/// Each space-separated word must appear as an ordered subsequence; contiguous runs and word starts score higher.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    fuzzy_lowered(&query.to_lowercase(), text)
}

/// [`fuzzy_score`] for a query that is already lower-cased (one query scored against many texts).
fn fuzzy_lowered(query: &str, text: &str) -> Option<i32> {
    let hay = text.to_lowercase();
    crate::host_index::score_lowered(query.split_whitespace(), &hay, hay.chars().count())
}

/// One palette row (UI_SPEC §3.2: one box, fixed groups).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// An open tab (index into the workspace's tabs): activating it switches to the tab.
    Tab(usize),
    /// A saved or imported session, by id. An open one focuses its tab, never a duplicate.
    Host(String),
    /// A command, by index into [`commands`].
    Command(usize),
    /// Connect to what was typed (`user@host`, an `ssh …` command or an `ssh://` URL).
    Connect(String),
    /// A saved workspace, by id: opens its tabs as cold tabs after the open ones (WS-001; nothing connects).
    Workspace(String),
    /// A template, by id: a new set of cold tabs from it.
    Template(String),
    /// A setting, by index into the settings table: opens Settings at its row.
    Setting(usize),
    /// A snippet, by id: its text goes into the terminal in front, without Enter (AUTO-001).
    Snippet(String),
    /// A saved tunnel, by id: opens the Tunnels page, starts nothing.
    Tunnel(String),
    /// Look for what was typed in the open terminals, the session logs and the recordings (SRCH-001).
    Output(String),
}

impl Item {
    /// The group caption the palette draws where the kind of row changes.
    pub fn group(&self, empty_query: bool) -> Option<&'static str> {
        match self {
            Item::Tab(_) => Some(tr!(ctx = "palette group", "Open tabs")),
            Item::Host(_) if empty_query => Some(tr!(ctx = "palette group", "Recent hosts")),
            Item::Host(_) => Some(tr!(ctx = "palette group", "Hosts")),
            Item::Command(_) => Some(tr!(ctx = "palette group", "Commands")),
            Item::Workspace(_) | Item::Template(_) => {
                Some(tr!(ctx = "palette group", "Workspaces"))
            }
            Item::Snippet(_) => Some(tr!(ctx = "palette group", "Snippets")),
            Item::Setting(_) => Some(tr!(ctx = "palette group", "Settings")),
            Item::Tunnel(_) => Some(tr!(ctx = "palette group", "Tunnels")),
            Item::Output(_) => Some(tr!(ctx = "palette group", "What terminals showed")),
            Item::Connect(_) => None,
        }
    }
}

/// An open tab as the palette sees it (the workspace fills these in; the current tab and Hosts are left out).
#[derive(Clone, Debug, Default)]
pub struct TabRow {
    pub index: usize,
    pub title: String,
    /// `user@host`, or the shell for a local tab: what the tab is connected to.
    pub host: String,
    pub env: Option<String>,
    /// 0 = activated most recently.
    pub recency: usize,
}

/// A saved tunnel as the palette sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TunnelRow {
    pub id: String,
    pub name: String,
    /// `127.0.0.1:8080 → db1:5432`.
    pub way: String,
}

/// The saved tunnels that match a typed query.
pub fn tunnel_rows(query: &str, tunnels: &[TunnelRow]) -> Vec<Item> {
    let mut rows: Vec<(i32, Item)> = (tunnels.iter())
        .filter_map(|t| {
            let name = fuzzy_score(query, &t.name).map(|s| s + 2);
            let best = name.max(fuzzy_score(query, &t.way))?;
            Some((best, Item::Tunnel(t.id.clone())))
        })
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.0));
    rows.truncate(MAX_TUNNELS);
    rows.into_iter().map(|r| r.1).collect()
}

/// At most this many tunnels.
const MAX_TUNNELS: usize = 5;

/// What the palette lists from (borrowed from the workspace for one query).
pub struct Sources<'a> {
    pub tabs: &'a [TabRow],
    /// Saved sessions, then ~/.ssh/config imports.
    pub hosts: &'a [&'a myxterm_sessions::Entry],
    /// Recently opened session ids, newest first.
    pub recent: &'a [String],
    pub cmds: &'a [Cmd],
    /// Commands that can't act right now: hidden (a row that silently does nothing teaches distrust, R3 P6).
    pub hidden: &'a dyn Fn(&str) -> bool,
    /// Saved workspaces and templates (typed queries only; ranked after everything else, WORKSPACES_R1 Q8).
    pub workspaces: &'a [WorkspaceRow],
    /// Typed queries only, after the hosts and commands and before the workspaces; never preselected.
    pub snippets: &'a [myxterm_snippets::Snippet],
    /// Typed queries only, after the snippets (UI_SPEC §3.2).
    pub settings: &'a [crate::workspace::settings_page::SettingDef],
}

/// At most this many settings: a short word fits many of them.
const MAX_SETTINGS: usize = 6;

/// The settings whose name matches `lowered`, or that have a search word starting with it. Their long help is not
/// searched here: Settings' own search does that. Only those that Settings shows on this computer (BUG-304).
pub(crate) fn setting_rows(
    store: bool,
    lowered: &str,
    all: &[crate::workspace::settings_page::SettingDef],
) -> Vec<(i32, Item)> {
    let word = lowered.trim();
    let mut out: Vec<(i32, Item)> = (all.iter().enumerate())
        .filter(|(_, d)| crate::workspace::settings_page::shown_in(store, d))
        .filter_map(|(i, d)| {
            let (label, en) = (d.label.t(), d.label.en());
            let named = fuzzy_lowered(lowered, &label);
            let named = named.max(fuzzy_lowered(lowered, &en).map(|s| s - 1));
            let other = word.chars().count() > 2
                && [d.synonyms.t(), d.synonyms.en()]
                    .iter()
                    .any(|w| has_word_start(w, word));
            named
                .max(other.then_some(0))
                .map(|sc| (sc, Item::Setting(i)))
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    out.truncate(MAX_SETTINGS);
    out
}

/// A saved workspace or template as the palette sees it.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceRow {
    pub id: String,
    pub name: String,
    pub template: bool,
}

/// The curated commands of the empty state (design review R3 P1), in this order.
pub const EMPTY_COMMANDS: [&str; 6] = [
    "a-new",
    if crate::edition::STORE {
        "a-connect"
    } else {
        "a-local"
    },
    "a-split-r",
    "a-files",
    "a-find",
    "a-settings",
];
/// Rows per group in the empty state.
pub const EMPTY_TABS: usize = 5;
pub const EMPTY_HOSTS: usize = 5;
/// At most this many rows for a typed query.
pub const MAX_ROWS: usize = 50;

/// The saved session a palette command ("Edit selected session…", "Duplicate…", "Session actions…") acts on: the one
/// selected when the palette opened, else the current selection; never the local shell row.
pub fn session_target(at_open: Option<&str>, now: Option<&str>) -> Option<String> {
    at_open
        .filter(|id| *id != "local")
        .or(now.filter(|id| *id != "local"))
        .map(str::to_string)
}

/// Commands that open the palette itself: never listed inside it.
const SELF_COMMANDS: [&str; 2] = ["a-palette", "a-connect"];

/// Text the palette offers to connect to: `user@host`, `ssh …` or `ssh://…`.
/// `rdp://[user@]host[:port]` or `vnc://host[:port]` typed in the Connect box: an unsaved RDP/VNC session
/// (lab finding 2026-11-29: the box took only SSH). IPv6 hosts in brackets. `None` for anything else.
pub fn desktop_entry(query: &str) -> Option<myxterm_sessions::Entry> {
    use myxterm_sessions::Kind;
    let q = query.trim();
    let (kind, rest) = match q.strip_prefix("rdp://") {
        Some(r) => (Kind::Rdp, r),
        None => (Kind::Vnc, q.strip_prefix("vnc://")?),
    };
    let rest = rest.trim_end_matches('/');
    let (user, hostport) = match rest.rsplit_once('@') {
        Some((u, h)) if kind == Kind::Rdp && !u.is_empty() => (Some(u), h),
        Some(_) => return None,
        None => (None, rest),
    };
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        let (h, tail) = v6.split_once(']')?;
        let port = match tail.strip_prefix(':') {
            Some(p) => Some(p.parse::<u16>().ok().filter(|p| *p != 0)?),
            None if tail.is_empty() => None,
            None => return None,
        };
        (h, port)
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h, Some(p.parse::<u16>().ok().filter(|p| *p != 0)?)),
            None => (hostport, None),
        }
    };
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_'));
    // A Windows account may hold spaces and any letters (`rdp://CORP\John Smith@host`): the RDP rules, not SSH's.
    let user = user.map(str::trim);
    if !host_ok || user.is_some_and(|u| !crate::remote_desktop::valid_desktop_user(u)) {
        return None;
    }
    let mut e = myxterm_sessions::entry(host, host, user, port);
    e.kind = kind;
    Some(e)
}

pub fn looks_like_connect(query: &str) -> bool {
    let q = query.trim();
    q.contains('@') || q.starts_with("ssh ") || q.starts_with("ssh://")
}

/// A typed address with no user that is clearly one (issue #465): an IP address, `host:port` or a name with a dot. A
/// single word is a search; `ssh word` connects to it.
fn bare_address(query: &str) -> bool {
    let q = query.trim();
    if looks_like_connect(q) || q.contains(char::is_whitespace) || q.contains("://") {
        return false;
    }
    if q.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let Ok((_, host, port)) = crate::connect::parse_destination(q) else {
        return false;
    };
    let dotted = host.contains('.')
        && host.split('.').all(|l| !l.is_empty())
        && !host.chars().all(|c| c.is_ascii_digit() || c == '.');
    crate::connect::parse(q).is_ok()
        && (dotted || port.is_some() || host.parse::<std::net::IpAddr>().is_ok())
}

/// Rows for `query`, best first, and how many matched in all (the footer's "N of M").
///
/// Empty query: open tabs (most recent first, at most 5) → recent hosts (at most 5; favourites when there is no
/// history) → the six curated commands. Never the whole inventory in store order, and imports only when typed.
/// Typed: tabs (title, host, environment), commands and hosts fuzzy-scored together, ties in that order; a parsable
/// `user@host` or `ssh` command is offered first.
///
/// Scores the hosts on every call: the tests' way in. The app keeps the scored hosts and calls [`items_with`].
#[cfg(test)]
pub fn items(query: &str, src: &Sources) -> (Vec<Item>, usize) {
    if query.trim().is_empty() {
        return items_with(query, src, &HostHits::default());
    }
    let mut index = crate::host_index::PaletteHosts::default();
    index.refresh((0, 0), src.hosts.iter().copied());
    items_with(query, src, index.hits(query, MAX_ROWS))
}

/// [`items`] with the hosts already scored (`host_index::PaletteHosts::hits` for this `query` and [`MAX_ROWS`];
/// host numbers index `src.hosts`). The workspace keeps those hits, so the hosts are scored once per query and
/// not again for every frame and arrow key. `hosts` is not read for an empty query.
pub fn items_with(query: &str, src: &Sources, hosts: &HostHits) -> (Vec<Item>, usize) {
    let listed = |c: &Cmd| !SELF_COMMANDS.contains(&c.id) && !(src.hidden)(c.id);
    if query.trim().is_empty() {
        let mut out = Vec::new();
        let mut tabs: Vec<&TabRow> = src.tabs.iter().collect();
        tabs.sort_by_key(|t| t.recency);
        out.extend(tabs.iter().take(EMPTY_TABS).map(|t| Item::Tab(t.index)));
        let by_id = |id: &str| src.hosts.iter().find(|e| e.id == id);
        let mut hosts: Vec<&str> = src
            .recent
            .iter()
            .filter_map(|id| by_id(id).map(|e| e.id.as_str()))
            .take(EMPTY_HOSTS)
            .collect();
        if hosts.is_empty() {
            hosts = src
                .hosts
                .iter()
                .filter(|e| e.favorite)
                .map(|e| e.id.as_str())
                .take(EMPTY_HOSTS)
                .collect();
        }
        out.extend(hosts.into_iter().map(|id| Item::Host(id.to_string())));
        for id in EMPTY_COMMANDS {
            if let Some(i) = src.cmds.iter().position(|c| c.id == id && listed(c)) {
                out.push(Item::Command(i));
            }
        }
        let n = out.len();
        return (out, n);
    }
    let lowered = query.to_lowercase();
    let fz = |_: &str, text: &str| fuzzy_lowered(&lowered, text);
    let best = |xs: [Option<i32>; 4]| xs.into_iter().flatten().max();
    let mut scored: Vec<(i32, Item)> = Vec::new();
    for t in src.tabs {
        if let Some(sc) = best([
            fz(query, &t.title).map(|s| s + 4),
            fz(query, &t.host).map(|s| s + 2),
            t.env.as_deref().and_then(|e| fz(query, e)),
            None,
        ]) {
            scored.push((sc, Item::Tab(t.index)));
        }
    }
    for (i, c) in src.cmds.iter().enumerate() {
        if !listed(c) {
            continue;
        }
        // The translated words, then the English ones (design §9): "settings" finds "Einstellungen…" too. In English
        // the second and fourth are skipped, so nothing is scored twice.
        let (en, title) = (english_label(c.id), menu_title(c.section));
        // Other words count only as the start of a word (`sftp`, `pass`), and below any label that matches.
        let words = [search_words(c.id), english_search_words(c.id)];
        let other = (words.iter().flatten())
            .any(|w| lowered.chars().count() > 2 && has_word_start(w, lowered.trim()))
            .then_some(0);
        if let Some(sc) = best([
            fz(query, c.label),
            if en == c.label {
                None
            } else {
                fz(query, en).map(|s| s - 1)
            },
            fz(query, title).map(|s| s - 6),
            if title == c.section {
                None
            } else {
                fz(query, c.section).map(|s| s - 7)
            },
        ])
        .max(other)
        {
            scored.push((sc, Item::Command(i)));
        }
    }
    // Only the best hosts can reach the list (it is cut to `MAX_ROWS` below); the rest count in the total.
    for &(sc, i) in &hosts.top {
        if let Some(e) = src.hosts.get(i as usize) {
            scored.push((sc, Item::Host(e.id.clone())));
        }
    }
    // Stable: on equal scores tabs stay before commands, commands before hosts.
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut snippets: Vec<(i32, Item)> = (src.snippets.iter())
        .filter_map(|s| {
            let text = s.text.lines().next().unwrap_or_default();
            best([
                fz(query, &s.name).map(|n| n + 2),
                fz(query, text),
                None,
                None,
            ])
            .map(|sc| (sc, Item::Snippet(s.id.clone())))
        })
        .collect();
    snippets.sort_by_key(|a| std::cmp::Reverse(a.0));
    scored.extend(snippets);
    scored.extend(setting_rows(crate::edition::STORE, &lowered, src.settings));
    // Workspaces after every tab, command and host, so typing a host name never puts "open a workspace" first.
    let mut ws: Vec<(i32, Item)> = src
        .workspaces
        .iter()
        .filter_map(|w| {
            let words = if w.template {
                tr!(ctx = "palette search words", "template workspace new")
            } else {
                tr!(ctx = "palette search words", "workspace open")
            };
            let en = myxterm_l10n::english(|| {
                if w.template {
                    tr!(ctx = "palette search words", "template workspace new")
                } else {
                    tr!(ctx = "palette search words", "workspace open")
                }
            });
            best([
                fz(query, &w.name).map(|s| s + 2),
                fz(query, &format!("{words} {}", w.name)),
                if en == words {
                    None
                } else {
                    fz(query, &format!("{en} {}", w.name))
                },
                None,
            ])
            .map(|sc| {
                let item = if w.template {
                    Item::Template(w.id.clone())
                } else {
                    Item::Workspace(w.id.clone())
                };
                (sc, item)
            })
        })
        .collect();
    ws.sort_by_key(|a| std::cmp::Reverse(a.0));
    scored.extend(ws);
    let mut total = (scored.len() + hosts.matched).saturating_sub(hosts.top.len());
    let mut out: Vec<Item> = scored.into_iter().take(MAX_ROWS).map(|(_, i)| i).collect();
    if desktop_entry(query).is_some()
        || (looks_like_connect(query) && crate::connect::parse(query).is_ok())
    {
        out.insert(0, Item::Connect(query.trim().to_string()));
        total += 1;
    } else if bare_address(query) {
        // Below what matches: a saved session with this address comes first.
        out.truncate(MAX_ROWS - 1);
        out.push(Item::Connect(query.trim().to_string()));
        total += 1;
    }
    (out, total)
}

/// The open-tab list behind the tab bar's "N open" button (APP_REVIEW_R1 #6): only tabs, never hosts or commands,
/// so Enter can only switch tabs. Empty query: every tab in tab-bar order. Typed: the tabs whose title, host or
/// environment match, best first (ties keep tab-bar order). Uncapped: the list scrolls with the selection.
pub fn tab_inventory(query: &str, tabs: &[TabRow]) -> (Vec<Item>, usize) {
    let mut rows: Vec<&TabRow> = tabs.iter().collect();
    rows.sort_by_key(|t| t.index);
    let out: Vec<Item> = if query.trim().is_empty() {
        rows.iter().map(|t| Item::Tab(t.index)).collect()
    } else {
        let mut scored: Vec<(i32, usize)> = rows
            .iter()
            .filter_map(|t| {
                [
                    fuzzy_score(query, &t.title).map(|s| s + 4),
                    fuzzy_score(query, &t.host).map(|s| s + 2),
                    t.env.as_deref().and_then(|e| fuzzy_score(query, e)),
                ]
                .into_iter()
                .flatten()
                .max()
                .map(|s| (s, t.index))
            })
            .collect();
        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
        scored.into_iter().map(|(_, i)| Item::Tab(i)).collect()
    };
    let n = out.len();
    (out, n)
}

/// Help > Keyboard shortcuts: every command that has keys, in menu order; typed words filter it by the command's name
/// or its keys (`ctrl shift k`). Commands that can't act now are listed too: this is where people learn them. The way to
/// change them comes first.
pub fn shortcut_list(query: &str, cmds: &[Cmd]) -> (Vec<Item>, usize) {
    let query = query.to_lowercase();
    let change = |c: &Cmd| c.id == "a-change-keys";
    let hit = |c: &Cmd| {
        let hay = format!("{} {} {}", c.label, english_label(c.id), c.shortcut).to_lowercase();
        query.split_whitespace().all(|w| hay.contains(w))
    };
    let some = |keep: &dyn Fn(&Cmd) -> bool| -> Vec<Item> {
        (cmds.iter().enumerate())
            .filter(|(_, c)| keep(c) && hit(c))
            .map(|(i, _)| Item::Command(i))
            .collect()
    };
    let mut out = some(&change);
    out.extend(some(&|c| !c.shortcut.is_empty() && !change(c)));
    let n = out.len();
    (out, n)
}

/// The row Enter acts on right after the list changes (design review R3 P3). A tab, a command or a typed `user@host` is
/// preselected. A saved host is preselected only when the typed filter narrowed the list to that one host and it is
/// not PROD (S5.07: type a name, Enter opens it); otherwise nothing is selected and the footer says only "↓ Choose"
/// (UI_SPEC §5: Enter right after opening must never connect anywhere, and Enter never opens a PROD host by itself).
/// An empty box selects nothing at all (RC1 S5.07: Enter right after ⌘K switched to the first listed tab): Enter does
/// nothing until the user types or presses an arrow.
/// `named`: the id of the only session whose whole name was typed. Similar names don't make that ambiguous, so it is
/// preselected too (never on PROD).
pub fn preselect(
    items: &[Item],
    query: &str,
    named: Option<&str>,
    prod: &dyn Fn(&str) -> bool,
) -> Option<usize> {
    if query.trim().is_empty() {
        return None;
    }
    match items.first()? {
        Item::Host(id) => {
            let only_host = items.iter().skip(1).all(|i| {
                matches!(
                    i,
                    Item::Command(_)
                        | Item::Connect(_)
                        | Item::Snippet(_)
                        | Item::Setting(_)
                        | Item::Tunnel(_)
                        | Item::Output(_)
                )
            });
            ((only_host || named == Some(id.as_str())) && !prod(id)).then_some(0)
        }
        Item::Workspace(_) | Item::Template(_) | Item::Snippet(_) => None,
        Item::Tab(_)
        | Item::Command(_)
        | Item::Connect(_)
        | Item::Setting(_)
        | Item::Tunnel(_)
        | Item::Output(_) => Some(0),
    }
}

/// A shortcut's keys, one keycap each: "⌘⇧P" → ⌘ ⇧ P, "Ctrl+Shift+N" → Ctrl Shift N, "Ctrl++" → Ctrl +.
pub fn shortcut_keys(s: &'static str) -> Vec<&'static str> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(ch) = rest.chars().next() {
        let mark = matches!(ch, '⌘' | '⇧' | '⌥' | '⌃');
        // A "+" joins only when there is something on both sides of it: the last one of "Ctrl++" is the key.
        let word = rest.find('+').filter(|i| *i > 0 && i + 1 < rest.len());
        if mark && rest.len() > ch.len_utf8() {
            let (k, r) = rest.split_at(ch.len_utf8());
            out.push(k);
            rest = r;
        } else if let Some(i) = word {
            out.push(&rest[..i]);
            rest = &rest[i + 1..];
        } else {
            out.push(rest);
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(id: &str, name: &str, env: Option<&str>, fav: bool) -> myxterm_sessions::Entry {
        let mut e =
            myxterm_sessions::entry(name, &format!("{name}.example.test"), Some("ops"), None);
        e.id = id.into();
        e.environment = env.map(str::to_string);
        e.favorite = fav;
        e
    }

    fn tab(index: usize, title: &str, recency: usize) -> TabRow {
        TabRow {
            index,
            title: title.into(),
            host: format!("ops@{title}"),
            env: None,
            recency,
        }
    }

    fn ids(items: &[Item], cmds: &[Cmd]) -> Vec<String> {
        items
            .iter()
            .map(|i| match i {
                Item::Tab(t) => format!("tab:{t}"),
                Item::Host(h) => format!("host:{h}"),
                Item::Command(c) => cmds[*c].id.to_string(),
                Item::Connect(t) => format!("connect:{t}"),
                Item::Workspace(w) => format!("ws:{w}"),
                Item::Template(w) => format!("tpl:{w}"),
                Item::Snippet(s) => format!("snip:{s}"),
                Item::Tunnel(t) => format!("tunnel:{t}"),
                Item::Output(t) => format!("output:{t}"),
                Item::Setting(i) => {
                    format!("set:{}", crate::workspace::settings_page::SETTINGS[*i].id)
                }
            })
            .collect()
    }

    /// Every command with keys is in Help > Keyboard shortcuts, and is found by its name and by its keys.
    #[test]
    fn the_shortcut_list_has_every_command_with_keys() {
        let cmds = commands();
        let with_keys = cmds.iter().filter(|c| !c.shortcut.is_empty()).count();
        let (all, n) = shortcut_list("", &cmds);
        // And the way to change them, first.
        assert_eq!((all.len(), n), (with_keys + 1, with_keys + 1));
        assert_eq!(ids(&all, &cmds)[0], "a-change-keys");
        assert!(with_keys > 25, "{with_keys}");
        let found = |q: &str| ids(&shortcut_list(q, &cmds).0, &cmds);
        assert!(found("clear scroll").contains(&"a-clear".into()));
        assert!(found(crate::platform::key("⌘e", "ctrl shift e")).contains(&"a-edit".into()));
        assert!(found("no such command").is_empty());
    }

    /// BUG-304: a setting that Settings doesn't show on this computer (Ctrl+PgUp on a Mac, the Windows key in RDP tabs
    /// where MyXterm can't take it) is not offered: Enter would open Settings without its row.
    #[test]
    fn a_setting_that_is_not_shown_here_is_not_offered() {
        use crate::workspace::settings_page::{SETTINGS, shown_here};
        let mut offered = 0;
        for d in &SETTINGS {
            let words = d.synonyms.en();
            for q in [
                d.label.t(),
                d.label.en(),
                words.split(',').next().unwrap_or("").into(),
            ] {
                for (_, item) in setting_rows(crate::edition::STORE, &q.to_lowercase(), &SETTINGS) {
                    let Item::Setting(i) = item else {
                        panic!("not a setting");
                    };
                    assert!(shown_here(&SETTINGS[i]), "{q}: {}", SETTINGS[i].id);
                    offered += usize::from(SETTINGS[i].id == d.id);
                }
            }
        }
        assert!(
            offered > SETTINGS.len(),
            "the shown ones are found: {offered}"
        );
    }

    /// UI_SPEC §3.2: settings are found by their name and by the words people type, after the commands and hosts, and
    /// never keep Enter from the one host that matches.
    #[test]
    fn settings_are_found_from_the_box() {
        let find = |q: &str, hosts: &[&myxterm_sessions::Entry]| {
            let cmds = commands();
            let none = |_: &str| false;
            let src = Sources {
                tabs: &[],
                hosts,
                recent: &[],
                cmds: &cmds,
                hidden: &none,
                workspaces: &[],
                snippets: &[],
                settings: &crate::workspace::settings_page::SETTINGS,
            };
            let (rows, _) = items(q, &src);
            let pick = preselect(&rows, q, None, &|_| false);
            (ids(&rows, &cmds), pick)
        };
        // Local tabs have it, so not in the App Store edition.
        let history: &[&str] = if crate::edition::STORE {
            &[]
        } else {
            &["set:tab_history"]
        };
        assert_eq!(find("histfile", &[]).0, history);
        assert_eq!(
            find("wallpaper", &[]),
            (vec!["set:terminal_image".into()], Some(0))
        );
        assert!(
            find("copy on sel", &[])
                .0
                .contains(&"set:copy_on_select".into())
        );
        assert!(find("", &[]).0.iter().all(|r| !r.starts_with("set:")));
        assert!(
            find("e", &[])
                .0
                .iter()
                .filter(|r| r.starts_with("set:"))
                .count()
                <= MAX_SETTINGS
        );
        let h = host("h1", "wallpaper01", None, false);
        let (rows, pick) = find("wallpaper", &[&h]);
        assert_eq!(rows, ["host:h1", "set:terminal_image"]);
        assert_eq!(pick, Some(0));
    }

    /// Words people type that no label has. Fails while only labels are searched.
    #[test]
    fn commands_are_found_by_other_words() {
        let find = |q: &str| {
            let cmds = commands();
            let none = |_: &str| false;
            let src = Sources {
                tabs: &[],
                hosts: &[],
                recent: &[],
                cmds: &cmds,
                hidden: &none,
                workspaces: &[],
                snippets: &[],
                settings: &[],
            };
            ids(&items(q, &src).0, &cmds)
        };
        for (q, id) in [
            ("password", "a-creds"),
            ("sftp", "a-files"),
            ("upload", "a-files"),
            ("broadcast", "a-multi"),
            ("fingerprint", "a-keys"),
            ("preferences", "a-settings"),
            ("detach", "a-tab-new-window"),
            ("quake", "a-drop-terminal"),
            ("packet capture", "a-nettools"),
            ("scanner", "a-nettools"),
        ] {
            if !crate::edition::has_command(crate::edition::STORE, id) {
                assert!(find(q).is_empty(), "{q}");
                continue;
            }
            assert!(find(q).contains(&id.to_string()), "{q}: {:?}", find(q));
        }
        assert_eq!(find("credentials")[0], "a-creds", "a label comes first");
        let ids: Vec<_> = commands().iter().map(|c| c.id).collect();
        for id in ids.iter().filter(|id| search_words(id).is_some()) {
            assert!(english_search_words(id).is_some(), "{id}");
        }
        assert!(has_word_start("sftp scp", "scp") && !has_word_start("sftp scp", "ftp"));
    }

    /// Design §9: a command is found by its translated words and by its English ones, in any language.
    #[test]
    fn commands_match_translated_and_english_words() {
        // The table is built in the language of the moment, as the app builds it for every frame.
        let find = |q: &str| {
            let cmds = commands();
            let none = |_: &str| false;
            let src = Sources {
                tabs: &[],
                hosts: &[],
                recent: &[],
                cmds: &cmds,
                hidden: &none,
                workspaces: &[],
                snippets: &[],
                settings: &[],
            };
            ids(&items(q, &src).0, &cmds)
        };
        let settings = "a-settings".to_string();
        myxterm_l10n::with_lang(myxterm_l10n::Lang::Ru, || {
            assert!(find("Настройки").contains(&settings));
            assert!(find("settings").contains(&settings));
            assert!(
                find("инструменты").contains(&settings),
                "the menu's own title"
            );
            assert_eq!(menu_title(TOOLS), "Инструменты");
            assert_eq!(english_label("a-settings"), "Settings…");
        });
        assert!(find("settings").contains(&settings));
        assert!(!find("Настройки").contains(&settings));
        assert_eq!(menu_title(TOOLS), "Tools");
    }

    /// WORKSPACES_R1 Q8: a workspace never outranks a host or tab with the same words, and is never preselected.
    #[test]
    fn workspaces_rank_after_hosts_and_are_never_preselected() {
        let hosts = [host("h1", "core-sw", None, false)];
        let hosts: Vec<&myxterm_sessions::Entry> = hosts.iter().collect();
        let ws = [
            WorkspaceRow {
                id: "w1".into(),
                name: "core".into(),
                template: false,
            },
            WorkspaceRow {
                id: "t1".into(),
                name: "core rack".into(),
                template: true,
            },
        ];
        let none = |_: &str| false;
        let src = Sources {
            tabs: &[],
            hosts: &hosts,
            recent: &[],
            cmds: &[],
            hidden: &none,
            workspaces: &ws,
            snippets: &[],
            settings: &[],
        };
        let (found, _) = items("core", &src);
        assert_eq!(ids(&found, &[]), ["host:h1", "ws:w1", "tpl:t1"]);
        let (only_ws, _) = items_for_workspace_only("rack", &src);
        assert_eq!(preselect(&only_ws, "rack", None, &|_| false), None);
        let (empty, _) = items("", &src);
        assert!(
            !empty
                .iter()
                .any(|i| matches!(i, Item::Workspace(_) | Item::Template(_))),
            "not in the empty state"
        );
    }

    fn items_for_workspace_only(q: &str, src: &Sources) -> (Vec<Item>, usize) {
        let (v, n) = items(q, src);
        (
            v.into_iter()
                .filter(|i| matches!(i, Item::Workspace(_) | Item::Template(_)))
                .collect(),
            n,
        )
    }

    #[test]
    fn rdp_and_vnc_addresses_parse_strictly() {
        use myxterm_sessions::Kind;
        let e = desktop_entry("rdp://LAB\\admin@win.example.test:3390").unwrap();
        assert_eq!(
            (e.kind, e.host.as_str(), e.user.as_deref(), e.port),
            (
                Kind::Rdp,
                "win.example.test",
                Some("LAB\\admin"),
                Some(3390)
            )
        );
        let e = desktop_entry(" vnc://[2001:db8::7]:5901/ ").unwrap();
        assert_eq!(
            (e.kind, e.host.as_str(), e.port),
            (Kind::Vnc, "2001:db8::7", Some(5901))
        );
        assert_eq!(desktop_entry("rdp://192.0.2.5").unwrap().port, None);
        // Windows account names (user feedback 2026-12-03): spaces, other scripts, UPN.
        for (q, user) in [
            ("rdp://John Smith@win.example.test", "John Smith"),
            (
                "rdp://CORP\\John Smith@win.example.test",
                "CORP\\John Smith",
            ),
            ("rdp://Иван Петров@192.0.2.5:3390", "Иван Петров"),
            (
                "rdp://john.smith@corp.example@win.example.test",
                "john.smith@corp.example",
            ),
        ] {
            assert_eq!(desktop_entry(q).unwrap().user.as_deref(), Some(user), "{q}");
        }
        for bad in [
            "rdp://a|b@host",
            "rdp://a\"b@host",
            "rdp://",
            "rdp://host:0",
            "rdp://host:99999",
            "rdp://host:abc",
            "vnc://user@host",
            "rdp://ho st",
            "rdp://host;rm",
            "rdp://[2001:db8::7",
            "ssh://host",
            "rdp://@host",
        ] {
            assert!(desktop_entry(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn tab_inventory_lists_every_tab_in_bar_order_and_filters_only_tabs() {
        let mut tabs: Vec<TabRow> = (1..=30)
            .rev()
            .map(|i| tab(i, &format!("host{i:02}"), i))
            .collect();
        tabs[3].env = Some("prod".into()); // host27
        let (all, n) = tab_inventory("", &tabs);
        assert_eq!(n, 30, "uncapped: 100 tabs stay reachable");
        assert_eq!(all.first(), Some(&Item::Tab(1)));
        assert_eq!(all.last(), Some(&Item::Tab(30)));
        let (hit, n) = tab_inventory("host27", &tabs);
        assert_eq!(n, 1);
        assert_eq!(hit, [Item::Tab(27)]);
        // The environment matches too; nothing but tabs is ever listed.
        let (prod, _) = tab_inventory("prod", &tabs);
        assert_eq!(prod, [Item::Tab(27)]);
        let (none, n) = tab_inventory("zzzz", &tabs);
        assert!(none.is_empty() && n == 0);
        // Enter on the first row switches tabs; it never connects.
        assert_eq!(preselect(&hit, "x", None, &|_| false), Some(0));
    }

    /// Those of `want` that this edition has.
    fn here(want: &[&'static str]) -> Vec<&'static str> {
        let has = |id: &&str| crate::edition::has_command(crate::edition::STORE, id);
        want.iter().copied().filter(has).collect()
    }

    #[test]
    fn empty_query_lists_tabs_by_recency_then_recent_hosts_then_six_commands() {
        let cmds = commands();
        let entries: Vec<_> = (0..8)
            .map(|i| host(&format!("h{i}"), &format!("web{i}"), None, i == 7))
            .collect();
        let refs: Vec<&_> = entries.iter().collect();
        // Seven other tabs: only the five most recently used, most recent first.
        let tabs: Vec<TabRow> = (1..8).map(|i| tab(i, &format!("t{i}"), 7 - i)).collect();
        let recent: Vec<String> = ["h3", "gone", "h1", "h0", "h2", "h4", "h5"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let none = |_: &str| false;
        let src = Sources {
            tabs: &tabs,
            hosts: &refs,
            recent: &recent,
            cmds: &cmds,
            hidden: &none,
            workspaces: &[],
            snippets: &[],
            settings: &[],
        };
        let (got, total) = items("", &src);
        assert_eq!(total, got.len());
        assert_eq!(
            ids(&got, &cmds),
            here(&[
                "tab:7",
                "tab:6",
                "tab:5",
                "tab:4",
                "tab:3",
                "host:h3",
                "host:h1",
                "host:h0",
                "host:h2",
                "host:h4",
                "a-new",
                "a-local",
                "a-split-r",
                "a-files",
                "a-find",
                "a-settings",
            ])
        );
        assert!(!ids(&got, &cmds).iter().any(|i| i.starts_with("a-imp")));
        // RC1 S5.07: an empty box selects nothing, not even the tab listed first, so Enter right after ⌘K does
        // nothing (fails while the first tab is preselected); typing a filter that puts a tab first selects it.
        assert_eq!(
            preselect(&got, "", None, &|_| false),
            None,
            "an empty box selects nothing"
        );
        assert_eq!(
            preselect(&got, "   ", None, &|_| false),
            None,
            "blanks only"
        );
        let (typed, _) = items("t7", &src);
        assert_eq!(typed.first(), Some(&Item::Tab(7)));
        assert_eq!(preselect(&typed, "t7", None, &|_| false), Some(0));
    }

    #[test]
    fn empty_query_without_history_shows_favourites_and_hides_inapplicable_commands() {
        let cmds = commands();
        let entries = [
            host("a", "alpha", None, false),
            host("b", "beta", None, true),
        ];
        let refs: Vec<&_> = entries.iter().collect();
        // On the Hosts tab there is no terminal: split and find can't act.
        let hidden = |id: &str| matches!(id, "a-split-r" | "a-find");
        let src = Sources {
            tabs: &[],
            hosts: &refs,
            recent: &[],
            cmds: &cmds,
            hidden: &hidden,
            workspaces: &[],
            snippets: &[],
            settings: &[],
        };
        let (got, _) = items("", &src);
        assert_eq!(
            ids(&got, &cmds),
            here(&["host:b", "a-new", "a-local", "a-files", "a-settings"])
        );
        // A host first: nothing is preselected, Enter does nothing until the user chooses.
        assert_eq!(preselect(&got, "", None, &|_| false), None);
    }

    #[test]
    fn typed_query_finds_tabs_by_title_host_and_environment() {
        let cmds = commands();
        let entries = [host("p", "db01", Some("prod"), false)];
        let refs: Vec<&_> = entries.iter().collect();
        let mut prod_tab = tab(2, "db01", 0);
        prod_tab.env = Some("prod".into());
        let tabs = vec![tab(1, "web07", 1), prod_tab];
        let none = |_: &str| false;
        let src = Sources {
            tabs: &tabs,
            hosts: &refs,
            recent: &[],
            cmds: &cmds,
            hidden: &none,
            workspaces: &[],
            snippets: &[],
            settings: &[],
        };
        let (got, _) = items("web07", &src);
        assert_eq!(got.first(), Some(&Item::Tab(1)));
        assert_eq!(preselect(&got, "web07", None, &|_| false), Some(0));
        let (got, _) = items("ops@web", &src);
        assert!(got.contains(&Item::Tab(1)), "matched on the host");
        let (got, _) = items("prod", &src);
        assert!(got.contains(&Item::Tab(2)), "matched on the environment");
        // A tab and a host with the same name: the tab ranks first (switching beats a second connection).
        let (got, _) = items("db01", &src);
        assert_eq!(ids(&got, &cmds)[..2], ["tab:2", "host:p"]);
    }

    #[test]
    fn typed_user_at_host_or_ssh_command_connects_and_is_preselected() {
        // R3 P4: the palette replaces the quick-connect box, so it must connect what that box connected.
        let cmds = commands();
        let none = |_: &str| false;
        let src = Sources {
            tabs: &[],
            hosts: &[],
            recent: &[],
            cmds: &cmds,
            hidden: &none,
            workspaces: &[],
            snippets: &[],
            settings: &[],
        };
        for q in [
            "admin@192.0.2.10",
            "ssh -p 2222 root@192.0.2.11",
            "ssh://ops@198.51.100.7:2200",
            "ssh lab01.example.test",
        ] {
            let (got, total) = items(q, &src);
            assert_eq!(got.first(), Some(&Item::Connect(q.to_string())), "{q}");
            assert_eq!(preselect(&got, q, None, &|_| false), Some(0), "{q}");
            assert!(total >= 1);
            let target = crate::connect::parse(q).expect(q);
            assert!(!target.host.is_empty(), "{q}");
        }
        let t = crate::connect::parse("ssh -p 2222 root@192.0.2.11").expect("parses");
        assert_eq!(
            (t.user.as_deref(), t.host.as_str(), t.port),
            (Some("root"), "192.0.2.11", Some(2222))
        );
        // Not a destination: no connect row.
        let (got, _) = items("split", &src);
        assert!(!got.iter().any(|i| matches!(i, Item::Connect(_))));
        // Issue #465: an address alone connects (the user name is asked); a word alone is a search.
        for q in [
            "192.0.2.77",
            "2001:db8::7",
            "[2001:db8::7]:2222",
            "db1:2222",
            "db1.example.test",
        ] {
            let (got, _) = items(q, &src);
            assert_eq!(got.last(), Some(&Item::Connect(q.to_string())), "{q}");
        }
        for q in [
            "db1", "10.0", "192.0.2.", "1.2.3", "a b.c", "-x.y", "v1.2 ", "db1:",
        ] {
            assert!(!bare_address(q) || q == "v1.2 ", "{q}");
        }
        // RDP and VNC addresses get a connect row too.
        for q in [
            "rdp://192.0.2.5",
            "rdp://LAB\\admin@win.example.test:3390",
            "vnc://[2001:db8::7]:5901",
        ] {
            let (got, _) = items(q, &src);
            assert_eq!(got.first(), Some(&Item::Connect(q.to_string())), "{q}");
        }
    }

    #[test]
    fn the_palette_never_lists_itself_and_imports_rank_when_typed() {
        let cmds = commands();
        let none = |_: &str| false;
        let src = Sources {
            tabs: &[],
            hosts: &[],
            recent: &[],
            cmds: &cmds,
            hidden: &none,
            workspaces: &[],
            snippets: &[],
            settings: &[],
        };
        let (got, _) = items("conn", &src);
        let got = ids(&got, &cmds);
        assert!(!got.iter().any(|i| i == "a-connect" || i == "a-palette"));
        let (got, _) = items("import putty", &src);
        assert_eq!(
            ids(&got, &cmds).first().map(String::as_str),
            Some("a-imp-putty")
        );
    }

    #[test]
    fn a_host_first_is_never_preselected() {
        let cmds = commands();
        let entries = [host("p", "zzprod", Some("prod"), false)];
        let refs: Vec<&_> = entries.iter().collect();
        let none = |_: &str| false;
        let src = Sources {
            tabs: &[],
            hosts: &refs,
            recent: &[],
            cmds: &cmds,
            hidden: &none,
            workspaces: &[],
            snippets: &[],
            settings: &[],
        };
        let (got, _) = items("zzprod", &src);
        assert_eq!(got.first(), Some(&Item::Host("p".into())));
        let prod = |id: &str| id == "p";
        assert_eq!(
            preselect(&got, "zzprod", None, &prod),
            None,
            "PROD: never by Enter alone"
        );
    }

    /// S5.07: a filter that leaves one saved (non-PROD) host selects it, so Enter opens it; two hosts, an empty box
    /// or a PROD host keep "↓ Choose". Fails while hosts are never preselected.
    #[test]
    fn a_filter_down_to_one_host_preselects_it_unless_prod() {
        let cmds = commands();
        let entries = [
            host("a", "web07", None, false),
            host("b", "web08", None, false),
            host("p", "db01", Some("prod"), false),
        ];
        let refs: Vec<&_> = entries.iter().collect();
        let none = |_: &str| false;
        let src = Sources {
            tabs: &[],
            hosts: &refs,
            recent: &[],
            cmds: &cmds,
            hidden: &none,
            workspaces: &[],
            snippets: &[],
            settings: &[],
        };
        let prod = |id: &str| id == "p";
        let (got, _) = items("web07", &src);
        assert_eq!(got.first(), Some(&Item::Host("a".into())));
        assert_eq!(preselect(&got, "web07", None, &prod), Some(0));
        let (got, _) = items("web", &src);
        assert!(got.iter().filter(|i| matches!(i, Item::Host(_))).count() > 1);
        assert_eq!(
            preselect(&got, "web", None, &prod),
            None,
            "two hosts: the user chooses"
        );
        // The whole name of one host, while others only resemble it.
        let (got, _) = items("web0", &src);
        assert_eq!(preselect(&got, "web0", None, &prod), None);
        let first = match got.first() {
            Some(Item::Host(id)) => id.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!(preselect(&got, "web0", Some(&first), &prod), Some(0));
        let all = |_: &str| true;
        assert_eq!(preselect(&got, "web0", Some(&first), &all), None, "PROD");
        assert_eq!(preselect(&got, "web0", Some("other"), &prod), None);
        let (got, _) = items("db01", &src);
        assert_eq!(got.first(), Some(&Item::Host("p".into())));
        assert_eq!(preselect(&got, "db01", None, &prod), None, "PROD");
    }

    #[test]
    fn shortcuts_split_into_keycaps() {
        assert_eq!(shortcut_keys("⌘⇧P"), ["⌘", "⇧", "P"]);
        assert_eq!(shortcut_keys("⇧F10"), ["⇧", "F10"]);
        assert_eq!(shortcut_keys("⌘="), ["⌘", "="]);
        assert_eq!(shortcut_keys("Ctrl+Shift+N"), ["Ctrl", "Shift", "N"]);
        assert_eq!(shortcut_keys("Alt+Shift+-"), ["Alt", "Shift", "-"]);
        assert_eq!(shortcut_keys("Ctrl+PgUp"), ["Ctrl", "PgUp"]);
        assert_eq!(shortcut_keys("Ctrl++"), ["Ctrl", "+"]);
        assert_eq!(shortcut_keys("⌘+"), ["⌘", "+"]);
        assert!(shortcut_keys("").is_empty());
        for c in commands() {
            assert!(
                shortcut_keys(c.shortcut).iter().all(|k| !k.is_empty()),
                "{}",
                c.id
            );
        }
    }

    #[test]
    fn fuzzy_matches_words_in_order_and_prefers_word_starts() {
        assert!(fuzzy_score("spl dn", "Split down").is_some());
        assert!(fuzzy_score("sd", "Split down").is_some());
        assert!(fuzzy_score("zz", "Split down").is_none());
        assert!(
            fuzzy_score("down split", "Split down").is_some(),
            "words match independently"
        );
        let start = fuzzy_score("cred", "Credentials").unwrap_or(0);
        let middle = fuzzy_score("cred", "Secret credentials store").unwrap_or(0);
        assert!(start > middle, "{start} vs {middle}");
        assert_eq!(fuzzy_score("", "anything").map(|s| s >= -100), Some(true));
    }

    #[test]
    fn every_tool_tab_is_reachable_without_a_native_menu_bar() {
        // Windows/Linux have no native menu bar: the ☰ menu and the palette are the only way in (design review R2 F2.1).
        let ids: Vec<&str> = commands().iter().map(|c| c.id).collect();
        for id in [
            "a-creds",
            "a-keys",
            "a-tunnels",
            "a-nettools",
            "a-monitor-panel",
            "a-snippets-panel",
            "a-commander",
            "a-new",
            "a-connect",
            "a-split-r",
            "a-multi",
            "a-about",
            "a-reconnect",
        ] {
            assert!(ids.contains(&id), "{id} missing from the command list");
        }
    }

    /// TERM-014: saving output is in Edit above Clear scrollback; "visible screen" is palette-only (Edit is near its
    /// cap) and still found by "save" and "screen".
    #[test]
    fn save_output_commands_are_in_edit_and_the_palette() {
        let cmds = commands();
        let get = |id: &str| cmds.iter().find(|c| c.id == id).expect(id);
        for id in [
            "a-save-out",
            "a-save-html",
            "a-save-screen",
            "a-save-ansi",
            "a-save-selection",
        ] {
            assert_eq!(get(id).section, "Edit", "{id}");
        }
        assert!(get("a-save-out").menu && get("a-save-html").menu);
        assert!(!get("a-save-screen").menu, "palette only");
        let pos = |id: &str| cmds.iter().position(|c| c.id == id).expect(id);
        assert!(pos("a-save-out") < pos("a-clear"));
        assert!(fuzzy_score("save", get("a-save-screen").label).is_some());
        assert!(fuzzy_score("screen", get("a-save-screen").label).is_some());
        assert!(fuzzy_score("html", get("a-save-html").label).is_some());
        // Every palette-only command is still reachable: it builds its action like any other.
        for c in cmds.iter().filter(|c| !c.menu) {
            let _ = (c.action)();
        }
    }

    /// TERM-014: Start or stop logging is in the Pane menu (and so in the palette and the macOS menu bar).
    #[test]
    fn logging_is_a_pane_command() {
        let cmds = commands();
        let log = cmds.iter().find(|c| c.id == "a-log").expect("a-log");
        assert_eq!(log.section, "Pane");
        assert!(fuzzy_score("log", log.label).is_some());
        assert!(fuzzy_score("stop logging", log.label).is_some());
    }

    #[test]
    fn command_ids_are_unique_and_every_command_builds_its_action() {
        let cmds = commands();
        let mut ids: Vec<_> = cmds.iter().map(|c| c.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), cmds.len());
        for c in &cmds {
            let _ = (c.action)();
            assert!(!c.label.is_empty());
            if !crate::platform::IS_MAC {
                assert!(!c.shortcut.contains('⌘'), "{}", c.id);
            }
        }
    }

    #[test]
    fn session_commands_act_on_the_selection_from_when_the_palette_opened() {
        assert_eq!(session_target(Some("web1"), None), Some("web1".into()));
        assert_eq!(
            session_target(Some("web1"), Some("db2")),
            Some("web1".into())
        );
        assert_eq!(session_target(None, Some("db2")), Some("db2".into()));
        assert_eq!(
            session_target(Some("local"), Some("db2")),
            Some("db2".into())
        );
        assert_eq!(session_target(Some("local"), None), None);
        assert_eq!(session_target(None, None), None);
        // The palette lists the entry exactly when the menu bar would run it.
        let c = commands();
        assert!(
            c.iter()
                .any(|c| c.id == "a-edit" && c.label == "Edit selected session…")
        );
        assert!(c.iter().any(|c| c.id == "a-tab-actions"));
    }

    /// User remark 2026-12-25 (W8): a menu of more than six rows is split into groups of at most six by lines, and no
    /// line is first, last or doubled, whichever rows are hidden (macOS keeps two of them in the app menu).
    #[test]
    fn long_menus_are_split_into_small_groups() {
        for m in MENUS {
            let rows = menu_rows(m);
            for r in &rows {
                assert!(
                    group(r.id).is_some(),
                    "{} needs a place in MENU_GROUPS",
                    r.id
                );
            }
            let lines = group_lines(&rows);
            assert!(
                rows.len() <= 6 || lines.contains(&true),
                "{m}: {} rows without a line",
                rows.len()
            );
            let mut size = 0;
            for (r, line) in rows.iter().zip(&lines) {
                size = if *line { 1 } else { size + 1 };
                assert!(size <= 6, "{m}: a group of more than six at {}", r.id);
            }
            // MENU_GROUPS_R1 M2: what ends or destroys something has no neighbour in its group.
            for (i, r) in rows.iter().enumerate() {
                if ["a-close", "a-clear"].contains(&r.id) {
                    assert!(i == 0 || lines[i], "{} is alone", r.id);
                    assert!(lines.get(i + 1) != Some(&false), "{} is alone", r.id);
                }
            }
            // Any one or two rows hidden: still a line exactly between two groups, never before the first row.
            for a in 0..rows.len() {
                for b in a..rows.len() {
                    let left: Vec<&Cmd> = (rows.iter().enumerate())
                        .filter(|(i, _)| *i != a && *i != b)
                        .map(|(_, c)| c)
                        .collect();
                    let lines = group_lines(left.iter().copied());
                    assert_ne!(lines.first(), Some(&true), "{m}");
                    for (i, w) in left.windows(2).enumerate() {
                        assert_eq!(lines[i + 1], group(w[0].id) != group(w[1].id), "{m}");
                    }
                }
            }
        }
        // Every id in the table is a menu row, once (XQuartz is a row on macOS only).
        let rows: Vec<&str> = MENUS
            .iter()
            .flat_map(|m| menu_rows(m))
            .map(|c| c.id)
            .collect();
        let mut seen = std::collections::HashSet::new();
        for id in MENU_GROUPS.iter().copied().flatten() {
            assert!(seen.insert(id), "{id} twice");
            assert!(
                rows.contains(id)
                    || ["a-xquartz", "a-settings", "a-edition"].contains(id)
                    || !crate::edition::has_command(crate::edition::STORE, id),
                "{id} is no menu row"
            );
        }
    }

    /// TAB_LOOK_R1 §5: people look for the scheme under these words.
    #[test]
    fn the_terminal_colours_are_found_by_the_words_people_use() {
        let words = search_words("a-term-scheme").expect("words").to_lowercase();
        let label = english_label("a-term-scheme").to_lowercase();
        for q in ["dark terminal", "colours", "theme", "colour scheme"] {
            assert!(
                has_word_start(&words, q) || has_word_start(&label, q),
                "{q}"
            );
        }
        assert!(label.contains("all terminals"));
    }

    /// TAB_LOOK_R1 M9: in every language the row says that it is for all terminals, in the width of a menu row.
    #[test]
    fn the_terminal_colours_say_all_terminals_in_every_language() {
        use myxterm_l10n::Lang;
        let all = [
            (Lang::En, "all"),
            (Lang::De, "aller"),
            (Lang::Es, "todos"),
            (Lang::Fr, "tous"),
            (Lang::PtBr, "todos"),
            (Lang::Ru, "всех"),
            (Lang::Uk, "всіх"),
            (Lang::ZhCn, "所有"),
        ];
        for (lang, word) in all {
            myxterm_l10n::with_lang(lang, || {
                let cmds = commands();
                let row = cmds.iter().find(|c| c.id == "a-term-scheme").expect("row");
                assert!(row.label.contains(word), "{lang:?}: {}", row.label);
                assert!(row.label.chars().count() <= 28, "{lang:?}: {}", row.label);
            });
        }
    }

    /// DES-006: short menus that never scroll, every command in exactly one of them, in menu order.
    #[test]
    fn menus_are_short_contiguous_and_cover_every_command() {
        let cmds = commands();
        let mut seen = Vec::new();
        for c in &cmds {
            assert!(
                MENUS.contains(&c.section),
                "{} is in unknown menu {}",
                c.id,
                c.section
            );
            if seen.last() != Some(&c.section) {
                assert!(!seen.contains(&c.section), "{} is split in two", c.section);
                seen.push(c.section);
            }
        }
        assert_eq!(
            seen,
            MENUS.to_vec(),
            "every menu has commands, in menu-bar order"
        );
        for m in MENUS {
            let n = menu_rows(m).len();
            assert!(n <= 12, "{m} has {n} rows: menus must not scroll");
        }
        // A submenu is in one piece, and complete.
        let side = |menu: &str| {
            let first = cmds
                .iter()
                .position(|c| c.section == menu && c.side.is_some());
            let names = cmds[first.expect("a submenu")..].iter();
            assert!(!side_title(menu).is_empty());
            names.map_while(|c| c.side).collect::<Vec<_>>()
        };
        let programs = [
            "MobaXterm…",
            "PuTTY…",
            "SecureCRT…",
            "Xshell…",
            "WindTerm…",
            "CSV table…",
            "Other programs…",
        ];
        assert_eq!(side(SESSION), programs);
        assert_eq!(
            side(VIEW),
            ["System", "Dark", "Graphite", "Light", "High contrast"]
        );
        assert_eq!(cmds.iter().filter(|c| c.side.is_some()).count(), 12);
        for c in &cmds {
            assert!(
                c.label.chars().count() <= 28,
                "{}: label too long for a menu row",
                c.id
            );
        }
    }
}
