//! MyXterm desktop app (v0.1, macOS first). GPUI shell around `myxterm-terminal` sessions.

#![forbid(unsafe_code)]
// Windows: a GUI program, so no console window opens beside the app (seen on a lab Windows Server). Debug builds
// keep the console for logs. `--version` still prints when stdout is redirected (CI, `myxterm --version > f`).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// The App Store edition (ADR-0021): the App Store updates it (guideline 2.4.5 vii), and only macOS has it.
#[cfg(all(feature = "mac-app-store", feature = "update-checker"))]
compile_error!(
    "the App Store edition is built with --no-default-features: it never looks for updates itself"
);
#[cfg(all(feature = "mac-app-store", not(target_os = "macos")))]
compile_error!("the App Store edition is for macOS only");

mod about;
mod admin;
mod admin_launch;
#[cfg(feature = "agents")]
mod agent_tab_view;
#[cfg(feature = "agents")]
mod agents_backend;
#[cfg(feature = "agents")]
mod agents_bridge;
#[cfg(feature = "agents")]
mod agents_card;
#[cfg(feature = "agents")]
mod agents_card_text;
#[cfg(feature = "agents")]
mod agents_config;
#[cfg(feature = "agents")]
mod agents_desk;
#[cfg(feature = "agents")]
mod agents_file;
#[cfg(feature = "agents")]
mod agents_profiles;
#[cfg(feature = "agents")]
mod agents_review;
#[cfg(feature = "agents")]
mod agents_ui;
mod app_settings;
mod assets;
mod auth_card;
mod auto_reconnect;
mod backends;
mod cert_replace;
mod cli;
mod close_sheet;
mod cmd_history;
mod cold;
mod commander;
mod conn_details;
mod connect;
mod credentials_view;
mod downloads;
mod drag_out;
mod edit_copy;
mod edition;
mod env_tint;
mod file_conn;
mod file_list;
mod files_auto;
mod files_menu;
mod files_panel;
mod grants;
mod handover;
mod held_key;
mod help_view;
mod host_index;
#[cfg(test)]
mod host_index_reference;
mod host_key_rule;
mod interface_size;
mod keybinds;
mod keys;
mod keys_view;
mod lang;
mod line_times;
mod list_picker;
mod moba_passwords;
mod monitor;
mod multi_input;
#[cfg(test)]
mod multi_input_tests;
mod nettools_capture;
mod nettools_scan;
mod nettools_serve;
mod nettools_speed;
mod nettools_view;
mod offline;
mod one_time_codes;
mod open_split;
mod openssh_changed;
mod own_icons;
mod own_x;
mod page_scroll;
mod palette;
mod password_change;
mod paste_guard;
mod place;
mod platform;
mod preview_view;
mod rdp_files;
mod rdp_shares;
mod rdp_view;
mod reconnect;
mod remote_desktop;
mod remote_view;
mod reveal;
mod run_on;
mod run_on_view;
mod secret_copy;
mod secure_input;
mod select_text;
mod self_check;
mod servers_ftp;
mod servers_page;
mod servers_parts;
mod servers_speed;
mod servers_ssh;
mod servers_stand;
mod servers_syslog;
mod servers_telnet;
mod session_editor;
mod session_forwards;
mod session_icons;
mod session_log;
mod session_tree;
mod setting_help;
mod share_bar;
mod share_history;
mod share_lock;
mod share_page;
mod share_screen;
mod shell_idle;
mod shells;
mod snippet_sheet;
mod speed_rows;
mod splits;
mod ssh_inside;
mod ssh_tab;
mod strip_fit;
mod strip_trust;
mod sync_disk;
mod tab_fit;
mod tab_look;
mod tab_menu;
mod tab_overflow;
mod teams_config;
mod teams_disk;
mod teams_gate;
mod telnet_via;
mod term_fonts;
mod term_picture;
mod terminal_view;
mod text_input;
mod theme;
mod transfers_pane;
mod tunnels_view;
mod updates;
mod vault_io;
mod vnc_console;
mod vnc_view;
mod web_session;
mod web_tab;
mod who;
mod window_geometry;
mod workspace;

use gpui::{
    App, Bounds, Menu, MenuItem, SystemMenuType, TitlebarOptions, WindowBounds, WindowOptions,
    actions, point, prelude::*, px, size,
};
use myxterm_l10n::tr;
use workspace::Workspace;

actions!(
    myxterm,
    [
        Quit,
        NewTab,
        AboutEdition,
        HideApp,
        HideOthers,
        ShowAll,
        CloseTab,
        NextTab,
        PrevTab,
        OpenAbout,
        /// The built-in help pages (APP-108).
        OpenHelp,
        OpenMyData,
        ShowNotices,
        TypeClipboard,
        OwnHighlighting,
        ShowShortcuts,
        ChangeShortcuts,
        QuickConnect,
        Copy,
        Paste,
        ClearScrollback,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        Minimize,
        ToggleFullScreen,
        ToggleSidebar,
        ToggleSshConfigHosts,
        FoldLocal,
        FoldFavorites,
        FoldSshConfig,
        WidenSidebar,
        NarrowSidebar,
        WidenFiles,
        NarrowFiles,
        TallerTransfers,
        ShorterTransfers,
        FoldTransfers,
        SortTopLevel,
        ToggleFiles,
        ToggleFilesAuto,
        ToggleHistoryPanel,
        ToggleMonitorPanel,
        ToggleSnippetsPanel,
        ToggleSessionDetails,
        EditInLocalEditor,
        FilesAsRoot,
        PreviewFile,
        PauseTransfers,
        ImportMobaXterm,
        ImportPutty,
        ImportSecureCrt,
        ImportXshell,
        ImportWindTerm,
        ImportCsv,
        AddMany,
        ExternalTools,
        DesktopShortcut,
        FolderMenu,
        ImportOther,
        ExportCsv,
        RecentlyDeleted,
        CheckHosts,
        ShowHosts,
        NewSession,
        EditSession,
        DuplicateSession,
        SessionActions,
        SplitRight,
        SplitDown,
        MovePaneToTab,
        SplitWithTab,
        MoveTabToNewWindow,
        MoveTabToMainWindow,
        ToggleDropTerminal,
        NextPane,
        PrevPane,
        CycleLayout,
        ResizePaneLeft,
        ResizePaneRight,
        ResizePaneUp,
        ResizePaneDown,
        EqualPaneSizes,
        ToggleMultiInput,
        MultiInputIncludePane,
        OpenSelectionSplit,
        OpenSelectionShared,
        MultiInputExcludePane,
        MultiInputNotNow,
        Find,
        OpenCredentials,
        OpenPalette,
        ShowOpenTabs,
        TabActions,
        RenameTab,
        ToggleTitleLock,
        MoveTabLeft,
        MoveTabRight,
        OpenTunnels,
        SendBreak,
        SendSavedPassword,
        DismissPaneNotes,
        StartXQuartz,
        OpenNetTools,
        OpenSshKeys,
        RunOnHosts,
        OpenCommander,
        OpenFilesOnly,
        DuplicateTab,
        DuplicateTabNewSignIn,
        TmuxSessions,
        TmuxZoom,
        TmuxEndWindow,
        PasteHistory,
        ComposeText,
        SerialLines,
        HostContainers,
        KubePods,
        TailnetDevices,
        VirtualMachines,
        ConnectionDetails,
        TerminalColours,
        FocusNextControl,
        FocusPrevControl,
        FocusWebControls,
        ThemeSystem,
        ThemeDark,
        ThemeGraphite,
        ThemeLight,
        ThemeHighContrast,
        ToggleCommandBar,
        ToggleCommandBarLabels,
        ShowCommandBar,
        ReconnectDropped,
        ReconnectAllDropped,
        ToggleLogging,
        SaveOutput,
        SaveOutputHtml,
        SaveScreen,
        SaveOutputAnsi,
        SaveSelection,
        OpenSettings,
        FocusSessionFilter,
        NewFolder,
        TreeUndo,
        TreeSelectAll,
        TreeCut,
        TreePaste,
        OpenUpdates,
        CheckForUpdates,
        PrevPrompt,
        NextPrompt,
        CopyLastOutput,
        ToggleLineTimes,
        ToggleWatchOnly,
        CopyMode,
        PickText,
        ToggleLongLines,
        ScrollLeft,
        ScrollRight,
        CopyWithTimes,
        SuggestCommand,
        ToggleQuietWatch,
        CommandHistory,
        FocusLinks,
        ShowPaneIdentity,
        SaveWorkspace,
        SaveTemplate,
        OpenWorkspaces,
        ConnectColdTabs,
        // MCP-001: withdraws every card and cancels every agent command (builds with the `agents` feature).
        StopAllAgents,
        // MCP-001: the AI agents page (builds with the `agents` feature).
        OpenAgentsPage
    ]
);

// Select tab N (1–8; 9 = last), like Terminal.app and browsers.
actions!(
    myxterm,
    [
        SelectTab1, SelectTab2, SelectTab3, SelectTab4, SelectTab5, SelectTab6, SelectTab7,
        SelectTab8, SelectTab9
    ]
);

/// Every app shortcut, with the user's changes. The table and what is fixed: `keybinds`.
fn bindings(cx: &mut App) {
    cx.bind_keys(keybinds::bindings_of(
        &keybinds::current(),
        platform::IS_MAC,
    ));
}

/// The shortcuts of this platform as they are without changes.
#[cfg(test)]
fn key_bindings() -> Vec<gpui::KeyBinding> {
    key_bindings_for(platform::IS_MAC)
}

/// The same for macOS (`mac`) or for Windows/Linux, so the tests check both on any host.
#[cfg(test)]
fn key_bindings_for(mac: bool) -> Vec<gpui::KeyBinding> {
    keybinds::bindings_of(&Default::default(), mac)
}

/// The window's key-context flag while the tab it shows is split.
pub(crate) const SPLIT_TAB: &str = "split_tab"; // l10n: not-ui key context or log text

fn menus(cx: &mut App) {
    // The macOS menu bar is generated from the same command table as the command bar, the in-window menus and the
    // palette (DES-006 F: one table, so they can never disagree).
    let checked = cx
        .try_global::<MenuChecks>()
        .map(|c| c.0.clone())
        .unwrap_or_default();
    let mut menus = vec![Menu::new("MyXterm").items(app_menu(edition::STORE))];
    for name in palette::MENUS {
        menus.push(Menu::new(palette::menu_title(name)).items(menu_items(name, &checked)));
    }
    menus.push(Menu::new(tr!("Window")).items(window_menu()));
    cx.set_menus(menus);
}

/// The menu with the app's name.
pub(crate) fn app_menu(store: bool) -> Vec<MenuItem> {
    let updates = (!store).then(|| MenuItem::action(tr!("Check for Updates…"), CheckForUpdates));
    [
        Some(MenuItem::action(
            tr!(ctx = "app menu", "About MyXterm"),
            OpenAbout,
        )),
        updates,
        Some(MenuItem::separator()),
        // macOS convention: Settings… (⌘,) lives in the app menu, too (it stays in Tools for the other OSes' menus).
        Some(MenuItem::action(
            tr!(ctx = "app menu", "Settings…"),
            OpenSettings,
        )),
        Some(MenuItem::separator()),
        Some(MenuItem::os_submenu(
            tr!("Services"),
            SystemMenuType::Services,
        )),
        Some(MenuItem::separator()),
        Some(MenuItem::action(
            tr!(ctx = "app menu", "Hide MyXterm"),
            HideApp,
        )),
        Some(MenuItem::action(
            tr!(ctx = "app menu", "Hide Others"),
            HideOthers,
        )),
        Some(MenuItem::action(tr!(ctx = "app menu", "Show All"), ShowAll)),
        Some(MenuItem::separator()),
        Some(MenuItem::action(tr!("Quit MyXterm"), Quit)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The commands that are on in the window in front: they carry a check in the macOS menu bar, as they do in the menu
/// drawn in the window (MENU_GROUPS_R1 S5).
pub(crate) struct MenuChecks(pub(crate) Vec<&'static str>);
impl gpui::Global for MenuChecks {}

/// Sets the menu bar again when what is checked changed, and only then.
pub(crate) fn set_menu_checks(on: Vec<&'static str>, cx: &mut App) {
    if cx.try_global::<MenuChecks>().is_some_and(|c| c.0 == on) {
        return;
    }
    cx.set_global(MenuChecks(on));
    menus(cx);
}

/// One menu of the macOS menu bar, in the same groups as the menu drawn in the window.
fn menu_items(name: &str, on: &[&str]) -> Vec<MenuItem> {
    let row = |label: &'static str, c: &palette::Cmd| MenuItem::Action {
        name: label.into(),
        action: (c.action)(),
        os_action: None,
        checked: on.contains(&c.id),
        disabled: false,
    };
    let mut rows = palette::menu_rows(name);
    // These two are in the app menu on macOS.
    rows.retain(|c| !["a-about", "a-check-updates"].contains(&c.id));
    let lines = palette::group_lines(&rows);
    (rows.iter().zip(lines))
        .flat_map(|(c, line)| {
            let item = if c.side.is_some() {
                let side = palette::side_rows(name).into_iter();
                let side = side.map(|c| row(c.side.unwrap_or(c.label), &c));
                MenuItem::submenu(Menu::new(palette::side_title(name)).items(side))
            } else {
                row(c.label, c)
            };
            line.then(MenuItem::separator).into_iter().chain([item])
        })
        .collect()
}

/// The macOS Window menu: Minimize, then the tab order (S5.02: Move tab left/right were in the palette, the tab menu
/// and on ⌘⇧←/→ only, because Edit is at its 12-row cap; the Window menu is where macOS apps keep tab commands).
fn window_menu() -> Vec<MenuItem> {
    vec![
        MenuItem::action(tr!("Minimize"), Minimize),
        MenuItem::separator(),
        MenuItem::action(tr!("Move Tab Left"), MoveTabLeft),
        MenuItem::action(tr!("Move Tab Right"), MoveTabRight),
    ]
}

/// Where the main window opens: `MYXTERM_WINDOW` (layout checks, centred), else where it was when the app last ran
/// (issue #212), checked against the displays connected now, else centred at a size that fits the primary display
/// with its title bar on screen (issue #221). See `window_geometry`.
fn initial_window(cx: &App) -> (WindowBounds, Option<gpui::DisplayId>) {
    use window_geometry as wg;
    let requested = parse_window_size(std::env::var("MYXTERM_WINDOW").ok().as_deref());
    let displays = cx.displays();
    let primary_id = cx.primary_display().map(|d| d.id());
    let screens: Vec<wg::Screen> = displays
        .iter()
        .map(|d| {
            let v = d.visible_bounds();
            wg::Screen {
                id: d.uuid().ok().map(|u| u.to_string()),
                visible: wg::Rect {
                    x: v.origin.x.as_f32(),
                    y: v.origin.y.as_f32(),
                    w: v.size.width.as_f32(),
                    h: v.size.height.as_f32(),
                },
            }
        })
        .collect();
    let primary = displays.iter().position(|d| Some(d.id()) == primary_id);
    let saved = if requested.is_some() {
        None
    } else {
        wg::load()
    };
    let p = wg::place(
        saved.as_ref(),
        requested,
        &screens,
        primary,
        wg::Chrome::platform(),
    );
    // Issue #347: never below the minimum at the current interface size (a window saved at 100 % and opened at 200 %).
    let p = wg::at_least(
        p,
        wg::min_size(myxterm_ui_scale::current(cx)),
        &screens,
        wg::Chrome::platform(),
    );
    let b = Bounds::new(
        point(px(p.bounds.x), px(p.bounds.y)),
        size(px(p.bounds.w), px(p.bounds.h)),
    );
    // X11: maximized / full screen is asked for once the window is mapped (see `window_geometry::open_mode`).
    let (mode, later) = wg::open_mode(p.mode, cx.compositor_name() == "X11");
    wg::defer(later);
    let bounds = match mode {
        wg::Mode::Normal => WindowBounds::Windowed(b),
        wg::Mode::Maximized => WindowBounds::Maximized(b),
        wg::Mode::Fullscreen => WindowBounds::Fullscreen(b),
    };
    (bounds, p.screen.map(|i| displays[i].id()))
}

/// `MYXTERM_WINDOW=WIDTHxHEIGHT` in logical px (used to check narrow-window layouts); anything unparsable or below the
/// minimum window size is ignored.
fn parse_window_size(v: Option<&str>) -> Option<(f32, f32)> {
    let (w, h) = v?.trim().split_once(['x', 'X'])?;
    let (w, h) = (w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?);
    (w.is_finite()
        && h.is_finite()
        && (480.0..=10_000.0).contains(&w)
        && (300.0..=10_000.0).contains(&h))
    .then_some((w, h))
}

/// Process start, for `MYXTERM_TRACE_STARTUP=1` (prints time to the first Workspace render on stderr).
pub static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// The update notice of this start ("Updated to …", a rollback, a failed swap), handed to the window.
pub static EARLY_NOTICE: std::sync::Mutex<Option<myxterm_update::boot::Notice>> =
    std::sync::Mutex::new(None);

/// The report of the last run, if that run ended with a panic on its main thread: handed to the window, which
/// says so once (no network, nothing sent; see `myxterm_paths::crash`).
pub static CRASH_NOTICE: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// What a restore prepared in Settings > Backups came to at this start, handed to the window (APP-104).
pub static RESTORED: std::sync::Mutex<myxterm_backup::Start> =
    std::sync::Mutex::new(myxterm_backup::Start::Nothing);

/// How long a start with a prepared restore waits for the MyXterm before it to end ("Restart now").
const RESTART_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Applies a prepared restore, if this is the only MyXterm on the profile, and marks the profile as in use until this
/// process ends. `data`: `None` in demo mode. Nothing on read-only media.
fn restore_backup(data: Option<&std::path::Path>) {
    static HELD: std::sync::OnceLock<Option<myxterm_backup::InUse>> = std::sync::OnceLock::new();
    let Some(data) = data.filter(|_| myxterm_sessions::data_writable().is_ok()) else {
        return;
    };
    let history = myxterm_backup::History::new(data, about::version());
    let (held, start) = history.start(file_list::now_secs(), RESTART_WAIT);
    let _ = HELD.set(held);
    if let Ok(mut r) = RESTORED.lock() {
        *r = start;
    }
}

/// Crash reports stay on this computer (`<logs>/crash-reports`). Takes the last run's note first, then installs the
/// panic hook for this run.
fn crash_reports() {
    let Some(dir) = myxterm_paths::crash::dir() else {
        return;
    };
    if let Ok(mut n) = CRASH_NOTICE.lock() {
        *n = myxterm_paths::crash::take_pending(&dir);
    }
    myxterm_paths::crash::install(
        dir,
        myxterm_paths::crash::Build {
            app: about::NAME,
            version: about::version().to_string(),
            commit: about::commit().to_string(),
        },
    );
}

fn main() {
    // Before any library is loaded at run time: not from the folder this was started in.
    if let Err(e) = myxterm_elevation::launch::harden_app_dll_search() {
        eprintln!("myxterm: library folders: {e}"); // l10n: not-ui stderr
    }
    // The system-OpenSSH engine's askpass helper (VAULT-101): ssh runs `myxterm "<prompt>"` with MYXTERM_ASKPASS_*
    // set. It asks the pane over its private socket, or reads ssh's own terminal; no window, no store, no logging.
    #[cfg(all(unix, not(feature = "mac-app-store")))]
    if let Some(code) = myxterm_vault::askpass::helper_main() {
        std::process::exit(code);
    }
    // The system-OpenSSH engine's ProxyCommand helper (SSH-010): `myxterm --proxy-connect <socks5|http> <proxy-host>
    // <proxy-port> <host> <port>` relays stdio through the proxy. No window, no session store, no secrets.
    #[cfg(not(feature = "mac-app-store"))]
    if std::env::args().nth(1).as_deref() == Some("--proxy-connect") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(myxterm_ssh::proxy::stdio_main(&args));
    }
    // ... and its ProxyCommand runner: `myxterm --proxy-exec <hex argv> <host> <port>` starts the decoded argv with
    // no shell (SSH_PROXIES_R1 B5).
    #[cfg(not(feature = "mac-app-store"))]
    if std::env::args().nth(1).as_deref() == Some("--proxy-exec") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(myxterm_ssh::proxy::exec_main(&args));
    }
    // The stdio bridge for AI agents (MCP-001): `myxterm mcp --client <id>`. Before any window, logging or update
    // code, so stdout carries protocol messages only.
    #[cfg(feature = "agents")]
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(agents_bridge::main(&args));
    }
    STARTED.get_or_init(std::time::Instant::now);
    // Before any session or thread: lift the inherited open-file limit (macOS apps from Finder get 256, BUG-045).
    platform::raise_open_file_limit();
    // The askpass helper is this executable: remember which file it is, so a replaced binary is never forced on ssh.
    #[cfg(unix)]
    ssh_tab::note_startup_exe();
    // Read a Bitwarden session key from the launch environment once into a wiped buffer (VAULT-102 F10); children
    // never inherit it (see myxterm_vault::external::CHILD_ENV_BLANK).
    myxterm_vault::external::capture_launch_session();
    // Prints and exits before any window or GPU work: CI's launch smoke check (the binary loads and links) on every OS.
    if std::env::args().nth(1).as_deref() == Some("--version") {
        platform::attach_console();
        println!("{} {} ({})", about::NAME, about::version(), about::commit());
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("--help") {
        platform::attach_console();
        print!("{}", cli::HELP);
        return;
    }
    // Where this copy keeps its files (APP-101): CI checks the portable zip and tarball with it on every OS.
    if std::env::args().nth(1).as_deref() == Some("--paths") {
        platform::attach_console();
        let l = myxterm_paths::layout();
        let show =
            |p: Option<&std::path::Path>| p.map_or_else(|| "-".into(), |p| p.display().to_string());
        println!(
            "mode: {}",
            if l.is_portable() {
                "portable"
            } else {
                "installed"
            }
        );
        if let Some(why) = l.read_only() {
            println!("read-only: {why}");
        }
        // macOS (BUG-071): why a copy its user may expect to be portable is not.
        if let Some(note) = l.portable_note() {
            println!("note: {note}");
        }
        println!("package: {}", l.package().unwrap_or("-"));
        println!("store: {}", if l.is_store_build() { "yes" } else { "no" });
        println!(
            "exe: {}",
            std::env::current_exe().map_or_else(|_| "-".into(), |p| p.display().to_string())
        );
        println!("config: {}", show(l.config_dir()));
        println!("logs: {}", show(l.logs_dir()));
        println!("cache: {}", show(l.cache_dir()));
        println!(
            "known_hosts: {}",
            l.known_hosts().map_or_else(
                || show(myxterm_ssh::default_known_hosts().as_deref()),
                |p| p.display().to_string()
            )
        );
        return;
    }
    // Launch diagnostic (ADR-0012): helper paths, data folders, Credential Manager; the MSIX job runs it in the package.
    if std::env::args().nth(1).as_deref() == Some("--self-check") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(self_check::main(&args));
    }
    // The Windows update helpers (UPD-002): a checked copy of an executable, run after the app exited. No window.
    // Windows only, and each checks that its job lies inside this install's updates folder.
    #[cfg(windows)]
    {
        let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
        if args.len() == 3 && args[1] == "--apply-update" {
            std::process::exit(updates::helper_main(std::path::Path::new(&args[2])));
        }
        if args.len() == 6 && args[1] == "--install-msi" {
            std::process::exit(updates::msi_helper_main(&args[2..]));
        }
    }
    // "Restart now" of the App Store edition: this copy started before the old one ended.
    #[cfg(all(feature = "mac-app-store", target_os = "macos"))]
    if let Some(data) = myxterm_sessions::data_dir() {
        myxterm_mac_sandbox::restart::wait_for_the_old_one(&data);
    }
    // Discussion #464: names for a MyXterm that is running go there, before anything that counts as a start of the app.
    // Arguments that aren't Unicode name no saved session.
    let asked = cli::parse(
        std::env::args_os()
            .skip(1)
            .filter_map(|a| a.into_string().ok()),
    );
    platform::leave_start_folder();
    let data = myxterm_sessions::data_dir().filter(|_| std::env::var_os("MYXTERM_DEMO").is_none());
    let role = match handover::start(&asked, data.as_deref()) {
        handover::Start::Exit(code) => std::process::exit(code),
        handover::Start::Window(role) => role,
    };
    // While the screen is shared there is one MyXterm: this one would lie outside of what keeps guests away (SRV-102).
    if share_screen::shared_elsewhere() {
        platform::attach_console();
        eprintln!("myxterm: another MyXterm shares this screen. End that first."); // l10n: not-ui command line output
        std::process::exit(handover::EXIT_REFUSED);
    }
    cli::keep(asked);
    // From here on this is the app itself (not one of its helpers): panics leave a local report.
    crash_reports();
    // The Mac App Store edition: the folders the user gave it, before anything reads one.
    #[cfg(all(feature = "mac-app-store", target_os = "macos"))]
    grants::open_at_start();
    // Before the session store is read: finish or undo an interrupted update swap, count the new version's starts,
    // roll back after two failed ones (file reads only, no network).
    match updates::early_start() {
        updates::Early::Exit => return,
        updates::Early::Continue(notice) => {
            if let Ok(mut n) = EARLY_NOTICE.lock() {
                *n = notice;
            }
        }
    }
    handover::begin(role, data.as_deref());
    // Before anything reads a settings file.
    restore_backup(data.as_deref());
    // Interface size (issue #347): the platform GPUI runs on is wrapped so the whole interface is drawn at the user's
    // factor; read before the first window. At 100 % the wrapper changes nothing.
    // The UI language (APP-111): once, before the first frame, in the GUI path only. Tests and every helper and CLI path
    // above stay English (review M11).
    lang::install_at_start();
    // Built-in servers: a far host whose tunnel ends at one of them is no program on this computer.
    myxterm_ssh::ask_before_arrivals(servers_stand::tunnel_comes);
    let factor = interface_size::startup_factor(app_settings::saved_ui_scale());
    let platform = myxterm_ui_scale::ScaledPlatform::new(
        gpui_platform::current_platform(false),
        factor.clone(),
    );
    gpui::Application::with_platform(std::rc::Rc::new(platform))
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            cx.set_global(factor);
            // Bundled mono font before the first frame measures any text. A failure only means the per-OS fallback.
            if let Err(e) = cx.text_system().add_fonts(assets::fonts()) {
                eprintln!("myxterm: couldn't load the bundled font, using the system mono: {e}"); // l10n: not-ui log text
            }
            // Issue #391: font files from the `fonts` folder of the data folder (one stat when it doesn't exist),
            // each on its own so one bad file costs only itself.
            if let Some(dir) = assets::user_fonts_dir() {
                let (files, skipped) = assets::read_user_fonts(&dir);
                let mut loaded = 0;
                for (name, bytes) in files {
                    match cx
                        .text_system()
                        .add_fonts(vec![std::borrow::Cow::Owned(bytes)])
                    {
                        Ok(()) => loaded += 1,
                        Err(e) => eprintln!("myxterm: font {name} not loaded: {e}"), // l10n: not-ui log text
                    }
                }
                for s in skipped {
                    eprintln!("myxterm: font left out: {s}"); // l10n: not-ui log text
                }
                assets::USER_FONTS_LOADED.store(loaded, std::sync::atomic::Ordering::Relaxed);
            }
            // Said by the first window: a file that can't be used isn't quietly ignored.
            keybinds::set_notice(keybinds::load());
            keybinds::bind(cx);
            reveal::watch_keys(cx);
            held_key::watch_keys(cx);
            share_lock::watch_keys(cx);
            menus(cx);
            // The app menu's, on macOS only; without a window in front, too.
            cx.on_action(|_: &HideApp, cx| cx.hide());
            cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
            cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
            // Quit that no workspace element handled (its window's focus isn't drawn) still asks first (#342 M-2).
            cx.on_action(|_: &Quit, cx| workspace::quit_guarded(cx));
            // One main window: closing it (after the live-session guard) quits, on every OS.
            cx.on_window_closed(|cx, _| {
                let open = cx.windows();
                share_lock::window_gone(&open, cx);
                if open.is_empty() {
                    cx.quit();
                }
            })
            .detach();
            if app_settings::saved_alert_notify() {
                workspace::pane_alerts::name_the_app(cx);
            }
            let (bounds, display_id) = initial_window(cx);
            let options = WindowOptions {
                window_bounds: Some(bounds),
                display_id,
                titlebar: Some(TitlebarOptions {
                    // Issue #360 M6: "Administrator: MyXterm" when MyXterm itself runs elevated.
                    title: Some(
                        admin::window_title("MyXterm", myxterm_elevation::app_elevated()).into(),
                    ),
                    // macOS: content under a transparent title bar, traffic lights in the command bar row. Windows
                    // and Linux keep the OS title bar (DES-006 B1: a hidden one has no caption buttons and no
                    // drag region unless the app draws them).
                    appears_transparent: platform::IS_MAC,
                    traffic_light_position: Some(interface_size::traffic_lights(
                        myxterm_ui_scale::current(cx),
                    )),
                }),
                // Linux: ask for server-side decorations; compositors without them (GNOME Wayland) fall back to
                // client-side, and the top row then draws the window controls itself.
                window_decorations: (!platform::IS_MAC).then_some(gpui::WindowDecorations::Server),
                // Layout px: the platform wrapper multiplies the minimum by the interface size.
                window_min_size: Some(size(
                    px(window_geometry::MIN_SIZE.0),
                    px(window_geometry::MIN_SIZE.1),
                )),
                // Linux: Wayland app_id and X11 WM_CLASS. Must equal the installed desktop file's name
                // (packaging/linux/org.myxterm.MyXterm.desktop) so docks and task switchers group the window under it.
                app_id: Some(about::APP_ID.into()),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            })
            .expect("open the main window");
            // In the background: the window doesn't wait for the pictures.
            own_icons::load(cx).detach();
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    /// W8: the system menu bar has the groups of the menus in the window, with no line first, last or doubled.
    #[test]
    fn the_system_menu_bar_has_the_same_groups() {
        use gpui::MenuItem;
        for name in super::palette::MENUS {
            let items = super::menu_items(name, &[]);
            let line: Vec<bool> = (items.iter())
                .map(|i| matches!(i, MenuItem::Separator))
                .collect();
            assert!(!line[0] && !line[line.len() - 1], "{name}");
            assert!(line.windows(2).all(|w| !(w[0] && w[1])), "{name}");
            let rows = line.iter().filter(|l| !**l).count();
            assert!(rows <= 6 || line.contains(&true), "{name}");
        }
        let session = super::menu_items(super::palette::MENUS[0], &[]);
        let lines = (session.iter()).filter(|i| matches!(i, MenuItem::Separator));
        assert_eq!(lines.count(), 4, "new, edit, import, reconnect, close");
    }

    /// `KeyBinding::new` panics on an unparsable keystroke, which would crash the app at launch.
    #[test]
    fn tab_rename_and_move_have_their_platform_keys() {
        use gpui::Keystroke;
        let b = super::key_bindings();
        let hits = |action: &str, typed: &'static str| {
            let ks = Keystroke::parse(typed).unwrap();
            b.iter().any(|kb| {
                kb.action().name().ends_with(action)
                    && kb.match_keystrokes(std::slice::from_ref(&ks)) == Some(false)
            })
        };
        let (rename, left, right) = if super::platform::IS_MAC {
            ("cmd-shift-r", "cmd-shift-left", "cmd-shift-right")
        } else {
            ("ctrl-shift-f2", "ctrl-alt-pageup", "ctrl-alt-pagedown")
        };
        assert!(hits("RenameTab", rename));
        assert!(hits("MoveTabLeft", left));
        assert!(hits("MoveTabRight", right));
        // Plain ⌘R / Ctrl+R stays free (Files refresh, the shell's reverse search).
        assert!(!hits(
            "RenameTab",
            if super::platform::IS_MAC {
                "cmd-r"
            } else {
                "ctrl-r"
            }
        ));
    }

    /// S14.02: inside a terminal no app shortcut takes Shift+F10 (or a bare F-key); on a tab or in the tree it opens
    /// the menu. Fails while the binding has no context.
    #[test]
    fn shift_f10_belongs_to_the_terminal() {
        use gpui::{KeyContext, Keystroke};
        let ctx = |names: &[&str]| -> Vec<KeyContext> {
            names
                .iter()
                .map(|n| KeyContext::parse(n).unwrap())
                .collect()
        };
        let in_terminal = ctx(&["Workspace", "Terminal"]);
        let on_tab = ctx(&["Workspace"]);
        fn taken(typed: &'static str, at: &[KeyContext]) -> bool {
            let ks = Keystroke::parse(typed).unwrap();
            super::key_bindings().iter().any(|kb| {
                kb.match_keystrokes(std::slice::from_ref(&ks)) == Some(false)
                    && kb.predicate().is_none_or(|p| p.eval(at))
            })
        }
        assert!(!taken("shift-f10", &in_terminal));
        assert!(taken("shift-f10", &on_tab));
        // F1–F12 belong to the terminal on both platforms, except F11 off macOS: the platform's full-screen key there
        // (issue #337), as in Windows Terminal, GNOME Terminal and MobaXterm.
        for mac in [true, false] {
            let b = super::key_bindings_for(mac);
            let taken_by = |typed: &'static str| {
                let ks = Keystroke::parse(typed).unwrap();
                b.iter()
                    .find(|kb| {
                        kb.match_keystrokes(std::slice::from_ref(&ks)) == Some(false)
                            && kb.predicate().is_none_or(|p| p.eval(&in_terminal))
                    })
                    .map(|kb| kb.action().name().rsplit("::").next().unwrap_or_default())
            };
            for f in [
                "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
            ] {
                match (mac, f) {
                    (false, "f11") => {
                        assert_eq!(taken_by(f), Some("ToggleFullScreen"), "f11 off macOS")
                    }
                    _ => assert_eq!(taken_by(f), None, "{f} (mac: {mac})"),
                }
            }
        }
    }

    /// Issue #175: Shift+PgUp / Shift+PgDn page the terminal's scrollback (or reach the program on the alternate
    /// screen), so no app shortcut may take them in a terminal on either platform; the prompt jumps and tab switches
    /// keep their Ctrl chords. Shift+Home / Shift+End stay unbound too (shells such as PSReadLine select with them).
    #[test]
    fn shift_page_keys_belong_to_the_terminal() {
        use gpui::{KeyContext, Keystroke};
        let in_terminal: Vec<KeyContext> = ["Workspace", "Terminal"]
            .iter()
            .map(|n| KeyContext::parse(n).unwrap())
            .collect();
        for mac in [true, false] {
            let b = super::key_bindings_for(mac);
            for typed in ["shift-pageup", "shift-pagedown", "shift-home", "shift-end"] {
                let ks = Keystroke::parse(typed).unwrap();
                let taken = b.iter().find(|kb| {
                    kb.match_keystrokes(std::slice::from_ref(&ks)) == Some(false)
                        && kb.predicate().is_none_or(|p| p.eval(&in_terminal))
                });
                assert!(
                    taken.is_none(),
                    "{typed} is bound to {:?} (mac: {mac})",
                    taken.map(|kb| kb.action().name())
                );
            }
            if !mac {
                let ks = Keystroke::parse("ctrl-shift-pageup").unwrap();
                assert!(b.iter().any(|kb| kb.action().name().ends_with("PrevPrompt")
                    && kb.match_keystrokes(std::slice::from_ref(&ks)) == Some(false)));
            }
        }
    }

    /// RC1 S5.02: in a text field ⌘⇧← / ⌘⇧→ (Ctrl+Shift+←/→ off macOS) select to the line's ends and move no tab;
    /// outside a field the macOS chord still moves the tab. Fails while fields have no binding for the chord.
    #[test]
    fn in_a_text_field_cmd_shift_arrows_select_and_move_no_tab() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let mut keymap = Keymap::new(super::key_bindings());
        keymap.add_bindings(super::text_input::key_bindings());
        let stack = |names: &[&str]| -> Vec<KeyContext> {
            names
                .iter()
                .map(|n| KeyContext::parse(n).unwrap())
                .collect()
        };
        let winner = |typed: &'static str, at: &[KeyContext]| -> Option<String> {
            let ks = Keystroke::parse(typed).unwrap();
            keymap
                .bindings_for_input(&[ks], at)
                .0
                .first()
                .map(|b| b.action().name().to_string())
        };
        let (left, right) = if super::platform::IS_MAC {
            ("cmd-shift-left", "cmd-shift-right")
        } else {
            ("ctrl-shift-left", "ctrl-shift-right")
        };
        let field = stack(&["Workspace", "TextInput"]);
        for (typed, want) in [
            (left, "SelectToStart"),
            (right, "SelectToEnd"),
            ("shift-home", "SelectToStart"),
            ("shift-end", "SelectToEnd"),
        ] {
            let got = winner(typed, &field);
            assert!(
                got.as_deref().is_some_and(|n| n.ends_with(want)),
                "{typed} in a field: {got:?}"
            );
        }
        // A secret field (a password being typed) behaves like a text field for the app's chords: no tab moves, and
        // Tab / Shift+Tab stay with the form around it instead of the workspace's control cycle (BUG-074).
        for field in [
            stack(&["Workspace", "SecureInput"]),
            stack(&["Workspace", "TextInput"]),
        ] {
            for typed in [left, right, "tab", "shift-tab"] {
                let got = winner(typed, &field);
                assert!(
                    !got.as_deref().is_some_and(|n| n.contains("MoveTab")
                        || n.contains("FocusNextControl")
                        || n.contains("FocusPrevControl")),
                    "{typed} in a field: {got:?}"
                );
            }
        }
        let on_tab = stack(&["Workspace"]);
        assert!(winner("tab", &on_tab).is_some_and(|n| n.ends_with("FocusNextControl")));
        assert!(winner("shift-tab", &on_tab).is_some_and(|n| n.ends_with("FocusPrevControl")));
        if super::platform::IS_MAC {
            let on_tab = stack(&["Workspace"]);
            assert!(winner(left, &on_tab).is_some_and(|n| n.ends_with("MoveTabLeft")));
            assert!(winner(right, &on_tab).is_some_and(|n| n.ends_with("MoveTabRight")));
        }
    }

    /// Issue #332: off macOS, Shift+Insert / Ctrl+Insert / Shift+Delete paste, copy and cut in a text field (left-handed
    /// users and CUA habits); before, only the terminal's Paste and Copy matched them, which a field doesn't handle.
    /// In a terminal they stay the terminal's. On macOS fields keep ⌘V / ⌘C / ⌘X only.
    #[test]
    fn insert_and_delete_clipboard_keys_work_in_text_fields_off_mac() {
        use gpui::{KeyContext, Keymap, Keystroke};
        let mut keymap = Keymap::new(super::key_bindings());
        keymap.add_bindings(super::text_input::key_bindings());
        let stack = |names: &[&str]| -> Vec<KeyContext> {
            names
                .iter()
                .map(|n| KeyContext::parse(n).unwrap())
                .collect()
        };
        let winner = |typed: &'static str, at: &[KeyContext]| -> Option<String> {
            let ks = Keystroke::parse(typed).unwrap();
            keymap
                .bindings_for_input(&[ks], at)
                .0
                .first()
                .map(|b| b.action().name().to_string())
        };
        let field = stack(&["Workspace", "TextInput"]);
        let terminal = stack(&["Workspace", "Terminal"]);
        for (typed, want) in [
            ("shift-insert", "Paste"),
            ("ctrl-insert", "Copy"),
            ("shift-delete", "Cut"),
        ] {
            let got = winner(typed, &field);
            if super::platform::IS_MAC {
                assert!(
                    !got.as_deref()
                        .is_some_and(|n| n.starts_with("text_input::")),
                    "{typed} in a field on macOS: {got:?}"
                );
            } else {
                assert_eq!(
                    got.as_deref(),
                    Some(format!("text_input::{want}").as_str()),
                    "{typed} in a field"
                );
                if want != "Cut" {
                    let t = winner(typed, &terminal);
                    assert!(
                        t.as_deref()
                            .is_some_and(|n| !n.starts_with("text_input::") && n.ends_with(want)),
                        "{typed} in the terminal: {t:?}"
                    );
                }
            }
        }
    }

    /// APP-125: only the Mac App Store edition could be hidden.
    #[test]
    fn every_edition_hides_like_a_mac_app() {
        for store in [false, true] {
            let names: Vec<String> = (super::app_menu(store).iter())
                .filter_map(|m| match m {
                    gpui::MenuItem::Action { action, .. } => Some(action.name().to_string()),
                    _ => None,
                })
                .collect();
            for want in ["::HideApp", "::HideOthers", "::ShowAll", "::Quit"] {
                assert!(
                    names.iter().any(|n| n.ends_with(want)),
                    "{want} in {names:?}"
                );
            }
        }
    }

    /// S5.02: the menu bar offers Move tab left/right (fails while the Window menu holds only Minimize).
    #[test]
    fn the_window_menu_moves_tabs() {
        let names: Vec<String> = super::window_menu()
            .iter()
            .filter_map(|m| match m {
                gpui::MenuItem::Action { action, .. } => Some(action.name().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            names.iter().any(|n| n.ends_with("MoveTabLeft")),
            "{names:?}"
        );
        assert!(
            names.iter().any(|n| n.ends_with("MoveTabRight")),
            "{names:?}"
        );
    }

    /// RC4 S14.01 / S5.06: Windows and Linux report Shift+punctuation as the shifted character without Shift
    /// (Ctrl+Shift+, → `ctrl-<`), so every off-mac `shift-<punctuation>` binding needs that form next to it, with the
    /// same action and context. Fails while Settings exists only as `ctrl-shift-,`.
    #[test]
    fn off_mac_shift_punctuation_has_the_form_windows_and_linux_report() {
        let b = super::key_bindings_for(false);
        let mut checked = 0;
        for kb in &b {
            let [ks] = kb.keystrokes() else { continue };
            let ks = ks.inner();
            let mut chars = ks.key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                continue;
            };
            let Some(shifted) = super::platform::us_shifted(c) else {
                continue;
            };
            if !ks.modifiers.shift {
                continue;
            }
            checked += 1;
            let want = gpui::Modifiers {
                shift: false,
                ..ks.modifiers
            };
            let found = b.iter().any(|other| {
                matches!(other.keystrokes(), [o] if o.inner().key == shifted.to_string()
                    && o.inner().modifiers == want)
                    && other.action().name() == kb.action().name()
                    && other.predicate() == kb.predicate()
            });
            assert!(
                found,
                "{} ({}) has no `{}` form",
                ks.unparse(gpui::OperatingSystem::Linux),
                kb.action().name(),
                shifted
            );
        }
        assert!(checked >= 1, "Settings is checked");
    }

    /// The chords of S14.01, S5.02 and BUG-048 exactly as Linux (X11, logged with MYXTERM_DEBUG_KEYS on rc.4) and
    /// Windows report them reach their app action, in a terminal too, so the terminal never sees them as keys. Fails
    /// while `ctrl-<` matches nothing (the key then falls through to the shell as "<"), or while split, Move tab, BREAK
    /// and Send password need Alt+Shift (BUG-048: with grp:alt_shift_toggle that pair switches the layout instead).
    #[test]
    fn off_mac_reported_chords_reach_their_actions() {
        use gpui::{KeyContext, Keymap, Keystroke, Modifiers};
        let mut keymap = Keymap::new(super::key_bindings_for(false));
        keymap.add_bindings(super::text_input::key_bindings());
        let stack = |names: &[&str]| -> Vec<KeyContext> {
            names
                .iter()
                .map(|n| KeyContext::parse(n).unwrap())
                .collect()
        };
        let in_terminal = stack(&["Workspace", "Terminal"]);
        let on_tab = stack(&["Workspace"]);
        let ctrl = Modifiers::control();
        let ctrl_shift = Modifiers::control_shift();
        let ctrl_alt = Modifiers {
            control: true,
            alt: true,
            ..Modifiers::default()
        };
        let typed = |modifiers: Modifiers, key: &str, key_char: Option<&str>| Keystroke {
            modifiers,
            key: key.into(),
            key_char: key_char.map(Into::into),
        };
        let cases = [
            // X11 / Wayland: the shifted character, Shift dropped, key_char set.
            (typed(ctrl, "<", Some("<")), "OpenSettings"),
            // Windows: the same key; a Ctrl/Alt chord may carry no typed character.
            (typed(ctrl, "<", None), "OpenSettings"),
            // Letters and named keys: Shift stays a modifier on every platform.
            (typed(ctrl_shift, "d", None), "SplitRight"),
            (typed(ctrl_shift, "s", None), "SplitDown"),
            (typed(ctrl_alt, "pageup", None), "MoveTabLeft"),
            (typed(ctrl_alt, "pagedown", None), "MoveTabRight"),
        ];
        for (ks, want) in cases {
            for at in [&in_terminal, &on_tab] {
                let got = keymap
                    .bindings_for_input(std::slice::from_ref(&ks), at)
                    .0
                    .first()
                    .map(|b| b.action().name().to_string());
                assert!(
                    got.as_deref().is_some_and(|n| n.ends_with(want)),
                    "{ks:?} at {at:?}: {got:?}, want {want}"
                );
            }
        }
        // The prompt jump keeps Ctrl+Shift+PgUp in a terminal (TERM-010); Move tab needs Alt as well.
        let got = keymap
            .bindings_for_input(
                &[typed(Modifiers::control_shift(), "pageup", None)],
                &in_terminal,
            )
            .0
            .first()
            .map(|b| b.action().name().to_string());
        assert!(got.is_some_and(|n| n.ends_with("PrevPrompt")));
    }

    /// BUG-048 (RC4 S5.02, Ubuntu X11 with `grp:alt_shift_toggle`): where Alt+Shift switches the keyboard layout (a
    /// common XKB option for us,ru and the Windows default) the second of the two to go down sets no modifier, so no
    /// chord with both can be typed. Off macOS no app shortcut has Alt and Shift together, written as `alt-shift-…` or
    /// as the shifted character Windows and Linux report (`alt-+` is Alt+Shift+=). Every action the old Alt+Shift
    /// chords had keeps a shortcut; split resize (TERM-004) has none there and is in the palette instead. Fails while
    /// split, Move tab, BREAK, Send password or split resize need Alt+Shift.
    #[test]
    fn off_mac_no_alt_shift_chords() {
        // Nor does a tooltip name one (they send ESC and the key to the program, issue #463 review).
        for (file, src) in [
            ("terminal_view.rs", include_str!("terminal_view.rs")),
            ("pane_split.rs", include_str!("pane_split.rs")),
            ("files_panel.rs", include_str!("files_panel.rs")),
        ] {
            assert!(!src.contains(concat!("&[\"Alt\", ", "\"Shift\"")), "{file}");
        }
        let shifted: Vec<String> = "`1234567890-=[]\\;',./"
            .chars()
            .filter_map(super::platform::us_shifted)
            .map(String::from)
            .collect();
        let b = super::key_bindings_for(false);
        for kb in &b {
            for ks in kb.keystrokes() {
                let ks = ks.inner();
                let m = ks.modifiers;
                assert!(
                    !(m.alt && (m.shift || shifted.contains(&ks.key))),
                    "{} ({}) needs Alt+Shift",
                    ks.unparse(gpui::OperatingSystem::Linux),
                    kb.action().name()
                );
            }
        }
        for action in [
            "SplitRight",
            "SplitDown",
            "MoveTabLeft",
            "MoveTabRight",
            "SendBreak",
            "SendSavedPassword",
        ] {
            assert!(
                b.iter().any(|kb| kb.action().name().ends_with(action)),
                "{action} has no shortcut off macOS"
            );
        }
        // Split resize (TERM-004) has no safe chord there: ⌃⌘ arrows on macOS only, the palette and the mouse elsewhere.
        let palette: Vec<String> = super::palette::commands()
            .iter()
            .map(|c| (c.action)().name().to_string())
            .collect();
        for action in [
            "ResizePaneLeft",
            "ResizePaneRight",
            "ResizePaneUp",
            "ResizePaneDown",
        ] {
            assert!(
                !b.iter().any(|kb| kb.action().name().ends_with(action)),
                "{action} got an off-mac chord: check it against UI_SPEC §6 first"
            );
            assert!(
                palette.iter().any(|n| n.ends_with(action)),
                "{action} is not in the palette"
            );
            assert!(
                super::key_bindings_for(true)
                    .iter()
                    .any(|kb| kb.action().name().ends_with(action)),
                "{action} lost its macOS chord"
            );
        }
    }

    /// No chord is bound twice in the same context on either platform: the second binding would silently win or lose.
    /// A context-specific binding over a global one (Find / FocusSessionFilter) is an override, not a duplicate.
    #[test]
    fn no_chord_is_bound_twice() {
        for mac in [true, false] {
            let b = super::key_bindings_for(mac);
            let mut seen = std::collections::HashMap::new();
            for kb in &b {
                let chord: Vec<String> = kb
                    .keystrokes()
                    .iter()
                    .map(|k| k.inner().unparse(gpui::OperatingSystem::Linux))
                    .collect();
                let context = kb.predicate().map(|p| p.to_string());
                if let Some(other) =
                    seen.insert((chord.clone(), context.clone()), kb.action().name())
                {
                    panic!(
                        "{chord:?} in {context:?} is bound to {other} and {} (mac: {mac})",
                        kb.action().name()
                    );
                }
            }
        }
    }

    /// BUG-067 (`platform::CTRL_ALT_IS_ALTGR`): Windows reports AltGr as Ctrl+Alt, so an off-mac `ctrl-alt-<key>`
    /// binding is the same keystroke as AltGr+key. On digits and punctuation that is @ { [ ] } \ | ~ on German, French,
    /// Nordic, Swiss … layouts: such bindings are not allowed. A Ctrl+Alt letter binding is listed here on purpose:
    /// GPUI skips it wherever the focused element takes text and the layout types a character for it (a terminal,
    /// a field), so it only acts where nothing is typed. Adding one fails this test until it is reviewed.
    #[test]
    fn off_mac_ctrl_alt_bindings_leave_altgr_keys_alone() {
        const REVIEWED_LETTERS: &[&str] = &["k"]; // Clear scrollback.
        let mut b = super::key_bindings_for(false);
        b.extend(super::text_input::key_bindings());
        for kb in &b {
            for ks in kb.keystrokes() {
                let ks = ks.inner();
                let m = ks.modifiers;
                if !(m.control && m.alt) || m.shift || m.platform {
                    continue;
                }
                let mut chars = ks.key.chars();
                let (Some(c), None) = (chars.next(), chars.next()) else {
                    continue; // A named key (pageup, f5 …): no AltGr character.
                };
                assert!(
                    c.is_ascii_alphabetic() && REVIEWED_LETTERS.contains(&ks.key.as_str()),
                    "ctrl-alt-{} ({}) is an AltGr key on common layouts",
                    ks.key,
                    kb.action().name()
                );
            }
        }
    }

    /// macOS reports ⌘, with the unshifted key: its keymap is unchanged and gets no off-mac alias.
    #[test]
    fn mac_keymap_has_no_shifted_punctuation_aliases() {
        let b = super::key_bindings_for(true);
        for kb in &b {
            for ks in kb.keystrokes() {
                let key = &ks.inner().key;
                assert!(
                    !["<", "+", "_"].contains(&key.as_str()) || ks.inner().modifiers.platform,
                    "{key} ({})",
                    kb.action().name()
                );
            }
        }
        assert!(b.iter().any(|kb| {
            matches!(kb.keystrokes(), [k] if k.inner().key == "," && k.inner().modifiers.platform)
                && kb.action().name().ends_with("OpenSettings")
        }));
    }

    /// TERM-126 (review M6): the zoom chords the palette, the menus and Settings show are the ones bound: Ctrl+= /
    /// Ctrl+- / Ctrl+0 off the Mac (the old Settings text said Ctrl+Shift, which was never bound).
    #[test]
    fn zoom_labels_match_the_bound_chords_on_both_platforms() {
        for (mac, want) in [
            (true, ["⌘=", "⌘-", "⌘0"]),
            (false, ["Ctrl+=", "Ctrl+-", "Ctrl+0"]),
        ] {
            let b = super::key_bindings_for(mac);
            for (action, key) in [("ZoomIn", "="), ("ZoomOut", "-"), ("ZoomReset", "0")] {
                assert!(
                    b.iter().any(|kb| kb.action().name().ends_with(action)
                        && matches!(kb.keystrokes(), [k] if k.inner().key == key
                            && !k.inner().modifiers.shift
                            && if mac { k.inner().modifiers.platform } else { k.inner().modifiers.control })),
                    "{action} on {key}, mac={mac}"
                );
            }
            if mac == super::platform::IS_MAC {
                let cmds = super::palette::commands();
                for (id, label) in ["a-zoom-in", "a-zoom-out", "a-zoom-0"].iter().zip(want) {
                    let c = cmds.iter().find(|c| c.id == *id).expect(id);
                    assert_eq!(c.shortcut, label, "{id}");
                }
            }
        }
    }

    #[test]
    fn every_shortcut_parses_on_this_platform() {
        assert!(super::key_bindings().len() > 20);
        assert!(super::key_bindings_for(!super::platform::IS_MAC).len() > 20);
        assert!(super::text_input::key_bindings().len() > 10);
    }

    #[test]
    fn window_size_override_is_validated() {
        use super::parse_window_size as p;
        assert_eq!(p(Some("820x560")), Some((820.0, 560.0)));
        assert_eq!(p(Some(" 1280 X 800 ")), Some((1280.0, 800.0)));
        assert_eq!(p(Some("100x100")), None, "below the minimum window size");
        assert_eq!(p(Some("NaNx500")), None);
        assert_eq!(p(Some("wide")), None);
        assert_eq!(p(None), None);
    }
}
