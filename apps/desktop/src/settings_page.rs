//! The Settings tab (APP-007): every preference in one searchable page, grouped in sections, each with a reset to
//! its default and the "needs reconnect / restart" marker its schema says. Settings live in `settings.toml`
//! (`app_settings`, written atomically). A policy scope can lock a row (padlock, origin, reason); there is no
//! policy file yet (P1), so the lock path is exercised by tests.

use super::*;
use crate::app_settings::{LOG_ROTATE_MB, LogFormat, LogStamps, ThemeChoice};

/// When a change takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Needs {
    Now,
    Reconnect,
    Restart,
}

/// One setting's schema row. `synonyms` make it findable by the words people actually type.
pub(crate) struct SettingDef {
    pub id: &'static str,
    pub section: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub synonyms: &'static [&'static str],
    pub needs: Needs,
}

pub(crate) const SETTINGS: [SettingDef; 41] = [
    SettingDef {
        id: "theme",
        section: "Appearance",
        label: "Theme",
        help: "Follow the system, or always dark, light or high contrast.",
        synonyms: &[
            "color",
            "colour",
            "dark",
            "light",
            "mode",
            "appearance",
            "high contrast",
            "night",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "command_bar_pinned",
        section: "Appearance",
        label: "Pin the command bar",
        help: "Unpinned, it takes no space; ☰ in the tab bar shows it.",
        synonyms: &["toolbar", "ribbon", "menu bar", "hide", "buttons"],
        needs: Needs::Now,
    },
    SettingDef {
        id: "command_bar_labels",
        section: "Appearance",
        label: "Labels on command bar buttons",
        help: "Words beside the icons. Narrow windows drop them by themselves.",
        synonyms: &["toolbar text", "icons only", "captions"],
        needs: Needs::Now,
    },
    SettingDef {
        id: "ui_font",
        section: "Appearance",
        label: "Interface font",
        help: "The system font of this computer.",
        synonyms: &["font", "typeface", "text"],
        needs: Needs::Restart,
    },
    SettingDef {
        id: "terminal_font",
        section: "Terminal",
        label: "Terminal font",
        help: "Any fixed-width font installed on this computer. JetBrains Mono is built in (ligatures off). On Windows, Consolas and Cascadia Mono are drawn for ClearType and often look sharper on a light background.",
        synonyms: &[
            "font",
            "typeface",
            "mono",
            "monospace",
            "consolas",
            "cascadia",
            "blurry",
            "fuzzy",
            "sharp",
            "cleartype",
        ],
        needs: Needs::Now,
    },
    // TERM-126: the base size every pane zooms from. The help shown is `term_settings::size_help`, built from the
    // bound shortcuts; this text is what search reads.
    SettingDef {
        id: "terminal_font_size",
        section: "Terminal",
        label: "Font size",
        help: "Where every terminal pane starts, 8 to 32. Zooming changes only the pane you are in.",
        synonyms: &[
            "font",
            "size",
            "zoom",
            "bigger",
            "smaller",
            "text size",
            "points",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "terminal_scheme",
        section: "Terminal",
        label: "Colour scheme",
        help: "The terminal's colours, separate from the app's theme. Automatic follows the theme. Session and production markings keep their colours whatever you choose.",
        synonyms: &[
            "colour",
            "color",
            "colors",
            "scheme",
            "palette",
            "background",
            "foreground",
            "ansi",
            "light",
            "dark",
        ],
        needs: Needs::Now,
    },
    // Issue #238.
    SettingDef {
        id: "terminal_colors",
        section: "Terminal",
        label: "Custom colours",
        help: "Your own 16 ANSI colours over the scheme, for programs such as Midnight Commander. Paste #RRGGBB colours (16, then optionally foreground, background and cursor), or a script that sets them, and press Enter. Empty: the scheme's colours.",
        synonyms: &[
            "colour",
            "color",
            "colors",
            "palette",
            "ansi",
            "16 colours",
            "vga",
            "classic",
            "mc",
            "midnight commander",
            "contrast",
            "custom",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "terminal_type",
        section: "Terminal",
        label: "Terminal type",
        help: "Set for each session: Edit session \u{2192} Terminal. xterm-256color unless an old device prints stray characters; then vt100.",
        synonyms: &[
            "TERM",
            "emulation",
            "terminal type",
            "vt100",
            "vt220",
            "xterm",
            "xterm-256color",
        ],
        needs: Needs::Reconnect,
    },
    // TERM-014 session logging.
    SettingDef {
        id: "log_sessions",
        section: "Logging",
        label: "Log sessions",
        help: "Write what every new terminal pane receives to a file. Pane → Start or stop logging works any time.",
        synonyms: &[
            "log",
            "record",
            "transcript",
            "capture",
            "save output",
            "history",
        ],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_folder",
        section: "Logging",
        label: "Log folder",
        help: "A full path, or ~/ for your home folder. Empty: the MyXterm data folder.",
        synonyms: &["log", "directory", "path", "location"],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_template",
        section: "Logging",
        label: "Log file name",
        help: "{folder} {session} {host} {user} {port} {date} {time} {year} {month} {day} {pid}; / makes sub-folders. Characters the OS can't use become _; names always end in .log or .txt. Each saved session can override this in its Logging tab.",
        synonyms: &["log", "template", "file name", "pattern", "naming"],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_format",
        section: "Logging",
        label: "Log format",
        help: "Plain: the text as shown, colours and control codes removed. Raw: every byte as received (replay with cat).",
        synonyms: &["log", "plain", "raw", "ansi", "escape", "text"],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_timestamps",
        section: "Logging",
        label: "Timestamp each line",
        help: "ISO 8601 with milliseconds, local time or UTC. Plain logs only.",
        synonyms: &["log", "time", "timestamp", "date", "utc", "iso"],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_if_exists",
        section: "Logging",
        label: "If the log file exists",
        help: "New file: a number is added (name-1.log). Append: continue your own private file, with a header line per connection; appended logs are never split by size.",
        synonyms: &["log", "append", "overwrite", "exists", "existing", "putty"],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_header",
        section: "Logging",
        label: "Header and footer lines",
        help: "Plain logs: a line with the session, host and start time, and one with the end time, in new and appended logs. On by default; always on when appending. The remote host can print look-alike lines, so a log is a record, not evidence.",
        synonyms: &["log", "header", "footer", "banner", "start", "end"],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_rotate",
        section: "Logging",
        label: "New file after",
        help: "Rotation never splits a line: a file ends at the first line end after the size.",
        synonyms: &["log", "rotate", "rotation", "size", "split", "limit"],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_lock_input",
        section: "Logging",
        label: "Lock input if logging fails",
        help: "When a log can't be written (disk full, folder removed), nothing you type reaches the session until you retry or stop logging.",
        synonyms: &["log", "lock", "audit", "compliance", "failure", "block"],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "highlight_output",
        section: "Terminal",
        label: "Highlight output",
        help: "Colours errors, warnings and state changes (a link going down or up), and dims timestamps. Only text the server left uncoloured; off in full-screen apps; copied text and logs are unchanged.",
        synonyms: &[
            "syntax",
            "keywords",
            "colour",
            "color",
            "errors",
            "warnings",
            "highlighting",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "highlight_rich",
        section: "Terminal",
        label: "Rich colouring",
        help: "Also colours IP and MAC addresses, interface names, URLs and words like ok or running, as MobaXterm does. Busier: every line of network output gets several colours.",
        synonyms: &[
            "rich",
            "mobaxterm",
            "addresses",
            "interfaces",
            "urls",
            "colour",
            "color",
        ],
        needs: Needs::Now,
    },
    // TERM-124: PuTTY-style mouse clipboard, opt-in.
    SettingDef {
        id: "copy_on_select",
        section: "Terminal",
        label: "Copy on select",
        help: "Text you select with the mouse in a terminal goes to the clipboard as soon as you release the button, as in PuTTY. It replaces what the clipboard held. Off: copy with ⌘C (Ctrl+Shift+C on Windows and Linux).",
        synonyms: &[
            "putty",
            "copy",
            "select",
            "selection",
            "clipboard",
            "mouse",
            "auto copy",
            "highlight to copy",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "mouse_paste",
        section: "Terminal",
        label: "Paste with the mouse",
        help: "A right click, a middle click or either pastes the clipboard into the terminal, as in PuTTY. Several lines or hidden characters still wait for Enter. Never in PROD sessions: paste there with ⌘V (Ctrl+Shift+V on Windows and Linux).",
        synonyms: &[
            "putty",
            "paste",
            "right click",
            "middle click",
            "mouse",
            "clipboard",
            "button",
        ],
        needs: Needs::Now,
    },
    // Issue #201: Windows and Linux only (on macOS tabs switch with ⌘⇧[ / ⌘⇧] and these keys always reach the program).
    SettingDef {
        id: "ctrl_page_tabs",
        section: "Terminal",
        label: "Ctrl+PgUp / Ctrl+PgDn switch tabs",
        help: "On: Ctrl+PgUp and Ctrl+PgDn go to the previous and next tab. Off: in a terminal they go to the program (vim -p, tmux, mc), and tabs switch with Ctrl+Tab and Ctrl+Shift+Tab.",
        synonyms: &[
            "page up",
            "page down",
            "pgup",
            "pgdn",
            "tabs",
            "next tab",
            "previous tab",
            "vim",
            "shortcut",
            "keyboard",
        ],
        needs: Needs::Now,
    },
    // Issue #227. PROD sessions always ask (UI_SPEC §5), whatever this says.
    SettingDef {
        id: "confirm_close",
        section: "Terminal",
        label: "Confirm closing live sessions",
        help: "On: closing a tab or split pane with a connected session or a running program asks first. Off: it closes at once. PROD sessions, a running Run on hosts and quitting MyXterm always ask.",
        synonyms: &[
            "close",
            "close tab",
            "confirm",
            "confirmation",
            "ask",
            "don't ask",
            "warning",
            "disconnect",
            "prompt",
        ],
        needs: Needs::Now,
    },
    // TERM-127 (issue #302): Windows Terminal-style Ctrl+C / Ctrl+V, opt-in, Windows and Linux only (on macOS ⌘C / ⌘V
    // copy and paste, and Ctrl+C / Ctrl+V always reach the program).
    SettingDef {
        id: "ctrl_c_copies",
        section: "Terminal",
        label: "Ctrl+C copies the selection",
        help: "With text selected, Ctrl+C copies it instead of interrupting the program, and the selection goes away, so pressing Ctrl+C again interrupts. Never in PROD sessions: there Ctrl+C always interrupts; copy with Ctrl+Shift+C.",
        synonyms: &[
            "ctrl+c",
            "copy",
            "interrupt",
            "selection",
            "clipboard",
            "windows terminal",
            "shortcut",
            "keyboard",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "ctrl_v_pastes",
        section: "Terminal",
        label: "Ctrl+V pastes",
        help: "Ctrl+V pastes the clipboard as Ctrl+Shift+V does; several lines or hidden characters still wait for Enter. Off by default: vim uses Ctrl+V for block selection and the shell for typing the next key as is. Never in PROD sessions: there Ctrl+V goes to the program; paste with Ctrl+Shift+V.",
        synonyms: &[
            "ctrl+v",
            "paste",
            "clipboard",
            "windows terminal",
            "shortcut",
            "keyboard",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "option_as_meta",
        section: "Terminal",
        label: crate::platform::key("Option as Meta", "Alt as Meta"),
        help: crate::platform::key(
            "Option+key sends ESC and the key (Option+B: ESC b, word back in a shell), as the remote program expects, instead of the character the layout gives (∫). Choose one side to keep the other for characters like @ or €. Off by default.",
            "Alt+key sends ESC and the key (Alt+B: ESC b, word back in a shell) instead of the character the input system gives. Off by default.",
        ),
        synonyms: &[
            "option", "alt", "meta", "escape", "esc", "emacs", "readline", "word", "modifier",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "files_auto_open",
        section: "Files",
        label: "Open Files automatically",
        help: "When an SSH session's server offers SFTP, the Files panel connects and opens by itself.",
        synonyms: &["sftp", "browser", "file manager", "auto", "panel", "dock"],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "files_edit_with",
        section: "Files",
        label: "Edit with",
        help: "The text editor that F4 (Edit) in the Files panel opens remote files in: a command, with {file} where the file goes (else it is added at the end), run without a shell. Empty: the default text editor (open -t) on macOS, Notepad on Windows, the plain-text editor on Linux. Programs that open files by type (open, xdg-open, start) are refused.",
        synonyms: &["editor", "text editor", "vim", "code", "notepad", "f4"],
        needs: Needs::Now,
    },
    SettingDef {
        id: "environment_labels",
        section: "Hosts",
        label: "Environment labels",
        help: "Your own environments beside PROD, STG and LAB: a name and a colour. Production-like ones get every PROD guard. Edited below.",
        synonyms: &[
            "environment",
            "label",
            "tag",
            "prod",
            "production",
            "colour",
            "color",
            "custom",
            "qa",
            "dev",
            "dr",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "recent",
        section: "Hosts",
        label: "Recent hosts",
        help: "The last sessions you opened, shown at the top of Hosts. Ids only, kept on this computer.",
        synonyms: &["history", "recent", "last used"],
        needs: Needs::Now,
    },
    SettingDef {
        id: "lock_arrangement",
        section: "Hosts",
        label: "Lock the session tree",
        help: "No dragging, cut and paste, renaming or deleting in the Sessions sidebar. For shared consoles.",
        synonyms: &[
            "arrangement",
            "drag",
            "drop",
            "freeze",
            "folders",
            "read only",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "rdp_client",
        section: "Remote desktop",
        label: "RDP client",
        help: "Built-in: RDP sessions open in a MyXterm tab, with the identity strip and in-pane sign-in; no other app is needed. System app: they open in the RDP app of this computer (Windows App, Remote Desktop Connection, Remmina, FreeRDP). If the chosen one isn't available, the other opens and a note says so. A session's own \u{201c}Open in\u{201d} choice wins. A session that uses an SSH tunnel always opens in the system app. The built-in client has no drives or sound yet.",
        synonyms: &[
            "rdp",
            "remote desktop",
            "windows",
            "windows app",
            "embedded",
            "built-in",
            "mstsc",
            "tab",
        ],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "vnc_client",
        section: "Remote desktop",
        label: "VNC client",
        help: "Built-in (default): VNC sessions open in a MyXterm tab, with the identity strip and in-pane sign-in; no other app is needed. The tab has no clipboard or file transfer yet. System app: they open in the VNC app of this computer (Screen Sharing, TigerVNC, Remmina). Where MyXterm\u{2019}s VNC engine isn\u{2019}t installed, the system app opens. A session\u{2019}s own \u{201c}Open in\u{201d} choice wins. Through an SSH tunnel the tab runs this computer\u{2019}s OpenSSH client with your SSH keys or agent (no password prompt); the tunnel\u{2019}s SSH session must have been opened once so its host key is saved.",
        synonyms: &[
            "vnc",
            "remote desktop",
            "screen sharing",
            "tigervnc",
            "built-in",
            "embedded",
            "tab",
        ],
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "rdp_clipboard",
        section: "Remote desktop",
        label: "Clipboard in RDP tabs",
        help: "Copy and paste text between this computer and the remote session. Your text goes to the remote only when it asks while you are working in that tab; text the remote copies reaches your clipboard only right after you used the tab (otherwise \u{201c}Copy remote text\u{201d} appears). PROD hosts get your text only when you paste, and multi-line text needs a second paste press. On macOS, \u{2318}C, \u{2318}X and \u{2318}V are sent as Ctrl. Files (not for PROD hosts): files the remote copies appear as \u{201c}Save N remote files\u{2026}\u{201d} and download only when you choose a folder, never replacing a file; your files go over with \u{201c}Send files\u{2026}\u{201d}, by dropping them on the desktop, or by pasting files copied in Finder or Explorer, and are taken off the remote clipboard when you leave the tab. Folders: not yet.",
        synonyms: &["clipboard", "copy", "paste", "rdp", "remote desktop"],
        needs: Needs::Reconnect,
    },
    // WS-001 / SESS-102 (WORKSPACES_R1): PROD never connects by itself; that is not a setting.
    SettingDef {
        id: "restore_last_session",
        section: "Workspaces",
        label: "Restore last session on start",
        help: "Reopens the tabs you had open, without connecting: each waits for Connect. Remembers open tabs, including unsaved hosts and folders, in last-session.toml; turning this off deletes it.",
        synonyms: &["reopen", "startup", "tabs", "resume", "session restore"],
        needs: Needs::Now,
    },
    SettingDef {
        id: "connect_restored",
        section: "Workspaces",
        label: "Connect restored tabs automatically",
        help: "Restored and opened-in-bulk tabs connect by themselves, four at a time. Never PROD, sessions with a startup command or unsaved hosts: those wait for Connect.",
        synonyms: &["auto connect", "reconnect", "cold tabs", "startup"],
        needs: Needs::Now,
    },
    SettingDef {
        id: "open_many_cold",
        section: "Workspaces",
        label: "Open folders and selections without connecting",
        help: "\u{201c}Open all\u{201d} and \u{201c}Open selected\u{201d} add the tabs and wait for Connect in each. Off: they connect four at a time (PROD always waits).",
        synonyms: &["open all", "folder", "bulk", "cold tabs", "many"],
        needs: Needs::Now,
    },
    // APP-101: where everything is kept, and what portable mode means for passwords. Information rows, no control.
    SettingDef {
        id: "data_location",
        section: "Security",
        label: "Where MyXterm keeps its files",
        help: "Settings, saved sessions, tunnels, logs and known hosts. Never passwords.",
        synonyms: &[
            "portable",
            "usb",
            "data folder",
            "profile",
            "appdata",
            "location",
            "config",
        ],
        needs: Needs::Now,
    },
    SettingDef {
        id: "saved_passwords",
        section: "Security",
        label: "Saved passwords",
        help: "Kept only in this computer's system keychain, never in a file of MyXterm's.",
        synonyms: &[
            "password",
            "keychain",
            "credential manager",
            "secrets",
            "vault",
            "portable",
        ],
        needs: Needs::Now,
    },
    // UPD-001: the full page is Tools → Updates; this row is how Settings finds it.
    SettingDef {
        id: "updates",
        section: "Updates",
        label: "Check for updates",
        help: "Off until you choose. One small signed file from github.com, no identifiers. Settings, previews, skipped versions and revert are on the Updates page.",
        synonyms: &[
            "update",
            "upgrade",
            "new version",
            "release",
            "preview",
            "beta",
            "auto update",
        ],
        needs: Needs::Now,
    },
];

/// Sections in page order.
const SECTIONS: [&str; 9] = [
    "Appearance",
    "Terminal",
    "Logging",
    "Files",
    "Hosts",
    "Workspaces",
    "Remote desktop",
    "Security",
    "Updates",
];

/// Whether `def` matches the search: every word must appear in its label, section, help or synonyms.
pub(crate) fn matches(def: &SettingDef, query: &str) -> bool {
    let hay = format!(
        "{} {} {} {}",
        def.label,
        def.section,
        def.help,
        def.synonyms.join(" ")
    )
    .to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|w| hay.contains(w))
}

/// Settings locked by an administrator policy: id → reason. Empty until policy files exist (P1).
#[derive(Default)]
pub(crate) struct Policy {
    pub origin: &'static str,
    pub locked: Vec<(&'static str, &'static str)>,
}

impl Policy {
    pub fn lock_of(&self, id: &str) -> Option<&'static str> {
        self.locked.iter().find(|(i, _)| *i == id).map(|(_, r)| *r)
    }
}

impl Workspace {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.env_labels_init(cx);
        self.term_settings_init(window, cx);
        if self.settings_search.is_none() {
            let input = cx.new(|cx| TextInput::new("Search settings", "", cx).max_len(80));
            self._subs.push(
                cx.subscribe(&input, |_, _, _: &crate::text_input::InputEvent, cx| {
                    cx.notify()
                }),
            );
            self.settings_search = Some(input);
        }
        self.ensure_edit_with_input(cx);
        if self.log_inputs.is_none() {
            let placeholder = crate::app_settings::default_log_folder()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "Full path of the log folder".into());
            let folder = cx.new(|cx| {
                TextInput::new(&placeholder, &self.log_settings.folder, cx)
                    .mono()
                    .first_line_paste()
                    .max_len(1024)
            });
            let template = cx.new(|cx| {
                TextInput::new(
                    myxterm_sessionlog::DEFAULT_TEMPLATE,
                    &self.log_settings.template,
                    cx,
                )
                .mono()
                .first_line_paste()
                .max_len(256)
            });
            self._subs.push(cx.subscribe(
                &folder,
                |ws, input, _: &crate::text_input::InputEvent, cx| {
                    ws.log_settings.folder = input.read(cx).text();
                    ws.save_settings();
                    cx.notify();
                },
            ));
            self._subs.push(cx.subscribe(
                &template,
                |ws, input, _: &crate::text_input::InputEvent, cx| {
                    // Only a valid template is saved; the row shows why another isn't.
                    let t = input.read(cx).text();
                    if myxterm_sessionlog::validate(&t).is_ok() {
                        ws.log_settings.template = t;
                        ws.save_settings();
                    }
                    cx.notify();
                },
            ));
            self.log_inputs = Some((folder, template));
        }
        let i = match self.tabs.iter().position(|t| matches!(t, Tab::Settings)) {
            Some(i) => i,
            None => {
                self.tabs.push(Tab::Settings);
                self.tabs.len() - 1
            }
        };
        self.activate(i, window, cx);
        if let Some(s) = &self.settings_search {
            window.focus(&s.focus_handle(cx), cx);
        }
    }

    /// Whether a setting differs from its default (shows the Reset button).
    fn setting_changed(&self, id: &str) -> bool {
        let d = crate::app_settings::Settings::default();
        match id {
            "theme" => self.theme_choice != d.theme,
            "command_bar_pinned" => self.bar_pinned != d.command_bar_pinned,
            "command_bar_labels" => self.bar_labels != d.command_bar_labels,
            "files_auto_open" => self.files_auto != d.files_auto_open,
            "files_edit_with" => crate::edit_copy::edit_with() != d.files_edit_with,
            "highlight_output" => self.highlight != d.highlight_output,
            "highlight_rich" => self.highlight_rich != d.highlight_rich,
            "copy_on_select" => self.copy_on_select != d.copy_on_select,
            "mouse_paste" => self.mouse_paste != d.mouse_paste,
            "ctrl_page_tabs" => self.ctrl_page_tabs != d.ctrl_page_switches_tabs,
            "confirm_close" => self.confirm_close != d.confirm_close_live,
            "ctrl_c_copies" => self.ctrl_c_copies != d.ctrl_c_copies,
            "ctrl_v_pastes" => self.ctrl_v_pastes != d.ctrl_v_pastes,
            "recent" => !self.recent.is_empty(),
            "log_sessions" => self.log_settings.enabled != d.logging.enabled,
            "log_folder" => self.log_settings.folder != d.logging.folder,
            "log_template" => self.log_settings.template != d.logging.template,
            "log_format" => self.log_settings.format != d.logging.format,
            "log_timestamps" => self.log_settings.timestamps != d.logging.timestamps,
            "log_rotate" => self.log_settings.rotate_mb != d.logging.rotate_mb,
            "log_if_exists" => self.log_settings.if_exists != d.logging.if_exists,
            "log_header" => self.log_settings.header != d.logging.header,
            "log_lock_input" => self.log_settings.lock_input != d.logging.lock_input,
            "lock_arrangement" => self.tree.locked != d.lock_arrangement,
            "rdp_client" => self.rdp_client != d.rdp_client,
            "vnc_client" => self.vnc_client != d.vnc_client,
            "rdp_clipboard" => self.rdp_clipboard != d.rdp_clipboard,
            "restore_last_session" => self.restore_last != d.restore_last_session,
            "option_as_meta" => self.option_as_meta != d.option_as_meta,
            "connect_restored" => self.connect_restored != d.connect_restored,
            "open_many_cold" => self.open_many_cold != d.open_many_cold,
            "terminal_font" => self.term_look.font != d.terminal_font,
            "terminal_font_size" => self.term_look.size != d.terminal_font_size,
            "terminal_scheme" => self.term_look.scheme != d.terminal_scheme,
            "terminal_colors" => self.term_look.colors.is_some(),
            _ => false,
        }
    }

    fn reset_setting(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let d = crate::app_settings::Settings::default();
        match id {
            "theme" => return self.set_theme_choice(d.theme, window, cx),
            "command_bar_pinned" => self.bar_pinned = d.command_bar_pinned,
            "command_bar_labels" => self.bar_labels = d.command_bar_labels,
            "files_auto_open" => self.files_auto = d.files_auto_open,
            "files_edit_with" => self.reset_edit_with(&d.files_edit_with, cx),
            "rdp_client" => self.rdp_client = d.rdp_client,
            "vnc_client" => self.vnc_client = d.vnc_client,
            "copy_on_select" => {
                self.copy_on_select = d.copy_on_select;
                crate::terminal_view::set_copy_on_select(self.copy_on_select);
            }
            "mouse_paste" => {
                self.mouse_paste = d.mouse_paste;
                crate::terminal_view::set_mouse_paste(self.mouse_paste);
            }
            "ctrl_page_tabs" => {
                self.ctrl_page_tabs = d.ctrl_page_switches_tabs;
                crate::terminal_view::set_ctrl_page_tabs(self.ctrl_page_tabs);
                window.refresh();
            }
            "confirm_close" => self.confirm_close = d.confirm_close_live,
            "ctrl_c_copies" => {
                self.ctrl_c_copies = d.ctrl_c_copies;
                crate::terminal_view::set_ctrl_c_copies(self.ctrl_c_copies);
            }
            "ctrl_v_pastes" => {
                self.ctrl_v_pastes = d.ctrl_v_pastes;
                crate::terminal_view::set_ctrl_v_pastes(self.ctrl_v_pastes);
            }
            "rdp_clipboard" => {
                self.rdp_clipboard = d.rdp_clipboard;
                crate::rdp_view::set_clipboard_allowed(self.rdp_clipboard);
            }
            "restore_last_session" => self.set_restore_last(d.restore_last_session),
            "option_as_meta" => {
                self.option_as_meta = d.option_as_meta;
                crate::terminal_view::set_option_as_meta(self.option_as_meta);
            }
            "connect_restored" => self.connect_restored = d.connect_restored,
            "open_many_cold" => self.open_many_cold = d.open_many_cold,
            // These save and apply themselves.
            "terminal_font" => return self.set_term_font(d.terminal_font, cx),
            "terminal_font_size" => return self.set_term_size(d.terminal_font_size, cx),
            "terminal_scheme" => return self.set_term_scheme(d.terminal_scheme, cx),
            "terminal_colors" => return self.set_term_colors(None, cx),
            "highlight_output" => {
                self.highlight = d.highlight_output;
                crate::terminal_view::set_highlight(self.highlight);
                window.refresh();
            }
            "highlight_rich" => {
                self.highlight_rich = d.highlight_rich;
                crate::terminal_view::set_highlight_rich(self.highlight_rich);
                window.refresh();
            }
            "recent" => self.recent.clear(),
            "log_sessions" => self.log_settings.enabled = d.logging.enabled,
            "log_folder" | "log_template" => {
                let folder = id == "log_folder";
                let value = if folder {
                    d.logging.folder.clone()
                } else {
                    d.logging.template.clone()
                };
                if let Some((f, t)) = self.log_inputs.clone() {
                    let input = if folder { f } else { t };
                    input.update(cx, |i, cx| i.set_text(&value, cx));
                }
                if folder {
                    self.log_settings.folder = value;
                } else {
                    self.log_settings.template = value;
                }
            }
            "log_format" => self.log_settings.format = d.logging.format,
            "log_timestamps" => self.log_settings.timestamps = d.logging.timestamps,
            "log_rotate" => self.log_settings.rotate_mb = d.logging.rotate_mb,
            "log_if_exists" => self.log_settings.if_exists = d.logging.if_exists,
            "log_header" => self.log_settings.header = d.logging.header,
            "log_lock_input" => self.log_settings.lock_input = d.logging.lock_input,
            "lock_arrangement" => {
                if self.tree.locked != d.lock_arrangement {
                    self.toggle_tree_lock(cx);
                }
                return;
            }
            _ => return,
        }
        self.save_settings();
        cx.notify();
    }

    pub(super) fn settings_page(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let query = self
            .settings_search
            .as_ref()
            .map(|s| s.read(cx).text())
            .unwrap_or_default();
        let policy = Policy::default();
        let mut page = div()
            .w(px(size::TOOL_PAGE))
            .max_w_full()
            .px_6()
            .pt_8()
            .pb_8()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child("Settings"),
                    )
                    .child(div().text_color(c(color::TEXT_SECONDARY)).child(
                        "Saved on this computer in settings.toml. No account, nothing synced.",
                    )),
            )
            .children(
                self.settings_search
                    .clone()
                    .map(|s| div().max_w(px(420.0)).child(s)),
            );
        let mut any = false;
        for section in SECTIONS {
            let rows: Vec<&SettingDef> = SETTINGS
                .iter()
                .filter(|d| d.section == section && shown_here(d) && matches(d, &query))
                .collect();
            if rows.is_empty() {
                continue;
            }
            any = true;
            let n = rows.len();
            let mut card = div()
                .rounded(px(size::R_LG))
                .bg(c(color::SURFACE))
                .border_1()
                .border_color(c(color::BORDER))
                .shadow(theme::elevation(1))
                .flex()
                .flex_col();
            let labels_row = rows.iter().any(|d| d.id == "environment_labels");
            for (i, def) in rows.into_iter().enumerate() {
                card = card.child(self.setting_row(def, i + 1 == n, &policy, cx));
            }
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(size::UI_TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(section),
                    )
                    .child(card)
                    .when(labels_row, |d| {
                        d.child(
                            div()
                                .pt_2()
                                .text_size(px(size::UI_TEXT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::TEXT))
                                .child("Environment labels"),
                        )
                        .child(self.env_labels_card(cx))
                    }),
            );
        }
        if !any {
            page = page.child(
                div()
                    .pt_8()
                    .flex()
                    .justify_center()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(format!("No setting matches “{}”.", query.trim())),
            );
        }
        // BUG-110: the scroll position lives in `settings_scroll`, which also draws the page's scrollbar.
        self.settings_scroll.wrap(
            div()
                .id("settings-page")
                .size_full()
                .overflow_y_scroll()
                .bg(c(color::TERMINAL))
                .flex()
                .justify_center()
                // BUG-098: the page keeps its own height; stretched to the window's, it left nothing to scroll.
                .items_start()
                .text_size(px(size::UI_TEXT))
                .child(page),
        )
    }

    fn setting_row(
        &self,
        def: &SettingDef,
        last: bool,
        policy: &Policy,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = def.id;
        let locked = policy.lock_of(id);
        let changed = self.setting_changed(id);
        let control: gpui::AnyElement = match id {
            "theme" => self.theme_segments(locked.is_none(), cx).into_any_element(),
            "command_bar_pinned" => self
                .switch(
                    "set-pin",
                    self.bar_pinned,
                    locked.is_none(),
                    cx,
                    |ws, w, cx| {
                        w.dispatch_action(Box::new(ToggleCommandBar), cx);
                        let _ = ws;
                    },
                )
                .into_any_element(),
            "command_bar_labels" => self
                .switch(
                    "set-labels",
                    self.bar_labels,
                    locked.is_none(),
                    cx,
                    |ws, w, cx| {
                        w.dispatch_action(Box::new(ToggleCommandBarLabels), cx);
                        let _ = ws;
                    },
                )
                .into_any_element(),
            "highlight_output" => self
                .switch(
                    "set-highlight",
                    self.highlight,
                    locked.is_none(),
                    cx,
                    |ws, w, cx| {
                        ws.highlight = !ws.highlight;
                        crate::terminal_view::set_highlight(ws.highlight);
                        ws.save_settings();
                        w.refresh();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "highlight_rich" => self
                .switch(
                    "set-highlight-rich",
                    self.highlight_rich,
                    locked.is_none() && self.highlight,
                    cx,
                    |ws, w, cx| {
                        ws.highlight_rich = !ws.highlight_rich;
                        crate::terminal_view::set_highlight_rich(ws.highlight_rich);
                        ws.save_settings();
                        w.refresh();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "copy_on_select" => self
                .switch(
                    "set-copy-on-select",
                    self.copy_on_select,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.copy_on_select = !ws.copy_on_select;
                        crate::terminal_view::set_copy_on_select(ws.copy_on_select);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "ctrl_c_copies" => self
                .switch(
                    "set-ctrl-c-copies",
                    self.ctrl_c_copies,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.ctrl_c_copies = !ws.ctrl_c_copies;
                        crate::terminal_view::set_ctrl_c_copies(ws.ctrl_c_copies);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "ctrl_v_pastes" => self
                .switch(
                    "set-ctrl-v-pastes",
                    self.ctrl_v_pastes,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.ctrl_v_pastes = !ws.ctrl_v_pastes;
                        crate::terminal_view::set_ctrl_v_pastes(ws.ctrl_v_pastes);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "ctrl_page_tabs" => self
                .switch(
                    "set-ctrl-page-tabs",
                    self.ctrl_page_tabs,
                    locked.is_none(),
                    cx,
                    |ws, w, cx| {
                        ws.ctrl_page_tabs = !ws.ctrl_page_tabs;
                        crate::terminal_view::set_ctrl_page_tabs(ws.ctrl_page_tabs);
                        ws.save_settings();
                        w.refresh();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "confirm_close" => self
                .switch(
                    "set-confirm-close",
                    self.confirm_close,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.confirm_close = !ws.confirm_close;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "mouse_paste" => self
                .segments(
                    "set-mouse-paste",
                    &["Off", "Right click", "Middle click", "Both"],
                    crate::app_settings::MousePaste::ALL
                        .iter()
                        .position(|c| *c == self.mouse_paste)
                        .unwrap_or(0),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.mouse_paste = crate::app_settings::MousePaste::ALL
                            .get(i)
                            .copied()
                            .unwrap_or_default();
                        crate::terminal_view::set_mouse_paste(ws.mouse_paste);
                    },
                )
                .into_any_element(),
            "files_auto_open" => self
                .switch(
                    "set-files",
                    self.files_auto,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.files_auto = !ws.files_auto;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "option_as_meta" => {
                use crate::app_settings::OptionAsMeta as O;
                // Left and Right only where the sides can be told apart (macOS); elsewhere Off or On (both Alts).
                if crate::platform::IS_MAC {
                    let at = [O::Off, O::Left, O::Right, O::Both]
                        .iter()
                        .position(|o| *o == self.option_as_meta)
                        .unwrap_or(0);
                    self.segments(
                        "set-option-meta",
                        &["Off", "Left", "Right", "Both"],
                        at,
                        locked.is_none(),
                        cx,
                        |ws, i| {
                            ws.option_as_meta = [O::Off, O::Left, O::Right, O::Both][i.min(3)];
                            crate::terminal_view::set_option_as_meta(ws.option_as_meta);
                        },
                    )
                    .into_any_element()
                } else {
                    self.segments(
                        "set-option-meta",
                        &["Off", "On"],
                        usize::from(self.option_as_meta != O::Off),
                        locked.is_none(),
                        cx,
                        |ws, i| {
                            ws.option_as_meta = if i == 1 { O::Both } else { O::Off };
                            crate::terminal_view::set_option_as_meta(ws.option_as_meta);
                        },
                    )
                    .into_any_element()
                }
            }
            "rdp_client" => self
                .segments(
                    "set-rdp-client",
                    &["Built-in", "System app"],
                    usize::from(self.rdp_client == crate::app_settings::RdpClient::System),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.rdp_client = if i == 1 {
                            crate::app_settings::RdpClient::System
                        } else {
                            crate::app_settings::RdpClient::Builtin
                        };
                    },
                )
                .into_any_element(),
            // Built-in is offered only where the engine is installed (VNC-UI-R4 M7); without it the segment says
            // why (review VNC-VIEW-R1 wording).
            "vnc_client" => {
                let row = vnc_client_row(
                    self.vnc_client,
                    myxterm_vnc::engine_path().is_some(),
                    locked.is_none(),
                );
                self.segments(
                    "set-vnc-client",
                    row.labels,
                    row.selected,
                    row.enabled,
                    cx,
                    |ws, i| {
                        ws.vnc_client = if i == 0 {
                            crate::app_settings::VncClient::Builtin
                        } else {
                            crate::app_settings::VncClient::System
                        };
                    },
                )
                .into_any_element()
            }
            "rdp_clipboard" => self
                .switch(
                    "set-rdp-clipboard",
                    self.rdp_clipboard,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.rdp_clipboard = !ws.rdp_clipboard;
                        crate::rdp_view::set_clipboard_allowed(ws.rdp_clipboard);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "restore_last_session" => self
                .switch(
                    "set-restore-last",
                    self.restore_last,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        let on = !ws.restore_last;
                        ws.set_restore_last(on);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "connect_restored" => self
                .switch(
                    "set-connect-restored",
                    self.connect_restored,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.connect_restored = !ws.connect_restored;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "open_many_cold" => self
                .switch(
                    "set-open-cold",
                    self.open_many_cold,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.open_many_cold = !ws.open_many_cold;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "lock_arrangement" => self
                .switch(
                    "set-tree-lock",
                    self.tree.locked,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| ws.toggle_tree_lock(cx),
                )
                .into_any_element(),
            "recent" => div()
                .text_color(c(color::TEXT_SECONDARY))
                .child(format!("{} saved", self.recent.len()))
                .into_any_element(),
            "log_sessions" => self
                .switch(
                    "set-log",
                    self.log_settings.enabled,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.log_settings.enabled = !ws.log_settings.enabled;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "log_lock_input" => self
                .switch(
                    "set-log-lock",
                    self.log_settings.lock_input,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.log_settings.lock_input = !ws.log_settings.lock_input;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "files_edit_with" => self.edit_with_control(),
            "log_folder" | "log_template" => {
                let input = self.log_inputs.as_ref().map(|(f, t)| {
                    if id == "log_folder" {
                        f.clone()
                    } else {
                        t.clone()
                    }
                });
                let error = match (id, &input) {
                    ("log_template", Some(t)) => myxterm_sessionlog::validate(&t.read(cx).text())
                        .err()
                        .map(|e| e.to_string()),
                    ("log_folder", _) => self.log_settings.root().err(),
                    _ => None,
                };
                div()
                    .w(px(300.0))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(input)
                    .when_some(error, |d, e| {
                        d.child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::ERROR))
                                .child(e),
                        )
                    })
                    .into_any_element()
            }
            "log_format" => self
                .segments(
                    "set-log-format",
                    &["Plain", "Raw"],
                    usize::from(self.log_settings.format == LogFormat::Raw),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.log_settings.format = if i == 1 {
                            LogFormat::Raw
                        } else {
                            LogFormat::Plain
                        };
                    },
                )
                .into_any_element(),
            "log_timestamps" => self
                .segments(
                    "set-log-time",
                    &["Off", "Local", "UTC"],
                    match self.log_settings.timestamps {
                        LogStamps::Off => 0,
                        LogStamps::Local => 1,
                        LogStamps::Utc => 2,
                    },
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.log_settings.timestamps = match i {
                            1 => LogStamps::Local,
                            2 => LogStamps::Utc,
                            _ => LogStamps::Off,
                        };
                    },
                )
                .into_any_element(),
            "log_if_exists" => self
                .segments(
                    "set-log-exists",
                    &["New file", "Append"],
                    usize::from(
                        self.log_settings.if_exists == myxterm_sessions::LogIfExists::Append,
                    ),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.log_settings.if_exists = if i == 1 {
                            myxterm_sessions::LogIfExists::Append
                        } else {
                            myxterm_sessions::LogIfExists::New
                        };
                    },
                )
                .into_any_element(),
            "log_header" => self
                .switch(
                    "set-log-header",
                    self.log_settings.header,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.log_settings.header = !ws.log_settings.header;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "log_rotate" => self
                .segments(
                    "set-log-rotate",
                    &["Never", "10 MB", "100 MB", "1 GB"],
                    LOG_ROTATE_MB
                        .iter()
                        .position(|m| *m == self.log_settings.rotate_mb)
                        .unwrap_or(0),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.log_settings.rotate_mb = LOG_ROTATE_MB[i.min(LOG_ROTATE_MB.len() - 1)]
                    },
                )
                .into_any_element(),
            "data_location" => div()
                .w(px(300.0))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .text_color(c(color::TEXT))
                        .child(crate::about::install_kind()),
                )
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(crate::about::data_location()),
                )
                .when_some(myxterm_paths::layout().read_only(), |d, why| {
                    d.child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::WARN))
                            .child(why.to_string()),
                    )
                })
                .when_some(myxterm_paths::layout().portable_note(), |d, note| {
                    d.child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(crate::about::portable_note_color()))
                            .child(note.to_string()),
                    )
                })
                .into_any_element(),
            "saved_passwords" => div()
                .w(px(300.0))
                .text_size(px(size::UI_SECONDARY))
                .when(myxterm_paths::is_portable(), |d| {
                    d.text_color(c(color::WARN))
                        .child(crate::about::PORTABLE_PASSWORDS)
                })
                .when(!myxterm_paths::is_portable(), |d| {
                    d.text_color(c(color::TEXT_SECONDARY))
                        .child(crate::credentials_view::store_name_title())
                })
                .into_any_element(),
            "updates" => {
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().text_color(c(color::TEXT_SECONDARY)).child(
                        match self.upd.consent() {
                            myxterm_update::schedule::Consent::Undecided => {
                                "Not chosen".to_string()
                            }
                            myxterm_update::schedule::Consent::Off => "Off".to_string(),
                            myxterm_update::schedule::Consent::On if self.upd.on_by_default() => {
                                format!("{} (default)", self.upd.state.frequency.label())
                            }
                            myxterm_update::schedule::Consent::On => {
                                self.upd.state.frequency.label().to_string()
                            }
                        },
                    ))
                    .child(
                        Self::button_kind("set-updates", "", "Open Updates", ButtonKind::Secondary)
                            .on_click(cx.listener(|ws, _, window, cx| ws.open_updates(window, cx))),
                    )
                    .into_any_element()
            }
            "environment_labels" => div()
                .text_color(c(color::TEXT_SECONDARY))
                .child(
                    match myxterm_sessions::env_labels::installed().labels().len() {
                        0 => "None of your own".to_string(),
                        1 => "1 label".to_string(),
                        n => format!("{n} labels"),
                    },
                )
                .into_any_element(),
            "terminal_font" => self.term_font_control(locked.is_none(), cx),
            "terminal_font_size" => self.term_size_control(locked.is_none(), cx),
            "terminal_scheme" => self.term_scheme_control(locked.is_none(), cx),
            "terminal_colors" => self.term_colors_control(locked.is_none(), cx),
            "terminal_type" => div()
                .font_family(theme::MONO_FONT)
                .text_color(c(color::TEXT_SECONDARY))
                .child(myxterm_sessions::DEFAULT_TERM)
                .into_any_element(),
            _ => div()
                .text_color(c(color::TEXT_SECONDARY))
                .child("System")
                .into_any_element(),
        };
        let marker = match def.needs {
            Needs::Now => None,
            Needs::Reconnect => Some("applies to new sessions"),
            Needs::Restart => Some("needs a restart"),
        };
        div()
            .min_h(px(56.0))
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .gap_4()
            .when(!last, |d| d.border_b_1().border_color(c(color::SEPARATOR)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(color::TEXT))
                            .child(def.label)
                            .when_some(marker, |d, m| {
                                d.child(
                                    div()
                                        .text_size(px(size::UI_SECONDARY))
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(c(color::TEXT_TERTIARY))
                                        .child(m),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(match id {
                                "terminal_font_size" => {
                                    gpui::SharedString::from(super::term_settings::size_help())
                                }
                                _ => gpui::SharedString::from(def.help),
                            }),
                    )
                    .when_some(locked, |d, why| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::WARN))
                                .child(icon("lock", 12.0, color::WARN))
                                .child(format!("Locked by {}: {why}", policy.origin)),
                        )
                    }),
            )
            .when(changed && locked.is_none(), |d| {
                d.child(
                    Self::button_kind(
                        SETTING_RESET_IDS[SETTINGS.iter().position(|s| s.id == id).unwrap_or(0)],
                        "refresh",
                        if id == "recent" { "Clear" } else { "Reset" },
                        ButtonKind::Ghost,
                    )
                    .on_click(
                        cx.listener(move |ws, _, window, cx| ws.reset_setting(id, window, cx)),
                    ),
                )
            })
            .child(div().flex_none().child(control))
    }

    fn theme_segments(&self, enabled: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let mut track = div()
            .flex()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(size::R_LG))
            .bg(c(theme::segment_track()))
            .when(!enabled, |d| d.opacity(0.45));
        for (sid, choice, ic, label) in [
            ("set-theme-system", ThemeChoice::System, "monitor", "System"),
            ("set-theme-dark", ThemeChoice::Dark, "moon", "Dark"),
            ("set-theme-light", ThemeChoice::Light, "sun", "Light"),
            (
                "set-theme-hc",
                ThemeChoice::HighContrast,
                "contrast",
                "High contrast",
            ),
        ] {
            let on = self.theme_choice == choice;
            track = track.child(
                focusable(div().id(sid))
                    .h(px(26.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .rounded(px(size::R_MD))
                    .cursor_pointer()
                    .text_size(px(size::UI_SECONDARY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(if on {
                        color::TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .when(on, |d| {
                        d.bg(c(color::RAISED))
                            .border_1()
                            .border_color(c(color::BORDER))
                            .shadow(theme::elevation(1))
                    })
                    .when(enabled, |d| {
                        d.on_click(cx.listener(move |ws, _, window, cx| {
                            ws.set_theme_choice(choice, window, cx)
                        }))
                    })
                    .child(icon(
                        ic,
                        14.0,
                        if on {
                            color::ACCENT
                        } else {
                            color::TEXT_TERTIARY
                        },
                    ))
                    .child(label),
            );
        }
        track
    }

    /// A segmented choice (like the theme picker); `pick` sets the setting, which is then saved.
    pub(super) fn segments(
        &self,
        group: &'static str,
        labels: &[&'static str],
        selected: usize,
        enabled: bool,
        cx: &mut Context<Self>,
        pick: fn(&mut Workspace, usize),
    ) -> impl IntoElement {
        // Wraps instead of running past its card in narrow windows (five update frequencies, owner report).
        let mut track = div()
            .flex()
            .flex_wrap()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(size::R_LG))
            .bg(c(theme::segment_track()))
            .when(!enabled, |d| d.opacity(0.45));
        for (i, label) in labels.iter().enumerate() {
            let on = i == selected;
            track = track.child(
                focusable(div().id((group, i)))
                    .h(px(26.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .rounded(px(size::R_MD))
                    .cursor_pointer()
                    .text_size(px(size::UI_SECONDARY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(if on {
                        color::TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .when(on, |d| {
                        d.bg(c(color::RAISED))
                            .border_1()
                            .border_color(c(color::BORDER))
                            .shadow(theme::elevation(1))
                    })
                    .when(enabled, |d| {
                        d.on_click(cx.listener(move |ws, _, _, cx| {
                            pick(ws, i);
                            ws.save_settings();
                            cx.notify();
                        }))
                    })
                    .child(*label),
            );
        }
        track
    }

    /// An on/off switch: 36 × 20 track, accent fill when on (DES-007 accent discipline: checked = accent).
    pub(super) fn switch(
        &self,
        id: &'static str,
        on: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        toggle: fn(&mut Workspace, &mut Window, &mut Context<Workspace>),
    ) -> impl IntoElement {
        focusable(div().id(id))
            .w(px(36.0))
            .h(px(20.0))
            .flex_none()
            .rounded_full()
            .p(px(2.0))
            .flex()
            .when(on, |d| d.justify_end().bg(c(color::ACCENT_FILL)))
            .when(!on, |d| {
                d.bg(c(color::HOVER))
                    .border_1()
                    .border_color(c(color::CONTROL_BORDER))
            })
            .when(!enabled, |d| d.opacity(0.45))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(move |ws, _, window, cx| toggle(ws, window, cx)))
            })
            .child(
                div()
                    .size(px(if on { 16.0 } else { 14.0 }))
                    .rounded_full()
                    .bg(c(if on {
                        color::ON_ACCENT
                    } else {
                        color::TEXT_SECONDARY
                    })),
            )
    }
}

/// Rows that mean nothing on this platform stay out of the page: on macOS Ctrl+PgUp / Ctrl+PgDn switch no tabs, and
/// ⌘C / ⌘V copy and paste while Ctrl+C / Ctrl+V always reach the program (TERM-127).
fn shown_here(d: &SettingDef) -> bool {
    !(crate::platform::IS_MAC
        && matches!(d.id, "ctrl_page_tabs" | "ctrl_c_copies" | "ctrl_v_pastes"))
}

/// Element ids of the per-row Reset buttons, in [`SETTINGS`] order.
const SETTING_RESET_IDS: [&str; 41] = [
    "reset-theme",
    "reset-pin",
    "reset-labels",
    "reset-ui-font",
    "reset-term-font",
    "reset-term-size",
    "reset-term-scheme",
    "reset-term-colors",
    "reset-term-type",
    "reset-log",
    "reset-log-folder",
    "reset-log-template",
    "reset-log-format",
    "reset-log-time",
    "reset-log-exists",
    "reset-log-header",
    "reset-log-rotate",
    "reset-log-lock",
    "reset-highlight",
    "reset-highlight-rich",
    "reset-copy-on-select",
    "reset-mouse-paste",
    "reset-ctrl-page-tabs",
    "reset-confirm-close",
    "reset-ctrl-c-copies",
    "reset-ctrl-v-pastes",
    "reset-option-meta",
    "reset-files",
    "reset-edit-with",
    "reset-env-labels",
    "reset-recent",
    "reset-tree-lock",
    "reset-rdp-tab",
    "reset-vnc-client",
    "reset-rdp-clipboard",
    "reset-restore-last",
    "reset-connect-restored",
    "reset-open-cold",
    "reset-data-location",
    "reset-saved-passwords",
    "reset-updates",
];

/// What the "VNC client" row shows. Without the engine the row is disabled and shows System app (what will open),
/// while the stored value stays the default: the row is not "modified", Reset changes nothing and nothing is written
/// (VNC-DEFAULT B5).
struct VncClientRow {
    labels: &'static [&'static str],
    selected: usize,
    enabled: bool,
}

fn vnc_client_row(
    value: crate::app_settings::VncClient,
    engine: bool,
    unlocked: bool,
) -> VncClientRow {
    VncClientRow {
        labels: if engine {
            &["Built-in", "System app"]
        } else {
            &["Built-in: not included in this build", "System app"]
        },
        selected: usize::from(value == crate::app_settings::VncClient::System || !engine),
        enabled: unlocked && engine,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vnc_client_row_without_the_engine_is_disabled_on_the_system_app_and_stays_default() {
        use crate::app_settings::{Settings, VncClient};
        let d = Settings::default();
        assert_eq!(d.vnc_client, VncClient::Builtin);
        let row = vnc_client_row(d.vnc_client, false, true);
        assert_eq!(row.selected, 1, "shows System app, which is what opens");
        assert!(!row.enabled);
        assert_eq!(row.labels[0], "Built-in: not included in this build");
        // The value behind the row is untouched: not modified, Reset is a no-op, nothing is written.
        assert_eq!(d.vnc_client, Settings::default().vnc_client);
        let written = toml::to_string(&d).expect("write");
        assert!(!written.contains("vnc_client"), "{written}");
        // With the engine: Built-in selected and enabled; locked by policy: disabled.
        let row = vnc_client_row(VncClient::Builtin, true, true);
        assert_eq!((row.selected, row.enabled), (0, true));
        assert_eq!(row.labels, ["Built-in", "System app"]);
        assert_eq!(vnc_client_row(VncClient::System, true, true).selected, 1);
        assert!(!vnc_client_row(VncClient::Builtin, true, false).enabled);
    }

    #[test]
    fn every_setting_is_findable_by_its_label_and_each_synonym() {
        for d in &SETTINGS {
            assert!(matches(d, d.label), "{} by its label", d.id);
            for s in d.synonyms {
                assert!(matches(d, s), "{} by synonym {s}", d.id);
            }
        }
    }

    #[test]
    fn font_finds_both_the_interface_and_the_terminal_font() {
        let hits: Vec<&str> = SETTINGS
            .iter()
            .filter(|d| matches(d, "font"))
            .map(|d| d.id)
            .collect();
        assert!(
            hits.contains(&"ui_font") && hits.contains(&"terminal_font"),
            "{hits:?}"
        );
    }

    #[test]
    fn search_is_word_wise_and_case_insensitive() {
        let d = SETTINGS
            .iter()
            .find(|d| d.id == "files_auto_open")
            .expect("row");
        assert!(matches(d, "SFTP auto"));
        assert!(!matches(d, "sftp zzz"));
        assert!(matches(d, ""), "empty query shows everything");
    }

    #[test]
    fn ids_are_unique_and_every_section_is_listed() {
        let mut ids: Vec<&str> = SETTINGS.iter().map(|d| d.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), SETTINGS.len());
        for d in &SETTINGS {
            assert!(
                SECTIONS.contains(&d.section),
                "{} in unknown section {}",
                d.id,
                d.section
            );
        }
        assert_eq!(SETTING_RESET_IDS.len(), SETTINGS.len());
    }

    #[test]
    fn a_policy_lock_names_its_setting_and_reason() {
        let p = Policy {
            origin: "policy test",
            locked: vec![("files_auto_open", "set by your administrator")],
        };
        assert_eq!(
            p.lock_of("files_auto_open"),
            Some("set by your administrator")
        );
        assert_eq!(p.lock_of("theme"), None);
    }

    /// TERM-014: every logging option has a row in its own section, findable by "log".
    #[test]
    fn logging_rows_are_in_the_logging_section_and_found_by_log() {
        let rows: Vec<&str> = SETTINGS
            .iter()
            .filter(|d| d.section == "Logging")
            .map(|d| d.id)
            .collect();
        assert_eq!(
            rows,
            [
                "log_sessions",
                "log_folder",
                "log_template",
                "log_format",
                "log_timestamps",
                "log_if_exists",
                "log_header",
                "log_rotate",
                "log_lock_input"
            ]
        );
        for id in rows {
            let d = SETTINGS.iter().find(|d| d.id == id).expect("row");
            assert!(matches(d, "log"), "{id}");
            assert_eq!(d.needs, Needs::Reconnect, "{id} applies to new logs");
        }
    }

    /// TERM-126: the Terminal section in order, findable by the words of the Pikabu report and the TERM names.
    #[test]
    fn terminal_rows_are_in_order_and_found_by_what_people_type() {
        let rows: Vec<&str> = SETTINGS
            .iter()
            .filter(|d| d.section == "Terminal")
            .map(|d| d.id)
            .take(5)
            .collect();
        assert_eq!(
            rows,
            [
                "terminal_font",
                "terminal_font_size",
                "terminal_scheme",
                "terminal_colors",
                "terminal_type"
            ]
        );
        let hits = |q: &str| -> Vec<&str> {
            SETTINGS
                .iter()
                .filter(|d| matches(d, q))
                .map(|d| d.id)
                .collect()
        };
        for (q, id) in [
            ("blurry", "terminal_font"),
            ("midnight commander", "terminal_colors"),
            ("vga", "terminal_colors"),
            ("Consolas", "terminal_font"),
            ("ClearType", "terminal_font"),
            ("zoom", "terminal_font_size"),
            ("colour scheme", "terminal_scheme"),
            ("color", "terminal_scheme"),
            ("palette", "terminal_scheme"),
            ("TERM", "terminal_type"),
            ("emulation", "terminal_type"),
            ("vt100", "terminal_type"),
            ("xterm", "terminal_type"),
        ] {
            assert!(hits(q).contains(&id), "{q} finds {id}: {:?}", hits(q));
        }
        // The old help promised Ctrl+Shift zoom, which was never bound (review M6).
        assert!(
            SETTINGS
                .iter()
                .all(|d| !d.help.contains("Ctrl+Shift on Windows"))
        );
    }

    /// A lock on a Terminal row names it and leaves the others alone (review S9).
    #[test]
    fn terminal_rows_can_be_locked_by_policy() {
        let p = Policy {
            origin: "policy test",
            locked: vec![
                ("terminal_font", "set by your administrator"),
                ("terminal_scheme", "set by your administrator"),
            ],
        };
        assert!(p.lock_of("terminal_font").is_some());
        assert!(p.lock_of("terminal_scheme").is_some());
        assert_eq!(p.lock_of("terminal_font_size"), None);
    }

    #[test]
    fn only_rows_whose_change_waits_say_so() {
        let restart: Vec<&str> = SETTINGS
            .iter()
            .filter(|d| d.needs == Needs::Restart)
            .map(|d| d.id)
            .collect();
        assert_eq!(restart, ["ui_font"]);
    }

    /// APP-101: where the data is and what happens to passwords are found by what people type.
    #[test]
    fn portable_and_password_questions_find_the_security_rows() {
        let hits = |q: &str| -> Vec<&str> {
            SETTINGS
                .iter()
                .filter(|d| matches(d, q))
                .map(|d| d.id)
                .collect()
        };
        assert_eq!(hits("portable"), ["data_location", "saved_passwords"]);
        assert!(hits("usb").contains(&"data_location"));
        assert!(hits("password").contains(&"saved_passwords"));
        assert!(hits("keychain").contains(&"saved_passwords"));
    }
}
