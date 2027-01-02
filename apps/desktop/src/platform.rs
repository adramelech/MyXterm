//! Platform conventions for macOS, Windows and Linux, in one place, so no other module hard-codes a Mac-ism.
//!
//! Shortcuts: macOS uses ⌘. On Windows and Linux plain Ctrl+letter belongs to the shell inside a terminal (Ctrl+C,
//! Ctrl+W, Ctrl+K …), so app shortcuts use Ctrl+Shift like Windows Terminal and GNOME Terminal. Text fields and
//! dialogs (no shell behind them) use GPUI's `secondary` modifier: ⌘ on macOS, Ctrl elsewhere.

use myxterm_l10n::{tr, trn};
use myxterm_spawn_lock::{RunElsewhere as _, SpawnAlone as _};

pub const IS_MAC: bool = cfg!(target_os = "macos");
pub const IS_WINDOWS: bool = cfg!(target_os = "windows");

/// AltGr (BUG-067). Windows reports the AltGr key as Ctrl+Alt (left Ctrl + right Alt); GPUI's keystroke has no
/// left/right flag. GPUI's Windows backend sets `key_char` from `ToUnicode` with the whole keyboard state, so an AltGr
/// chord carries the layout's character (German AltGr+Q "@", AltGr+7 "{", Polish programmer AltGr+A "ą"), and a
/// Ctrl+Alt chord the layout has no character for carries none (US Ctrl+Alt+Q; control codes are dropped).
///
/// The rule, like Windows Terminal's: a Ctrl+Alt key-down with a printable `key_char` is text.
/// - Terminal panes ([`crate::keys::route`]) leave it to the OS text input (WM_CHAR, the same path as any typed
///   character, dead keys included) instead of sending ESC + a control byte. Without a character, Ctrl+Alt+key stays
///   the xterm chord (US Ctrl+Alt+Q: ESC ^Q). Left Ctrl + left Alt counts as AltGr too (GPUI can't tell the sides).
/// - App key bindings: GPUI marks such a key-down `prefer_character_input` and skips key bindings for it while the
///   focused element accepts text (a live terminal pane, a text field, the find bar), so AltGr text wins over any
///   `ctrl-alt-…` binding there. Outside text (a list, the session tree) the binding may still fire. Off-mac
///   `ctrl-alt-<digit or punctuation>` bindings are not allowed at all (keymap test in `main.rs`): those are the
///   AltGr keys of most European layouts.
/// - Ctrl+Shift app shortcuts carry no Alt and are unaffected.
///
/// macOS: Option is separate (Option-as-Meta) and Ctrl+Option is unchanged. Linux: AltGr arrives as the level-3
/// shift, neither Ctrl nor Alt, so its text already takes the plain-text path; Ctrl+Alt stays a chord there. The RDP
/// pane sends scancodes and doesn't use this.
pub const CTRL_ALT_IS_ALTGR: bool = IS_WINDOWS;

/// Picks the macOS or the Windows/Linux variant of a key binding.
pub const fn key(mac: &'static str, other: &'static str) -> &'static str {
    if IS_MAC { mac } else { other }
}

/// The character Shift gives on a US key, for the punctuation and digit keys that have one.
///
/// Windows and Linux report Shift+punctuation as the shifted character with Shift dropped: Ctrl+Shift+, arrives as
/// `ctrl-<`, Alt+Shift+= as `alt-+` (GPUI `keystroke_from_xkb` on X11/Wayland, `get_keystroke_key` on Windows). A
/// binding written `ctrl-shift-,` therefore never matches there and the key falls through to the terminal as text
/// (RC4 S14.01). macOS reports the unshifted key with Shift, so its bindings keep the `shift-` form. The keymap test
/// uses this table to require the reported form next to every off-mac Shift+punctuation binding.
#[cfg(test)]
pub use myxterm_keymap::us_shifted;

/// Keycap labels for a shortcut hint: `mac` on macOS, `other` on Windows/Linux.
pub const fn keys(
    mac: &'static [&'static str],
    other: &'static [&'static str],
) -> &'static [&'static str] {
    if IS_MAC { mac } else { other }
}

/// Keycap label of the `secondary` modifier (dialogs and text fields).
pub const SECONDARY: &str = if IS_MAC { "⌘" } else { "Ctrl" }; // l10n: not-ui key cap

/// Whether the desktop is Wayland, where a program doesn't learn where on the screen its windows are.
pub fn wayland() -> bool {
    !IS_MAC && !IS_WINDOWS && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

/// How the local machine is named in labels ("zsh · this Mac").
pub fn local_label() -> &'static str {
    if IS_MAC {
        tr!(ctx = "this machine", "this Mac")
    } else if IS_WINDOWS {
        tr!(ctx = "this machine", "this PC")
    } else {
        tr!(ctx = "this machine", "this computer")
    }
}

/// The platform file manager, for "use Finder for local files"-style hints.
pub fn file_manager() -> &'static str {
    if IS_MAC {
        "Finder" // l10n: not-ui the macOS file manager's name
    } else if IS_WINDOWS {
        "File Explorer" // l10n: not-ui the Windows file manager's name
    } else {
        tr!("your file manager")
    }
}

static START_FOLDER: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Remembers the folder MyXterm was started in ([`from_start`]). Windows: also leaves it for the system's own. "Open in
/// MyXterm" starts it in a folder with anybody's files, and Windows looks for programs in the current folder.
pub fn leave_start_folder() {
    if let Ok(here) = std::env::current_dir() {
        let _ = START_FOLDER.set(here);
    }
    #[cfg(windows)]
    if let Ok(system) = myxterm_elevation::shells::system_dir() {
        let _ = std::env::set_current_dir(system);
    }
}

/// `path` as it was meant on the command line: from the folder MyXterm was started in.
pub fn from_start(path: &str) -> std::path::PathBuf {
    let path = match START_FOLDER.get() {
        Some(start) => start.join(path),
        None => path.into(),
    };
    std::path::absolute(&path).unwrap_or(path)
}

/// The user's local shell: program, arguments, short display name.
/// Unix: `$SHELL` as a login shell (`-l`, like Terminal.app), so profile and PATH load.
/// Windows: PowerShell 7 (`pwsh.exe`) when installed, else Windows PowerShell, else `%COMSPEC%`.
pub fn local_shell() -> (String, Vec<String>, String) {
    #[cfg(windows)]
    {
        let on_path = |exe: &str| {
            std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(exe).is_file()))
        };
        if on_path("pwsh.exe") {
            return ("pwsh.exe".into(), vec!["-NoLogo".into()], "pwsh".into());
        }
        if on_path("powershell.exe") {
            return (
                "powershell.exe".into(),
                vec!["-NoLogo".into()],
                "powershell".into(),
            );
        }
        let cmd = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
        (cmd, Vec::new(), "cmd".into())
    }
    #[cfg(not(windows))]
    {
        let default = if IS_MAC { "/bin/zsh" } else { "/bin/bash" };
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default.into());
        let name = std::path::Path::new(&shell)
            .file_name()
            .map_or_else(|| shell.clone(), |s| s.to_string_lossy().into_owned());
        (shell, vec!["-l".into()], name)
    }
}

/// Windows: MyXterm is a window program, which has no console of its own; before it prints a line for whoever typed the
/// command, it joins theirs. Only for a process that ends right after: closing a console ends everything joined to it.
/// Nothing to do elsewhere, or when the output goes to a file or pipe. Whether anybody can read a line on stderr.
pub fn attach_console() -> bool {
    #[cfg(windows)]
    return myxterm_agent_pipe::attach_parent_console();
    #[cfg(not(windows))]
    true
}

/// Raises the process's open-file limit at startup (BUG-045): a macOS app started from Finder or the Dock gets a soft
/// limit of 256, and every terminal tab holds ~4 descriptors (see `myxterm_terminal::fd_limit`). macOS and Linux
/// raise the soft limit to min(hard, 10 240); Windows has no such limit. Never fails startup. `MYXTERM_DEBUG_FDS=1`
/// prints the before/after values (opt-in diagnostics, like `MYXTERM_DEBUG_KEYS`).
pub fn raise_open_file_limit() {
    let limits = myxterm_terminal::fd_limit::raise();
    if std::env::var_os("MYXTERM_DEBUG_FDS").is_some() {
        let show = |v: Option<u64>| v.map_or_else(|| "unlimited".to_string(), |n| n.to_string());
        eprintln!(
            "myxterm: open-file limit: soft {} -> {} (hard {})", // l10n: not-ui diagnostics on stderr
            show(limits.soft_before),
            show(limits.soft_after),
            show(limits.hard)
        );
    }
}

/// The banner for a session that couldn't start. Running out of file descriptors is explained (the system's limit,
/// how many terminals are open, what to do) instead of a bare "Too many open files (os error 24)" (BUG-045).
pub fn start_failed_message(e: &std::io::Error, open_terminals: usize) -> String {
    if !myxterm_terminal::fd_limit::is_exhausted(e) {
        return tr!("Couldn't start the session: {e}", e = e);
    }
    match myxterm_terminal::fd_limit::soft_limit() {
        Some(limit) => trn!(
            n = open_terminals,
            one = "Couldn't start the session: the system's open-file limit ({limit} open files) was reached with {n} terminal open. Close some tabs and try again.",
            other = "Couldn't start the session: the system's open-file limit ({limit} open files) was reached with {n} terminals open. Close some tabs and try again.",
            limit = limit
        ),
        None => trn!(
            n = open_terminals,
            one = "Couldn't start the session: the system's open-file limit was reached with {n} terminal open. Close some tabs and try again.",
            other = "Couldn't start the session: the system's open-file limit was reached with {n} terminals open. Close some tabs and try again."
        ),
    }
}

/// Windows: draws the window's native title bar dark or light to match the app's theme (BUG-058). Windows alone
/// would follow its own app mode (GPUI sets that when the window opens and when the mode changes), so the bar stayed
/// light over a dark app and the other way round. macOS and Linux: nothing to do (macOS draws the bar from the window
/// appearance, Linux window managers draw their own).
/// Windows: whether this run's windows go without the system's title bar, their top row being it (menus, buttons and the
/// window controls in one row). Read once: a window can't change it. Never while MyXterm runs elevated: only the
/// system's bar says "Administrator" (issue #360, M6).
pub fn own_title_bar() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_OWN_TITLE_BAR.with(|t| t.get()) {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        own_title_bar_for(
            IS_WINDOWS,
            crate::app_settings::saved_own_title_bar,
            myxterm_elevation::app_elevated,
        )
    })
}

fn own_title_bar_for(
    windows: bool,
    wanted: impl FnOnce() -> bool,
    elevated: impl FnOnce() -> bool,
) -> bool {
    windows && wanted() && !elevated()
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_OWN_TITLE_BAR: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub fn match_title_bar(window: &gpui::Window, dark: bool) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        // Spelled out: `Window` also has an inherent `window_handle()` (GPUI's own handle type).
        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(h) = handle.as_raw()
        {
            myxterm_title_bar::set_dark(h.hwnd.get(), dark);
        }
    }
    #[cfg(not(windows))]
    let _ = (window, dark);
}

/// Windows: the window's `HWND`, so a consent prompt is attributed to it (issue #360, review M7); 0 elsewhere or
/// when GPUI has no native handle.
pub fn window_hwnd(window: &gpui::Window) -> isize {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(h) = handle.as_raw()
        {
            return h.hwnd.get();
        }
        0
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        0
    }
}

/// What the system calls this window, for the crates that ask it about our windows: the `HWND`, or the number on the X
/// server. 0 on Wayland and elsewhere.
pub fn window_number(window: &gpui::Window) -> isize {
    #[cfg(target_os = "linux")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Xcb(h)) => h.window.get() as isize,
            Ok(RawWindowHandle::Xlib(h)) => h.window as isize,
            _ => 0,
        }
    }
    #[cfg(not(target_os = "linux"))]
    window_hwnd(window)
}

/// The user's home directory (`HOME`, or `USERPROFILE` on Windows).
/// The user's preferred UI languages, most preferred first, as BCP 47-ish tags (APP-111). macOS: the Language & Region
/// list; Windows: the user's preferred UI languages; Linux and BSD: `LANGUAGE` (a colon list, GNU gettext), then
/// `LC_ALL`, `LC_MESSAGES`, `LANG`. Empty when nothing is set.
pub fn preferred_languages() -> Vec<String> {
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        // LANGUAGE is ignored by gettext when the locale is C/POSIX; so here too.
        let locale = env("LC_ALL")
            .or_else(|| env("LC_MESSAGES"))
            .or_else(|| env("LANG"));
        let c = locale
            .as_deref()
            .is_some_and(|l| matches!(l.split(['.', '@']).next(), Some("C" | "POSIX")));
        let mut out: Vec<String> = Vec::new();
        if !c && let Some(list) = env("LANGUAGE") {
            out.extend(
                list.split(':')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            );
        }
        out.extend(locale);
        out
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        sys_locale::get_locales().collect()
    }
}

/// The text of a system notification. On Linux it goes through D-Bus as it is, and many servers read `<b>` or `<a>` in
/// it: a program's words must not become a link there.
pub fn notification_body(text: &str) -> String {
    notification_body_for(text, cfg!(target_os = "linux"))
}

fn notification_body_for(text: &str, linux: bool) -> String {
    if !linux {
        return text.to_string();
    }
    text.replace('<', "\u{2039}")
        .replace('>', "\u{203a}")
        .replace('&', "\u{ff06}")
}

pub fn home_dir() -> Option<std::path::PathBuf> {
    myxterm_paths::home_dir()
}

/// Where a download goes when the user picked no folder (issue #337): Windows' Downloads known folder (also when it
/// was moved), the XDG download folder on Linux (`~/Загрузки` on a Russian desktop), `~/Downloads` on macOS; the
/// temporary folder without a home folder. It may not exist yet: [`ensure_downloads_dir`] before writing.
pub fn downloads_dir() -> std::path::PathBuf {
    #[cfg(windows)]
    if let Ok(dir) = myxterm_elevation::shells::downloads_dir() {
        return dir;
    }
    myxterm_paths::downloads_dir().unwrap_or_else(std::env::temp_dir)
}

/// [`downloads_dir`], created when missing (private to the user on Unix, as a new home subfolder would be by the
/// desktop). The error names the folder.
pub fn ensure_downloads_dir() -> Result<std::path::PathBuf, String> {
    ensure_dir(downloads_dir())
}

/// `dir`, created when missing (0700 on Unix); the error names the folder.
pub fn ensure_dir(dir: std::path::PathBuf) -> Result<std::path::PathBuf, String> {
    if dir.is_dir() {
        return Ok(dir);
    }
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    match b.create(&dir) {
        Ok(()) => Ok(dir),
        Err(e) => Err(myxterm_l10n::tr!(
            "Can't create the download folder {dir}: {e}",
            dir = dir.display(),
            e = e
        )),
    }
}

/// macOS: starts XQuartz in the background (`/usr/bin/open -g …`, a fixed argv; the app by its install path when it is
/// there, else by name). Right after XQuartz is installed it starts on
/// first use only after the next login; started by hand it serves `/tmp/.X11-unix/X0` at once (SSH-018). Blocks for
/// as long as `open` runs (it only asks LaunchServices): call it off the UI thread.
pub fn start_xquartz() -> std::io::Result<()> {
    #[cfg(all(target_os = "macos", not(feature = "mac-app-store")))]
    {
        use std::process::{Command, Stdio};
        const APP: &str = "/Applications/Utilities/XQuartz.app";
        let mut cmd = Command::new("/usr/bin/open");
        if std::path::Path::new(APP).is_dir() {
            cmd.args(["-g", APP]);
        } else {
            cmd.args(["-g", "-a", "XQuartz"]);
        }
        let st = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status_elsewhere()?;
        if st.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(tr!(
                "“open” couldn't start XQuartz: is it installed in Applications › Utilities?"
            )))
        }
    }
    #[cfg(not(all(target_os = "macos", not(feature = "mac-app-store"))))]
    {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            tr!("XQuartz runs on macOS only"),
        ))
    }
}

/// The system OpenSSH client. Windows ships it in System32\OpenSSH (Windows 10 1809+).
pub fn ssh_program() -> String {
    #[cfg(windows)]
    {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let p = std::path::PathBuf::from(root).join("System32\\OpenSSH\\ssh.exe");
            if p.is_file() {
                return p.to_string_lossy().into_owned();
            }
        }
        "ssh.exe".into()
    }
    // None in the App Store edition, which starts no program: a bare name could be found in `PATH`.
    #[cfg(not(windows))]
    if crate::edition::STORE {
        String::new()
    } else {
        "/usr/bin/ssh".into()
    }
}

/// Directories searched for external programs after `PATH`. Apps started from Finder or a desktop launcher get a
/// minimal `PATH` (no Homebrew, MacPorts or Snap), so the usual install locations are added explicitly.
pub fn program_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let extra: &[&str] = if IS_MAC {
        &[
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/opt/local/bin",
            "/usr/bin",
            "/bin",
        ]
    } else if IS_WINDOWS {
        &[]
    } else {
        &["/usr/local/bin", "/usr/bin", "/bin", "/snap/bin"]
    };
    for d in extra {
        let d = std::path::PathBuf::from(d);
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs.retain(|d| d.is_absolute());
    dirs
}

/// First `name` (with `.exe` on Windows) found in `dirs` for which `is_program` holds. Pure, so the lookup order is
/// unit-tested on every OS.
pub fn find_in(
    dirs: &[std::path::PathBuf],
    name: &str,
    windows: bool,
    is_program: &dyn Fn(&std::path::Path) -> bool,
) -> Option<std::path::PathBuf> {
    let file = if windows && !name.to_ascii_lowercase().ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    dirs.iter().map(|d| d.join(&file)).find(|p| is_program(p))
}

/// Whether `p` is an existing regular file this user may execute (on Windows: an existing `.exe`).
pub fn is_executable(p: &std::path::Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else {
        return false;
    };
    if !m.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        p.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("com"))
    }
}

/// An external program on `PATH` or in the usual install locations ([`program_dirs`]).
pub fn find_program(name: &str) -> Option<std::path::PathBuf> {
    find_in(&program_dirs(), name, IS_WINDOWS, &is_executable)
}

/// Whether packets may be captured on this computer itself, or only on hosts over SSH. The Mac App Store edition sets it
/// to `false`: the sandbox gives neither the network cards nor other programs.
pub const CAPTURE_HERE: bool = !myxterm_paths::MAC_APP_STORE;

/// Whether this computer's own `kubectl` can be asked, or only that of a host over SSH.
pub const KUBECTL_HERE: bool = !myxterm_paths::MAC_APP_STORE;

/// Wireshark, if it is installed and may be started.
pub fn wireshark() -> Option<std::path::PathBuf> {
    if myxterm_paths::MAC_APP_STORE {
        return None;
    }
    let own = match () {
        () if IS_WINDOWS => program_files()
            .into_iter()
            // l10n: not-ui a path
            .map(|p| p.join(r"Wireshark\Wireshark.exe"))
            .collect(),
        () if cfg!(target_os = "macos") => vec![std::path::PathBuf::from(
            "/Applications/Wireshark.app/Contents/MacOS/Wireshark",
        )],
        () => Vec::new(),
    };
    own.into_iter()
        .find(|p| is_executable(p))
        .or_else(|| find_program("wireshark"))
}

/// Opens a capture `file` with `program` ([`wireshark`]).
pub fn open_in_wireshark(program: &std::path::Path, file: &std::path::Path) -> std::io::Result<()> {
    let mut child = std::process::Command::new(program)
        .arg("-r")
        .arg(file)
        // As for every other program (VAULT-102 F10).
        .env_remove("BW_SESSION")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn_alone()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// `%ProgramFiles%` and `%ProgramFiles(x86)%` (Windows; empty elsewhere).
pub fn program_files() -> Vec<std::path::PathBuf> {
    ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(std::path::PathBuf::from)
        .fold(Vec::new(), |mut v, p| {
            if !v.contains(&p) {
                v.push(p);
            }
            v
        })
}

/// The folders Scoop installs into (Windows): `%SCOOP%` or `%USERPROFILE%\scoop` per user, `%SCOOP_GLOBAL%` or
/// `%ProgramData%\scoop` for `scoop install -g`. Apps are under `<root>\apps\<app>\<version>\`.
pub fn scoop_roots() -> Vec<std::path::PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    [
        var("SCOOP"),
        myxterm_paths::home_dir().map(|p| p.join("scoop")),
        var("SCOOP_GLOBAL"),
        var("ProgramData").map(|p| p.join("scoop")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// `%SystemRoot%\System32` (Windows), for programs Windows ships (mstsc, wsl, cmd).
pub fn system32() -> Option<std::path::PathBuf> {
    std::env::var_os("SystemRoot").map(|r| std::path::PathBuf::from(r).join("System32"))
}

/// Per-user cache directory: macOS `~/Library/Caches/MyXterm`, Windows `%LOCALAPPDATA%\MyXterm`, Linux
/// `$XDG_CACHE_HOME/myxterm` (default `~/.cache/myxterm`); `<exe dir>/data/cache` in portable mode (APP-101).
pub fn cache_dir() -> Option<std::path::PathBuf> {
    myxterm_paths::cache_dir()
}

/// A private sub-directory of [`cache_dir`] (mode 0700 on Unix, owned by this user), created on demand. `None` if
/// it can't be made private, or the portable data folder is read-only: callers then refuse to write, never fall
/// back to a shared location or the profile.
pub fn private_cache_dir(name: &str) -> Option<std::path::PathBuf> {
    myxterm_paths::ensure_writable().ok()?;
    let dir = cache_dir()?.join(name);
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
        let m = std::fs::symlink_metadata(&dir).ok()?;
        let uid = std::fs::metadata(home_dir()?).ok()?.uid();
        (m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0).then_some(dir)
    }
    #[cfg(not(unix))]
    {
        // %LOCALAPPDATA% is readable by this user and administrators only (default profile ACL).
        Some(dir)
    }
}

// ---------- Edit a remote file in a local editor (SFTP-006, R1 B1) ----------

/// Which system's default text editor [`editor_argv`] starts (a parameter, so every system's rule is tested on every
/// system).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorOs {
    Mac,
    Windows,
    Linux,
}

impl EditorOs {
    pub const fn current() -> EditorOs {
        if IS_MAC {
            EditorOs::Mac
        } else if IS_WINDOWS {
            EditorOs::Windows
        } else {
            EditorOs::Linux
        }
    }
}

/// Where to set another editor, for messages: the Edit with row's own path, in the language shown. A translation
/// uses the words of the Settings page's section and row (the Files section, the "Edit with" row).
pub fn edit_with_setting() -> &'static str {
    tr!("Settings › Files › Edit with")
}

/// Splits a command line into words without a shell: spaces separate, double quotes group (and single quotes and
/// backslash escapes off Windows, where `\` is the path separator). Nothing is expanded or run.
pub fn split_command(line: &str, windows: bool) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') if !windows => match chars.next() {
                Some(n) => cur.push(n),
                None => return Err(tr!("the command ends with a lone \\").into()),
            },
            (Some(_), c) => cur.push(c),
            (None, '"') => {
                quote = Some('"');
                in_word = true;
            }
            (None, '\'') if !windows => {
                quote = Some('\'');
                in_word = true;
            }
            (None, '\\') if !windows => match chars.next() {
                Some(n) => {
                    cur.push(n);
                    in_word = true;
                }
                None => return Err(tr!("the command ends with a lone \\").into()),
            },
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            (None, c) => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        return Err(tr!("a quote in the command isn't closed").into());
    }
    if in_word {
        words.push(cur);
    }
    Ok(words)
}

/// The words of the Edit with setting: when the whole trimmed text has no quotes and names an existing file, it is the
/// program, spaces and all (`C:\Program Files\Sublime Text\sublime_text.exe`, issue #436; no arguments); otherwise
/// [`split_command`]. Never run through a shell.
pub fn editor_words(setting: &str, windows: bool) -> Result<Vec<String>, String> {
    let line = setting.trim();
    if !line.is_empty()
        && !line.contains(['"', '\''])
        && line.contains(char::is_whitespace)
        && std::path::Path::new(line).is_file()
    {
        return Ok(vec![line.to_string()]);
    }
    split_command(line, windows)
}

/// Whether a program that failed to start may be a path with spaces that was typed without quotes.
fn may_need_quotes(setting: &str) -> bool {
    let line = setting.trim();
    !line.contains(['"', '\'']) && line.contains(char::is_whitespace)
}

/// Programs that open a file with whatever the system associates with its type (so a remote `.command`, `.bat`,
/// `.js` or `.desktop` would run, R1 B1). "Edit with" refuses them; `open` is allowed only with `-t`, `-e`, `-a` or
/// `-b` (an editor named).
fn opens_by_type(argv: &[String]) -> bool {
    let Some(first) = argv.first() else {
        return false;
    };
    let prog = std::path::Path::new(first)
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let prog = prog.strip_suffix(".exe").unwrap_or(&prog);
    match prog {
        "xdg-open" | "gio" | "start" | "explorer" | "rundll32" | "cmd" | "kde-open"
        | "kde-open5" | "kde-open6" | "gnome-open" | "exo-open" | "wslview" | "handlr"
        | "mimeopen" | "see" | "run-mailcap" => true,
        "open" => !argv[1..]
            .iter()
            .any(|a| matches!(a.as_str(), "-t" | "-e" | "-a" | "-b" | "--text-editor")),
        _ => false,
    }
}

/// None in the App Store edition, which opens a copy through macOS itself: a bare name could be found in `PATH`.
pub(crate) const OPEN: &str = if crate::edition::STORE {
    ""
} else {
    "/usr/bin/open"
};

/// The argument vector that opens `file` in a text editor, never in whatever the system associates with the file's
/// type (R1 B1): `setting` is Settings › Files › Edit with (`{file}` marks where the file goes, else it is appended);
/// empty means the system's text editor: `open -t` on macOS, Notepad on Windows, the application registered for
/// `text/plain` on Linux (`text_app`, its desktop id, started with `gtk-launch`). Run as given, without a shell.
pub fn editor_argv(
    setting: &str,
    file: &std::path::Path,
    os: EditorOs,
    text_app: Option<&str>,
) -> Result<Vec<std::ffi::OsString>, String> {
    use std::ffi::OsString;
    let setting = setting.trim();
    if !setting.is_empty() {
        let words = editor_words(setting, os == EditorOs::Windows).map_err(|e| {
            tr!(
                ctx = "edit with setting",
                "{setting}: {why}",
                setting = edit_with_setting(),
                why = e
            )
        })?;
        if words.is_empty() {
            return Err(tr!(
                "{setting} names no program",
                setting = edit_with_setting()
            ));
        }
        if opens_by_type(&words) {
            return Err(tr!(
                "{setting}: “{program}” opens files by their type, which can run them; name a text editor instead",
                setting = edit_with_setting(),
                program = words[0]
            ));
        }
        let mut placed = false;
        let mut argv: Vec<OsString> = words
            .into_iter()
            .map(|w| {
                if w == "{file}" {
                    placed = true;
                    file.as_os_str().to_os_string()
                } else if w.contains("{file}") {
                    placed = true;
                    OsString::from(w.replace("{file}", &file.to_string_lossy()))
                } else {
                    OsString::from(w)
                }
            })
            .collect();
        if !placed {
            argv.push(file.as_os_str().to_os_string());
        }
        return Ok(argv);
    }
    let f = file.as_os_str().to_os_string();
    Ok(match os {
        EditorOs::Mac => vec![OPEN.into(), "-t".into(), f],
        EditorOs::Windows => vec!["notepad.exe".into(), f],
        EditorOs::Linux => match text_app {
            Some(id) => vec!["gtk-launch".into(), id.into(), f],
            None => {
                return Err(tr!(
                    "no text editor is registered for plain text on this computer: set {setting} (for example “gedit” or “kate”)",
                    setting = edit_with_setting()
                ));
            }
        },
    })
}

/// Linux: the desktop id of the application registered for `text/plain` (`xdg-mime query default text/plain`), when
/// it is a plain `name.desktop`.
fn linux_text_app() -> Option<String> {
    let prog = find_program("xdg-mime")?;
    let out = std::process::Command::new(prog)
        .args(["query", "default", "text/plain"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output_elsewhere()
        .ok()?;
    let id = String::from_utf8(out.stdout).ok()?.trim().to_string();
    let ok = id.ends_with(".desktop")
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    ok.then_some(id)
}

/// Opens `file` in a text editor ([`editor_argv`]) and returns once it started (the editor runs on its own; a thread
/// reaps it). Blocks briefly (Linux asks `xdg-mime`): call it off the UI thread.
pub fn open_in_editor(setting: &str, file: &std::path::Path) -> Result<(), String> {
    #[cfg(all(target_os = "macos", feature = "mac-app-store"))]
    {
        let _ = setting; // a program's name: the sandbox starts none
        myxterm_mac_sandbox::open_as_text(file)
    }
    #[cfg(not(all(target_os = "macos", feature = "mac-app-store")))]
    open_in_program(setting, file)
}

#[cfg_attr(feature = "mac-app-store", allow(dead_code))]
fn open_in_program(setting: &str, file: &std::path::Path) -> Result<(), String> {
    let os = EditorOs::current();
    let text_app = if os == EditorOs::Linux && setting.trim().is_empty() {
        linux_text_app()
    } else {
        None
    };
    let argv = editor_argv(setting, file, os, text_app.as_deref())?;
    if os == EditorOs::Linux
        && setting.trim().is_empty()
        && argv.first().is_some_and(|p| p == "gtk-launch")
        && find_program("gtk-launch").is_none()
    {
        return Err(tr!(
            "gtk-launch isn't installed, so the default text editor can't be started: set {setting}",
            setting = edit_with_setting()
        ));
    }
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match cmd.spawn_alone() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) if may_need_quotes(setting) => Err(tr!(
            "couldn't start “{program}” ({e}); set {setting}. If the program's path has spaces, put it in double quotes, like \"C:\\Program Files\\Editor\\editor.exe\" or \"/Applications/My Editor.app/Contents/MacOS/editor\"",
            program = argv[0].to_string_lossy(),
            e = e,
            setting = edit_with_setting()
        )),
        Err(e) => Err(tr!(
            "couldn't start “{program}” ({e}); set {setting}",
            program = argv[0].to_string_lossy(),
            e = e,
            setting = edit_with_setting()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Slim title bar": only on Windows, only when chosen, and never as an administrator, whose sign is the system's bar.
    #[test]
    fn the_systems_title_bar_goes_only_when_asked_and_never_as_administrator() {
        let on = |w, wanted: bool, elevated: bool| own_title_bar_for(w, || wanted, || elevated);
        assert!(on(true, true, false));
        assert!(!on(true, true, true));
        assert!(!on(true, false, false));
        assert!(!on(false, true, false));
    }

    /// Issue #436: an unquoted program path with spaces that names an existing file is one word; quotes, arguments
    /// and a missing file keep the command-line rules (and a failed start suggests quoting).
    #[test]
    fn edit_with_accepts_an_unquoted_path_with_spaces() {
        let dir = std::env::temp_dir().join(format!("myxterm ed test {}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let prog = dir.join("sub lime text.exe");
        std::fs::write(&prog, b"x").expect("file");
        let p = prog.to_string_lossy().to_string();
        for windows in [false, true] {
            assert_eq!(editor_words(&p, windows), Ok(vec![p.clone()]));
            assert_eq!(
                editor_words(&format!("  {p}  "), windows),
                Ok(vec![p.clone()])
            );
        }
        // Quoted still works, with and without arguments.
        assert_eq!(editor_words(&format!("\"{p}\""), true), Ok(vec![p.clone()]));
        assert_eq!(
            editor_words(&format!("\"{p}\" --wait"), true),
            Ok(vec![p.clone(), "--wait".into()])
        );
        // A file plus arguments is not a file: split as before.
        let with_args = format!("{p} --wait");
        assert!(editor_words(&with_args, true).expect("split").len() > 1);
        // The whole path through editor_argv: one program word, the file appended.
        let argv =
            editor_argv(&p, std::path::Path::new("a.txt"), EditorOs::Linux, None).expect("argv");
        assert_eq!(argv.len(), 2);
        assert_eq!(argv[0], std::ffi::OsString::from(&p));
        // A path that doesn't exist is split into words; a failed start says to quote.
        let missing = dir
            .join("no such dir")
            .join("ed.exe")
            .to_string_lossy()
            .to_string();
        assert!(editor_words(&missing, true).expect("split").len() > 1);
        assert!(may_need_quotes(&missing));
        assert!(!may_need_quotes("\"C:\\a b\\x.exe\""));
        assert!(!may_need_quotes("gedit"));
        // The App Store edition starts no editor of its own: macOS opens the file.
        if !crate::edition::STORE {
            let err =
                open_in_editor(&missing, std::path::Path::new("a.txt")).expect_err("not found");
            assert!(err.contains("double quotes"), "{err}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Issue #337: a download folder that doesn't exist (`~/Downloads` on a localised Linux desktop before the fix,
    /// or a moved one) is created before the first download writes into it, instead of failing with "No such file
    /// or directory"; a folder that can't be created is named in the error.
    #[test]
    fn a_missing_download_folder_is_created_and_a_failure_names_it() {
        let root = std::env::temp_dir().join(format!("myxterm-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("Загрузки").join("deeper");
        assert_eq!(ensure_dir(dir.clone()), Ok(dir.clone()));
        assert!(dir.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).expect("meta").permissions().mode();
            assert_eq!(mode & 0o077, 0, "private: {mode:o}");
        }
        assert_eq!(
            ensure_dir(dir.clone()),
            Ok(dir),
            "an existing folder is kept"
        );
        let file = root.join("a-file");
        std::fs::write(&file, b"x").expect("write");
        let blocked = file.join("Downloads");
        let e = ensure_dir(blocked.clone()).expect_err("a file is in the way");
        assert!(e.contains(&blocked.display().to_string()), "{e}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_remote_file_always_opens_in_an_editor_never_by_its_type() {
        use std::ffi::OsString;
        // R1 B1: these would run if opened by type (Terminal, cmd, Windows Script Host, a desktop launcher).
        for name in [
            "notes.command",
            "x.bat",
            "y.cmd",
            "z.js",
            "w.vbs",
            "app.desktop",
            "a.exe",
            "l.lnk",
        ] {
            let file = std::path::Path::new("/data/edit.noindex/0123/f").join(name);
            let f = file.as_os_str().to_os_string();
            let mac = editor_argv("", &file, EditorOs::Mac, None).expect("mac");
            assert_eq!(
                mac,
                [OsString::from(OPEN), "-t".into(), f.clone()],
                "{name}"
            );
            let win = editor_argv("", &file, EditorOs::Windows, None).expect("windows");
            assert_eq!(win, [OsString::from("notepad.exe"), f.clone()], "{name}");
            let linux = editor_argv(
                "",
                &file,
                EditorOs::Linux,
                Some("org.gnome.TextEditor.desktop"),
            )
            .expect("linux");
            assert_eq!(
                linux,
                [
                    OsString::from("gtk-launch"),
                    "org.gnome.TextEditor.desktop".into(),
                    f.clone()
                ],
                "{name}"
            );
            for argv in [&mac, &win, &linux] {
                let words: Vec<String> = argv
                    .iter()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect();
                assert!(!opens_by_type(&words), "{name}: {words:?}");
                assert!(
                    !words
                        .iter()
                        .any(|w| w == "xdg-open" || w == "start" || w == "cmd"),
                    "{words:?}"
                );
                assert_eq!(argv.last(), Some(&f), "the file is one argument, last");
            }
        }
        // No registered editor on Linux: a clear error naming the setting, never a guess.
        let e = editor_argv(
            "",
            std::path::Path::new("/x/f/a.txt"),
            EditorOs::Linux,
            None,
        )
        .expect_err("no editor");
        assert!(
            e.contains("Settings \u{203a} Files \u{203a} Edit with"),
            "{e}"
        );
    }

    #[test]
    fn edit_with_is_split_without_a_shell_and_places_the_file() {
        use std::ffi::OsString;
        let file = std::path::Path::new("/tmp/f/my notes.txt");
        let f = file.as_os_str().to_os_string();
        let words = |argv: Vec<OsString>| -> Vec<String> {
            argv.into_iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            words(editor_argv("code --wait", file, EditorOs::Linux, None).expect("ok")),
            ["code", "--wait", "/tmp/f/my notes.txt"]
        );
        assert_eq!(
            words(editor_argv("subl -n {file} --stay", file, EditorOs::Mac, None).expect("ok")),
            ["subl", "-n", "/tmp/f/my notes.txt", "--stay"]
        );
        assert_eq!(
            words(
                editor_argv(
                    "emacsclient --eval '(find-file \"{file}\")'",
                    file,
                    EditorOs::Linux,
                    None
                )
                .expect("ok")
            ),
            [
                "emacsclient",
                "--eval",
                "(find-file \"/tmp/f/my notes.txt\")"
            ]
        );
        assert_eq!(
            editor_argv(
                r#""C:\Program Files\Notepad++\notepad++.exe" -multiInst"#,
                file,
                EditorOs::Windows,
                None
            )
            .expect("ok"),
            [
                OsString::from(r"C:\Program Files\Notepad++\notepad++.exe"),
                "-multiInst".into(),
                f.clone()
            ]
        );
        // Shell syntax is just text: nothing is expanded, chained or redirected.
        assert_eq!(
            words(editor_argv("vi; rm -rf ~ $HOME > x", file, EditorOs::Linux, None).expect("ok")),
            [
                "vi;",
                "rm",
                "-rf",
                "~",
                "$HOME",
                ">",
                "x",
                "/tmp/f/my notes.txt"
            ]
        );
        // `open -a` / `open -t` name an editor; plain `open`, xdg-open and friends open by type: refused.
        assert!(editor_argv("open -a TextEdit", file, EditorOs::Mac, None).is_ok());
        for bad in [
            "open",
            "open {file}",
            "xdg-open",
            "/usr/bin/xdg-open {file}",
            "cmd /c start",
            "explorer.exe",
            "gio open",
        ] {
            let e = editor_argv(bad, file, EditorOs::Linux, None).expect_err(bad);
            assert!(e.contains("opens files by their type"), "{bad}: {e}");
        }
        assert!(editor_argv("\"unclosed", file, EditorOs::Linux, None).is_err());
        assert!(
            editor_argv("   ", file, EditorOs::Mac, None).is_ok(),
            "blank = the default editor"
        );
    }

    #[test]
    fn program_lookup_follows_dir_order_and_adds_exe_on_windows() {
        let dirs = vec![
            std::path::PathBuf::from("/a"),
            std::path::PathBuf::from("/b"),
        ];
        let only_b = |p: &std::path::Path| p.starts_with("/b");
        assert_eq!(
            find_in(&dirs, "mosh", false, &only_b),
            Some(std::path::PathBuf::from("/b/mosh"))
        );
        let exe = |p: &std::path::Path| p.extension().is_some_and(|e| e == "exe");
        assert_eq!(
            find_in(&dirs, "vncviewer", true, &exe),
            Some(std::path::PathBuf::from("/a/vncviewer.exe"))
        );
        assert_eq!(find_in(&dirs, "mosh", false, &|_| false), None);
        // Relative PATH entries (".") are never searched.
        assert!(program_dirs().iter().all(|d| d.is_absolute()));
    }

    #[test]
    fn a_notification_has_no_markup_on_linux() {
        let text = "<a href=\"https://x.test\">ok</a> & &lt;b&gt;";
        let linux = notification_body_for(text, true);
        assert!(!linux.contains(['<', '>', '&']), "{linux}");
        assert!(linux.contains("ok"));
        assert_eq!(notification_body_for(text, false), text);
    }

    #[test]
    fn running_out_of_descriptors_is_explained() {
        let other = std::io::Error::other("No such file or directory (os error 2)");
        assert_eq!(
            start_failed_message(&other, 3),
            "Couldn't start the session: No such file or directory (os error 2)"
        );
        #[cfg(unix)]
        {
            // EMFILE is 24 on macOS and Linux.
            let emfile = std::io::Error::from_raw_os_error(24);
            let text = start_failed_message(&emfile, 47);
            assert!(
                text.starts_with("Couldn't start the session: the system's open-file limit"),
                "{text}"
            );
            assert!(
                text.contains("was reached with 47 terminals open."),
                "{text}"
            );
            assert!(text.ends_with("Close some tabs and try again."), "{text}");
            assert!(!text.contains("os error"), "{text}");
            assert!(start_failed_message(&emfile, 1).contains("with 1 terminal open."));
        }
    }

    #[test]
    fn this_platform_has_a_shell_and_an_ssh_client_path() {
        let (program, _, name) = local_shell();
        assert!(!program.is_empty() && !name.is_empty());
        assert_eq!(ssh_program().is_empty(), crate::edition::STORE);
        assert!(home_dir().is_some());
        // Shortcut hints never show ⌘ off macOS.
        let hint = keys(&["⌘", "K"], &["Ctrl", "⇧", "K"]);
        assert_eq!(hint.contains(&"⌘"), IS_MAC);
    }
}
