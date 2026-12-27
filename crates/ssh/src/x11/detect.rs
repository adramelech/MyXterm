//! Local X server detection (PROTO-005): which X server a forwarded X11 connection would reach, with a one-line status
//! for the UI. [`classify`] is pure (tests feed it every platform's inputs); [`gather`] collects the inputs.
//!
//! - macOS: XQuartz. Its launchd agent puts `DISPLAY=/private/tmp/com.apple.launchd.…/org.xquartz:0` in the GUI
//!   session; the socket exists before XQuartz runs (it starts on first use). Right after installing XQuartz, before
//!   the next login, `DISPLAY` isn't set: if XQuartz runs anyway (started by hand) and `/tmp/.X11-unix/X<n>` is a
//!   socket owned by this user, that display (`:<n>`, the lowest `n`) is used.
//! - Linux/BSD: `$DISPLAY` of the desktop session (Xorg, or XWayland under Wayland); WSLg inside WSL.
//! - Windows: no X server of its own; VcXsrv, X410, Xming… listen on TCP `localhost:6000+n`. WSLg's X server lives
//!   inside the WSL VM and is not reachable from a native Windows program (X11_R1 S12).
//!
//! Network probes (the Windows TCP check) run only where the caller allows them: never on the UI thread.

use super::display::{Os, XDisplay, XTarget};
use std::path::Path;
use std::time::Duration;

/// What kind of X server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerKind {
    XQuartz,
    Xorg,
    XWayland,
    WslG,
    /// Windows: VcXsrv, X410, Xming or another server on localhost.
    WindowsServer,
    /// `DISPLAY` names a TCP server on another machine.
    Remote,
    Unknown,
}

impl ServerKind {
    pub fn name(self) -> &'static str {
        match self {
            ServerKind::XQuartz => "XQuartz",
            ServerKind::Xorg => "the X server",
            ServerKind::XWayland => "XWayland",
            ServerKind::WslG => "WSLg",
            ServerKind::WindowsServer => "the X server (VcXsrv, X410 or similar)",
            ServerKind::Remote => "a remote X server (unencrypted)",
            ServerKind::Unknown => "the X server",
        }
    }
}

/// Detection result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum X11Status {
    Available {
        kind: ServerKind,
        display: XDisplay,
        /// Socket-activated (XQuartz): it starts on first use.
        on_demand: bool,
        /// Not probed (no network check was allowed); the server is assumed to be there.
        assumed: bool,
    },
    Unavailable {
        reason: String,
        why: X11Why,
    },
}

/// Why there is no X server, for what the UI offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X11Why {
    /// macOS and Windows: none is installed or answering on this computer. The UI offers how to get one.
    NoServer,
    /// macOS: XQuartz is installed but isn't running; starting it (`open -a XQuartz`) makes X11 available.
    XQuartzStopped,
    /// Anything else (Linux without a graphical session, a bad or remote `DISPLAY`, a server that is installed).
    Other,
}

impl X11Status {
    pub fn display(&self) -> Option<&XDisplay> {
        match self {
            X11Status::Available { display, .. } => Some(display),
            X11Status::Unavailable { .. } => None,
        }
    }

    /// One line for the pane or the editor.
    pub fn line(&self) -> String {
        match self {
            X11Status::Available {
                kind,
                display,
                on_demand,
                assumed,
            } => {
                let mut s = format!("{} at {display}", kind.name());
                if *on_demand {
                    s.push_str(" (starts on first use)");
                }
                if *assumed {
                    s.push_str(" (not checked)");
                }
                s
            }
            X11Status::Unavailable { reason, .. } => reason.clone(),
        }
    }

    /// The reason, when unavailable.
    pub fn reason(&self) -> Option<&str> {
        match self {
            X11Status::Available { .. } => None,
            X11Status::Unavailable { reason, .. } => Some(reason),
        }
    }

    /// XQuartz is installed but not running: the UI offers "Start XQuartz".
    pub fn can_start_xquartz(&self) -> bool {
        matches!(
            self,
            X11Status::Unavailable {
                why: X11Why::XQuartzStopped,
                ..
            }
        )
    }
}

fn unavailable(reason: impl Into<String>) -> X11Status {
    X11Status::Unavailable {
        reason: reason.into(),
        why: X11Why::Other,
    }
}

fn no_server(reason: impl Into<String>) -> X11Status {
    X11Status::Unavailable {
        reason: reason.into(),
        why: X11Why::NoServer,
    }
}

/// Everything [`classify`] looks at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inputs {
    pub os: Option<Os>,
    pub display: Option<String>,
    pub wayland_display: Option<String>,
    /// `WSL_DISTRO_NAME` (we run inside WSL).
    pub wsl: bool,
    /// `/mnt/wslg` exists.
    pub wslg_dir: bool,
    /// `/opt/X11` (XQuartz) exists.
    pub xquartz_installed: bool,
    /// Windows: VcXsrv or Xming is in Program Files (X410, a Store app, isn't looked for).
    pub windows_server_installed: bool,
    /// The Unix socket of the display exists; `None` = not checked.
    pub socket_exists: Option<bool>,
    /// macOS without `DISPLAY`: the lowest `n` whose `/tmp/.X11-unix/X<n>` is a live socket owned by this user.
    pub user_socket: Option<u16>,
    /// A TCP connection to the display's port succeeded; `None` = not probed.
    pub tcp_open: Option<bool>,
}

/// The default display a Windows X server uses when `DISPLAY` isn't set.
pub const WINDOWS_DEFAULT: &str = "localhost:0.0";

/// Classifies the inputs. Pure.
pub fn classify(i: &Inputs) -> X11Status {
    let os = i.os.unwrap_or(Os::current());
    let raw = i
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // macOS after a fresh XQuartz install: no DISPLAY until the next login, but a running XQuartz has its socket.
    let fallback = match (raw, os, i.user_socket) {
        (None, Os::MacOs, Some(n)) => Some(format!(":{n}")),
        _ => None,
    };
    let raw = match (raw.or(fallback.as_deref()), os) {
        (Some(r), _) => r,
        (None, Os::Windows) => WINDOWS_DEFAULT,
        (None, Os::MacOs) => {
            return if i.xquartz_installed {
                X11Status::Unavailable {
                    reason: "XQuartz is installed but isn't running: start XQuartz and reconnect (after installing it, logging out and back in once also works)".into(),
                    why: X11Why::XQuartzStopped,
                }
            } else {
                no_server("no X server: install XQuartz (xquartz.org) to show remote X11 windows")
            };
        }
        (None, _) if i.wsl => {
            return unavailable("no X server: DISPLAY isn't set (WSL without WSLg)");
        }
        // The desktop shows windows, only not those of X programs.
        (None, _) if i.wayland_display.as_deref().is_some_and(|w| !w.is_empty()) => {
            return unavailable(
                "no X server: this Wayland desktop runs without XWayland (DISPLAY isn't set). Install or turn on XWayland, sign in again, start MyXterm and reconnect",
            );
        }
        (None, _) => {
            return unavailable(
                "no X server: DISPLAY isn't set. Remote windows need a desktop: start MyXterm from the desktop, not from a text console or a service",
            );
        }
    };
    let display = match XDisplay::parse(raw, os) {
        Ok(d) => d,
        Err(e) => return unavailable(e),
    };
    let launchd = matches!(&display.target, XTarget::Unix { path, .. } if path.to_string_lossy().contains("launchd") || path.to_string_lossy().contains("xquartz"));
    let kind = match os {
        _ if !display.target.is_local() => ServerKind::Remote,
        Os::MacOs if launchd || i.xquartz_installed || fallback.is_some() => ServerKind::XQuartz,
        Os::Windows => ServerKind::WindowsServer,
        Os::Linux if i.wsl && i.wslg_dir => ServerKind::WslG,
        Os::Linux | Os::OtherUnix
            if i.wayland_display.as_deref().is_some_and(|w| !w.is_empty()) =>
        {
            ServerKind::XWayland
        }
        Os::Linux | Os::OtherUnix => ServerKind::Xorg,
        _ => ServerKind::Unknown,
    };
    let installed = match os {
        Os::MacOs => i.xquartz_installed,
        Os::Windows => i.windows_server_installed,
        // Linux: a desktop has a server; nothing to offer.
        _ => true,
    };
    let not_running = |what: &str| {
        let reason = format!("no X server is listening at {raw}{what}");
        if !installed && display.target.is_local() {
            no_server(reason)
        } else {
            unavailable(reason)
        }
    };
    let (on_demand, assumed) = match &display.target {
        XTarget::Unix { abstract_too, .. } => match i.socket_exists {
            Some(false) if !abstract_too => return not_running(""),
            // Linux: the abstract socket may exist without the file; the connect tells.
            Some(false) => (false, true),
            // Only the launchd socket starts XQuartz on demand; `/tmp/.X11-unix/X<n>` exists while it runs.
            Some(true) => (kind == ServerKind::XQuartz && launchd, false),
            None => (false, true),
        },
        XTarget::Tcp { .. } => match i.tcp_open {
            Some(false) if os == Os::Windows => {
                return not_running(": start VcXsrv, X410 or another X server");
            }
            Some(false) => return not_running(""),
            Some(true) => (false, false),
            None => (false, true),
        },
    };
    X11Status::Available {
        kind,
        display,
        on_demand,
        assumed,
    }
}

/// Paths whose `stat` can't block on a network file system: the X socket directories (X11_R1 S11).
fn safe_to_stat(p: &Path) -> bool {
    let s = p.to_string_lossy();
    (s.starts_with("/tmp/.X11-unix/")
        || s.starts_with("/private/tmp/com.apple.launchd.")
        || s.starts_with("/tmp/com.apple.launchd."))
        && !s.contains("/../")
}

/// Collects the inputs from the environment. `probe` allows the (bounded, 300 ms) TCP check: pass `false` on the UI
/// thread.
pub fn gather(probe: bool) -> Inputs {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let os = Os::current();
    let mut i = Inputs {
        os: Some(os),
        display: var("DISPLAY"),
        wayland_display: var("WAYLAND_DISPLAY"),
        wsl: os == Os::Linux && var("WSL_DISTRO_NAME").is_some(),
        wslg_dir: os == Os::Linux && Path::new("/mnt/wslg").is_dir(),
        xquartz_installed: os == Os::MacOs && Path::new("/opt/X11").is_dir(),
        windows_server_installed: os == Os::Windows && windows_server_installed(),
        socket_exists: None,
        user_socket: None,
        tcp_open: None,
    };
    if os == Os::MacOs && i.display.is_none() {
        i.user_socket = user_socket(Path::new(X11_UNIX_DIR), my_uid(), true);
    }
    let raw = i
        .display
        .clone()
        .or_else(|| i.user_socket.map(|n| format!(":{n}")))
        .or_else(|| (os == Os::Windows).then(|| WINDOWS_DEFAULT.to_string()));
    if let Some(d) = raw.and_then(|r| XDisplay::parse(&r, os).ok()) {
        match &d.target {
            XTarget::Unix { path, .. } if safe_to_stat(path) => {
                i.socket_exists = Some(path.exists())
            }
            XTarget::Unix { .. } => {}
            XTarget::Tcp { host, port } if probe => i.tcp_open = Some(tcp_probe(host, *port)),
            XTarget::Tcp { .. } => {}
        }
    }
    i
}

fn windows_server_installed() -> bool {
    ["ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .any(|pf| {
            let pf = Path::new(&pf);
            pf.join("VcXsrv").join("vcxsrv.exe").is_file()
                || pf.join("Xming").join("Xming.exe").is_file()
        })
}

/// Where X servers put their Unix sockets.
pub const X11_UNIX_DIR: &str = "/tmp/.X11-unix";

#[cfg(unix)]
fn my_uid() -> u32 {
    rustix::process::getuid().as_raw()
}

#[cfg(not(unix))]
fn my_uid() -> u32 {
    u32::MAX
}

/// Display numbers tried when `DISPLAY` isn't set (X11_R3 G5: probed by name, so a planted directory full of junk
/// can't hide the user's socket the way a bounded directory listing could).
pub const SCAN_DISPLAYS: u16 = 64;

/// The lowest `n < SCAN_DISPLAYS` such that `dir/X<n>` is a socket (not a link, not a plain file) owned by `uid` and,
/// if `live`, accepts a connection (X11_R3 G4: a socket left behind by a crashed XQuartz refuses, and then XQuartz
/// counts as not running, so "Start XQuartz" is offered instead of a dead `:0`). Another user's socket is never used:
/// a server we don't own could read every window we forward to it. The built-in engine checks the peer again when it
/// connects (a name swapped after this check fails there).
#[cfg(unix)]
pub fn user_socket(dir: &Path, uid: u32, live: bool) -> Option<u16> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    (0..SCAN_DISPLAYS).find(|n| {
        let p = dir.join(format!("X{n}"));
        // `symlink_metadata`: a link is never followed (it could point at another user's socket).
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            return false;
        };
        // A local Unix connect answers at once (accepted, or refused when nothing listens).
        m.file_type().is_socket()
            && m.uid() == uid
            && (!live || std::os::unix::net::UnixStream::connect(&p).is_ok())
    })
}

#[cfg(not(unix))]
pub fn user_socket(_dir: &Path, _uid: u32, _live: bool) -> Option<u16> {
    None
}

fn tcp_probe(host: &str, port: u16) -> bool {
    use std::net::ToSocketAddrs;
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    addrs
        .take(2)
        .any(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_millis(300)).is_ok())
}

/// The local X server for this process, probing TCP if `probe`.
pub fn detect(probe: bool) -> X11Status {
    classify(&gather(probe))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(os: Os) -> Inputs {
        Inputs {
            os: Some(os),
            ..Inputs::default()
        }
    }

    fn kind(s: &X11Status) -> Option<ServerKind> {
        match s {
            X11Status::Available { kind, .. } => Some(*kind),
            X11Status::Unavailable { .. } => None,
        }
    }

    #[test]
    fn macos() {
        let mut i = base(Os::MacOs);
        assert!(classify(&i).line().contains("install XQuartz"));
        i.xquartz_installed = true;
        assert!(classify(&i).line().contains("isn't running"));
        i.display = Some("/private/tmp/com.apple.launchd.abc/org.xquartz:0".into());
        i.socket_exists = Some(true);
        let s = classify(&i);
        assert_eq!(kind(&s), Some(ServerKind::XQuartz));
        assert!(s.line().contains("starts on first use"), "{}", s.line());
        i.socket_exists = Some(false);
        assert!(matches!(classify(&i), X11Status::Unavailable { .. }));
    }

    #[test]
    fn macos_offers_to_start_xquartz_only_when_installed() {
        let mut i = base(Os::MacOs);
        assert!(!classify(&i).can_start_xquartz());
        i.xquartz_installed = true;
        let s = classify(&i);
        assert!(s.can_start_xquartz());
        assert!(s.line().contains("start XQuartz"), "{}", s.line());
        // Linux and Windows never offer it.
        assert!(!classify(&base(Os::Linux)).can_start_xquartz());
    }

    /// Fresh XQuartz install (PR #50 live test): XQuartz runs, `/tmp/.X11-unix/X0` is ours, DISPLAY isn't set.
    #[test]
    fn macos_without_display_uses_the_users_running_socket() {
        let mut i = base(Os::MacOs);
        i.xquartz_installed = true;
        i.user_socket = Some(0);
        i.socket_exists = Some(true);
        let s = classify(&i);
        assert_eq!(kind(&s), Some(ServerKind::XQuartz));
        let d = s.display().expect("available");
        assert_eq!(d.raw, ":0");
        assert_eq!(d.number, 0);
        assert!(
            matches!(&d.target, XTarget::Unix { path, abstract_too: false } if path == Path::new("/tmp/.X11-unix/X0"))
        );
        // It runs now: not "starts on first use".
        assert_eq!(s.line(), "XQuartz at :0");
        assert!(!s.can_start_xquartz());
        // A set DISPLAY always wins over the socket scan.
        i.display = Some("/private/tmp/com.apple.launchd.abc/org.xquartz:0".into());
        i.user_socket = Some(3);
        assert_eq!(
            classify(&i).display().unwrap().raw,
            i.display.clone().unwrap()
        );
        // Not on Linux: there DISPLAY unset means no graphical session.
        let mut l = base(Os::Linux);
        l.user_socket = Some(0);
        assert!(matches!(classify(&l), X11Status::Unavailable { .. }));
    }

    #[cfg(unix)]
    #[test]
    fn user_socket_picks_the_lowest_live_socket_this_user_owns() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let me = my_uid();
        assert_eq!(user_socket(d, me, true), None, "empty folder");
        assert_eq!(user_socket(&d.join("missing"), me, true), None);
        // Not sockets, or not display names: ignored. Junk names can't hide a socket (it is probed by name).
        std::fs::write(d.join("X0"), b"").unwrap();
        std::fs::write(d.join("Xabc"), b"").unwrap();
        for k in 0..300 {
            std::fs::write(d.join(format!("junk{k}")), b"").unwrap();
        }
        let _l5 = std::os::unix::net::UnixListener::bind(d.join("X5")).unwrap();
        let _lx = std::os::unix::net::UnixListener::bind(d.join("Y1")).unwrap();
        // `X03` isn't display 3.
        let _l03 = std::os::unix::net::UnixListener::bind(d.join("X03")).unwrap();
        // A link named X1 to our own socket is still not used: links are never followed.
        std::os::unix::fs::symlink(d.join("X5"), d.join("X1")).unwrap();
        // A stale socket (its server is gone) is skipped when probing, like a crashed XQuartz's.
        drop(std::os::unix::net::UnixListener::bind(d.join("X2")).unwrap());
        assert_eq!(
            user_socket(d, me, false),
            Some(2),
            "unprobed: any socket of ours"
        );
        assert_eq!(user_socket(d, me, true), Some(5), "probed: the live one");
        // Another user's socket is never used (the ownership check).
        assert_eq!(user_socket(d, me.wrapping_add(1), true), None);
    }

    #[test]
    fn linux() {
        let mut i = base(Os::Linux);
        let none = classify(&i).line();
        assert!(
            none.contains("DISPLAY isn't set") && none.contains("start MyXterm from the desktop")
        );
        i.wayland_display = Some("wayland-0".into());
        let none = classify(&i).line();
        assert!(none.contains("without XWayland"), "{none}");
        i.wsl = true;
        assert!(classify(&i).line().contains("WSL without WSLg"));
        (i.wsl, i.wayland_display) = (false, None);
        i.display = Some(":0".into());
        i.socket_exists = Some(true);
        assert_eq!(kind(&classify(&i)), Some(ServerKind::Xorg));
        i.wayland_display = Some("wayland-0".into());
        assert_eq!(kind(&classify(&i)), Some(ServerKind::XWayland));
        i.wsl = true;
        i.wslg_dir = true;
        assert_eq!(kind(&classify(&i)), Some(ServerKind::WslG));
        // Abstract sockets: a missing file isn't proof; the connect decides.
        i.socket_exists = Some(false);
        assert!(matches!(
            classify(&i),
            X11Status::Available { assumed: true, .. }
        ));
        i.display = Some("far.example:0".into());
        let s = classify(&i);
        assert_eq!(kind(&s), Some(ServerKind::Remote));
        assert!(s.line().contains("unencrypted"));
        i.display = Some("bad::0".into());
        assert!(matches!(classify(&i), X11Status::Unavailable { .. }));
    }

    #[test]
    fn windows() {
        let mut i = base(Os::Windows);
        let s = classify(&i);
        assert_eq!(kind(&s), Some(ServerKind::WindowsServer));
        assert!(s.line().contains("not checked"));
        assert_eq!(s.display().unwrap().raw, WINDOWS_DEFAULT);
        i.tcp_open = Some(false);
        assert!(classify(&i).line().contains("start VcXsrv"));
        i.tcp_open = Some(true);
        i.display = Some(":1".into());
        let s = classify(&i);
        assert_eq!(kind(&s), Some(ServerKind::WindowsServer));
        assert!(!s.line().contains("not checked"));
        // WSLg is never suggested for a native Windows program.
        assert!(!classify(&base(Os::Windows)).line().contains("WSLg"));
    }

    #[test]
    fn the_typed_reason_of_each_case() {
        let why = |i: &Inputs| match classify(i) {
            X11Status::Unavailable { why, .. } => Some(why),
            X11Status::Available { .. } => None,
        };
        let mut m = base(Os::MacOs);
        assert_eq!(why(&m), Some(X11Why::NoServer), "nothing installed");
        m.display = Some("/private/tmp/com.apple.launchd.abc/org.xquartz:0".into());
        m.socket_exists = Some(false);
        assert_eq!(
            why(&m),
            Some(X11Why::NoServer),
            "a DISPLAY nothing is behind"
        );
        m.xquartz_installed = true;
        assert_eq!(why(&m), Some(X11Why::Other));
        m.display = None;
        assert_eq!(why(&m), Some(X11Why::XQuartzStopped));

        let mut w = base(Os::Windows);
        w.tcp_open = Some(false);
        assert_eq!(why(&w), Some(X11Why::NoServer));
        w.windows_server_installed = true;
        assert_eq!(why(&w), Some(X11Why::Other), "installed, not started");
        w.windows_server_installed = false;
        w.display = Some("far.example:0".into());
        assert_eq!(why(&w), Some(X11Why::Other), "another computer's server");
        w.display = Some("bad::0".into());
        assert_eq!(why(&w), Some(X11Why::Other));

        let mut l = base(Os::Linux);
        assert_eq!(why(&l), Some(X11Why::Other), "Linux: no offer");
        l.display = Some("localhost:10".into());
        l.tcp_open = Some(false);
        assert_eq!(why(&l), Some(X11Why::Other));
    }

    #[test]
    fn only_socket_directories_are_statted() {
        assert!(safe_to_stat(Path::new("/tmp/.X11-unix/X0")));
        assert!(safe_to_stat(Path::new(
            "/private/tmp/com.apple.launchd.x/org.xquartz:0"
        )));
        assert!(!safe_to_stat(Path::new("/net/server/x:0")));
        assert!(!safe_to_stat(Path::new("/tmp/.X11-unix/../../net/x")));
    }
}
