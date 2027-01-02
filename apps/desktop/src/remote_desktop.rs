//! RDP and VNC sessions opened in the system client (SESS-111). MyXterm doesn't embed a viewer yet (PROTO-003/004).
//!
//! What runs, per OS (picked by [`plan`], a pure function so every OS's argv is unit-tested everywhere):
//! - **RDP** · macOS: a generated `.rdp` file opened with `/usr/bin/open` (Microsoft's Windows App or the older
//!   Remote Desktop app handles it); Homebrew `sdl-freerdp`/`xfreerdp` when no Microsoft app is installed.
//!   Windows: `mstsc.exe <file.rdp> /v:host:port`. Linux: Remmina (`remmina -c rdp://…`, it has a password dialog),
//!   else FreeRDP (`sdl-freerdp3`, `sdl-freerdp`, `xfreerdp3`, `xfreerdp`: `/v:host:port /u:user`, `/cert:tofu` only
//!   when the session ticks it).
//! - **VNC** · macOS: `open vnc://host:port` (Screen Sharing, or the user's default VNC app). Windows: TigerVNC,
//!   RealVNC, TightVNC, UltraVNC or TurboVNC from Program Files or `PATH` (`host::port`). Linux: `vncviewer host::port`, else
//!   Remmina.
//!
//! Security: every program gets a structured argument vector (never a shell). Host and port are validated as for SSH
//! ([`crate::connect`]); the user name by [`valid_desktop_user`] (a Windows name may hold spaces and any letters), so
//! no value can start with `-` or carry a newline into the `.rdp` file. There is no
//! password anywhere in this module: the client asks for it. The `.rdp` file is written into a private directory
//! (0700, the file 0600 on Unix), holds only address, user name and screen mode, and is deleted after launch.

use myxterm_l10n::tr;
use myxterm_sessions::{Entry, Kind, RDP_PORT, RdpGateway, VNC_PORT};
use myxterm_spawn_lock::SpawnAlone as _;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

impl Os {
    pub const fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Rdp,
    Vnc,
}

impl Protocol {
    pub fn name(self) -> &'static str {
        match self {
            Protocol::Rdp => "RDP",
            Protocol::Vnc => "VNC",
        }
    }
}

/// A validated RDP/VNC destination. Deliberately has no password field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub fullscreen: bool,
    pub cert_tofu: bool,
    /// RDP: the Remote Desktop Gateway (PROTO-106). A client that can't be told about it isn't started.
    pub gateway: Option<RdpGateway>,
}

impl Target {
    /// `host:port`, IPv6 in brackets.
    pub fn address(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The same session, reached at `127.0.0.1:port` (the local end of an SSH tunnel).
    pub fn through_local_port(&self, port: u16) -> Target {
        Target {
            host: "127.0.0.1".into(),
            port,
            ..self.clone()
        }
    }

    /// `rdp://[user@]host:port` / `vnc://…` (Remmina, macOS Screen Sharing). The user is percent-encoded.
    fn url(&self) -> String {
        let scheme = match self.protocol {
            Protocol::Rdp => "rdp",
            Protocol::Vnc => "vnc",
        };
        let user = self
            .user
            .as_deref()
            .map(|u| format!("{}@", percent_encode(u)))
            .unwrap_or_default();
        let host = if self.host.contains(':') {
            format!("[{}]", self.host.replace('%', "%25"))
        } else {
            self.host.clone()
        };
        format!("{scheme}://{user}{host}:{}", self.port)
    }

    /// `host::port`, the VNC viewers' "port, not display number" form.
    fn vnc_address(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]::{}", self.host, self.port)
        } else {
            format!("{}::{}", self.host, self.port)
        }
    }
}

fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// Characters Windows forbids in a user name (they would also break a client's command line or `.rdp` line).
const FORBIDDEN_IN_DESKTOP_USER: &[char] = &[
    '"', '/', '[', ']', ':', ';', '|', '=', ',', '+', '*', '?', '<', '>',
];

/// Invisible characters that could make a user name look like another one in the identity strip, or end a line.
pub(crate) fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// An RDP/VNC user name, checked after trimming. It names a Windows (or VNC server) account, so the SSH rules of
/// [`crate::connect::valid_user`] don't apply: spaces, any letters (`Иван Петров`), apostrophes, `user@domain`
/// (UPN) and one `DOMAIN\user` (`.\user` for a local account) are fine. At most 256 characters; no control or
/// invisible characters (a `.rdp` line or the identity strip can't be split or faked); none of
/// `" / [ ] : ; | = , + * ? < >`; no leading `-` (never read as an option by a client).
pub(crate) fn valid_desktop_user(u: &str) -> bool {
    let u = u.trim();
    if u.is_empty() || u.chars().count() > 256 || u.starts_with('-') {
        return false;
    }
    if u.chars()
        .any(|c| c.is_control() || invisible(c) || FORBIDDEN_IN_DESKTOP_USER.contains(&c))
    {
        return false;
    }
    match u.split_once('\\') {
        None => true,
        Some((domain, name)) => {
            !domain.trim().is_empty() && !name.trim().is_empty() && !name.contains('\\')
        }
    }
}

/// The validated target of a saved RDP/VNC session; the error names the field.
pub fn target(e: &Entry) -> Result<Target, String> {
    crate::connect::seen_once(e)?;
    checked(e)
}

/// [`target`] for the session editor, which connects to nothing.
pub(crate) fn checked(e: &Entry) -> Result<Target, String> {
    let protocol = match e.kind {
        Kind::Rdp => Protocol::Rdp,
        Kind::Vnc => Protocol::Vnc,
        Kind::Ssh
        | Kind::Local
        | Kind::Serial
        | Kind::Telnet
        | Kind::Rlogin
        | Kind::Mosh
        | Kind::Web
        | Kind::Ftp
        | Kind::S3 => {
            return Err(tr!("not a remote desktop session").into());
        }
    };
    let host = e.host.trim();
    if host.is_empty() {
        return Err(tr!("host is required").into());
    }
    if !crate::connect::valid_host(host) {
        return Err(tr!("invalid host `{host}`", host = host));
    }
    // Checked and kept trimmed (the editor and the RDP tab trim it too); an all-blank name means none.
    let user = match e.user.as_deref().map(str::trim) {
        Some("") | None => None,
        Some(u) if valid_desktop_user(u) => Some(u.to_string()),
        Some(u) => {
            return Err(tr!("invalid user name `{user}`", user = u.escape_debug()));
        }
    };
    if e.port == Some(0) {
        return Err(tr!("port must be 1–65535").into());
    }
    if let Some(v) = e.desktop.tunnel_via.as_deref()
        && (v.trim().is_empty() || v.chars().any(char::is_control))
    {
        return Err(tr!("tunnel: pick a saved SSH session").into());
    }
    let gateway = e
        .desktop
        .gateway
        .clone()
        .filter(|_| protocol == Protocol::Rdp);
    if let Some(g) = &gateway {
        if e.desktop.tunnel_via.is_some() {
            return Err(tr!("it has an SSH tunnel and a Remote Desktop Gateway, and only one of them can be used").into());
        }
        if g.validate().is_err() || !g.user.as_deref().is_none_or(valid_desktop_user) {
            return Err(tr!("The gateway's address, port or user name can't be used.").into());
        }
    }
    Ok(Target {
        protocol,
        host: host.to_string(),
        port: e.port.unwrap_or(match protocol {
            Protocol::Rdp => RDP_PORT,
            Protocol::Vnc => VNC_PORT,
        }),
        user,
        fullscreen: e.desktop.fullscreen,
        cert_tofu: e.desktop.cert_tofu,
        gateway,
    })
}

/// Content of the temporary `.rdp` file: address, user name, screen mode and the gateway only (CRLF; the user name as typed, spaces
/// included: a `.rdp` value runs to the end of its line). Never a password. Written by [`rdp_file_bytes`].
pub fn rdp_file(t: &Target) -> String {
    // l10n: not-ui the .rdp file's own text
    let mut s = format!("full address:s:{}\r\n", t.address());
    if let Some(u) = &t.user {
        s.push_str(&format!("username:s:{u}\r\n"));
    }
    s.push_str(&format!(
        // l10n: not-ui the .rdp file's own text
        "screen mode id:i:{}\r\n",
        if t.fullscreen { 2 } else { 1 }
    ));
    if let Some(g) = &t.gateway {
        // Always this gateway (1), with these settings and not the computer's own (1); one question for both sign-ins
        // only where the person chose the same user for both.
        s.push_str(&format!(
            // l10n: not-ui the .rdp file's own text
            "gatewayhostname:s:{}\r\ngatewayusagemethod:i:1\r\ngatewayprofileusagemethod:i:1\r\npromptcredentialonce:i:{}\r\n",
            g.address(),
            u8::from(g.same_user)
        ));
    }
    s
}

/// The bytes of the `.rdp` file for `os`. ASCII content is written as is everywhere (unchanged). A non-ASCII user
/// name (`Иван Петров`) is UTF-8 on macOS and Linux, and on Windows UTF-16LE with a byte-order mark, the encoding
/// mstsc saves `.rdp` files in: plain bytes would be read in the ANSI code page and garble the name.
pub fn rdp_file_bytes(os: Os, content: &str) -> Vec<u8> {
    if os != Os::Windows || content.is_ascii() {
        return content.as_bytes().to_vec();
    }
    let mut b = vec![0xFF, 0xFE];
    for unit in content.encode_utf16() {
        b.extend_from_slice(&unit.to_le_bytes());
    }
    b
}

/// Settings › Remote desktop › VNC viewer program (issue #362, Fable M10): the full path of a VNC viewer to use instead
/// of the ones MyXterm looks for (a portable TigerVNC, for example). App-wide only, set from Settings: never from a
/// session file or an import. Empty: look for one as before.
static VNC_VIEWER: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Sets the VNC viewer program (see [`VNC_VIEWER`]); only a path [`check_viewer`] accepts, or empty.
pub(crate) fn set_vnc_viewer(path: &str) {
    *VNC_VIEWER.lock().unwrap_or_else(|e| e.into_inner()) = path.trim().to_string();
}

/// The VNC viewer program from Settings; empty when none is set.
pub(crate) fn vnc_viewer() -> String {
    VNC_VIEWER.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether `path` is an existing regular file (links followed), on this machine.
pub(crate) fn is_regular_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

/// TurboVNC for Windows (issue #422) has no viewer `.exe`: its `vncviewer.bat` starts the Java viewer with the Java
/// that comes with it. MyXterm never runs the batch file (that needs `cmd.exe`): it starts that Java itself.
struct TurboVnc {
    /// `<folder>\\java\\jre\\bin\\javaw.exe`, which opens no console window.
    java: String,
    /// `<folder>\\java`.
    lib: String,
}

impl TurboVnc {
    fn in_folder(folder: &str) -> Self {
        let lib = format!("{}\\java", folder.trim_end_matches(['\\', '/']));
        TurboVnc {
            java: format!("{lib}\\jre\\bin\\javaw.exe"),
            lib,
        }
    }

    /// The TurboVNC a path from Settings belongs to: its `vncviewer.bat`, or the `javaw.exe` in it. By name only.
    fn of_path(text: &str) -> Option<Self> {
        let path = text.replace('/', "\\");
        let lower = path.to_ascii_lowercase();
        ["\\vncviewer.bat", "\\java\\jre\\bin\\javaw.exe"]
            .into_iter()
            .find(|end| lower.ends_with(end))
            .map(|end| Self::in_folder(&path[..path.len() - end.len()]))
    }

    fn jar(&self) -> String {
        format!("{}\\VncViewer.jar", self.lib)
    }

    fn installed(&self, regular_file: &dyn Fn(&Path) -> bool) -> bool {
        regular_file(Path::new(&self.java)) && regular_file(Path::new(&self.jar()))
    }

    /// What its `vncviewer.bat` passes, then the address. The batch file also puts `java\\jre\\bin` on `PATH` for
    /// `jawt.dll`; Windows looks in the folder of the started program first, and that is the same one.
    fn args(&self, address: String) -> Vec<String> {
        vec![
            "-Dsun.java2d.d3d=false".into(),
            format!("-Djava.library.path={}", self.lib),
            "-jar".into(),
            self.jar(),
            "-reqarch".into(),
            "amd64".into(),
            address,
        ]
    }
}

/// Checks a VNC viewer program path (Fable M10): absolute, an existing regular file, and on Windows a `.exe` (never a
/// `.bat`, `.cmd`, `.ps1` or `.lnk`: those run through another program). TurboVNC's `vncviewer.bat` names its folder
/// and is never run itself ([`TurboVnc`]). No arguments: MyXterm gives the viewer only
/// the address. `Ok(None)`: empty, look for a viewer as before.
pub(crate) fn check_viewer(
    text: &str,
    os: Os,
    regular_file: &dyn Fn(&Path) -> bool,
) -> Result<Option<PathBuf>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.chars().any(|c| c.is_control() || invisible(c)) {
        return Err(tr!("the path has a control or invisible character").into());
    }
    let absolute = match os {
        Os::Windows => {
            let b = text.as_bytes();
            b.len() > 3
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && matches!(b[2], b'\\' | b'/')
        }
        Os::Mac | Os::Linux => text.starts_with('/'),
    };
    if !absolute {
        return Err(match os {
            Os::Windows => {
                tr!("give the full path, starting with the drive (C:\\…\\vncviewer.exe)").into()
            }
            _ => tr!("give the full path, starting with /").into(),
        });
    }
    let turbo = (os == Os::Windows)
        .then(|| TurboVnc::of_path(text))
        .flatten()
        .filter(|t| t.installed(regular_file));
    if os == Os::Windows
        && turbo.is_none()
        && !Path::new(text)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return Err(tr!("on Windows the viewer must be an .exe program").into());
    }
    let path = PathBuf::from(text);
    if !regular_file(&path) {
        return Err(match os {
            Os::Mac => tr!(
                "no program at that path (for an app, choose the program in its Contents/MacOS folder)"
            )
            .into(),
            _ => tr!("no program at that path").into(),
        });
    }
    Ok(Some(path))
}

/// The launch of the VNC viewer program from Settings: checked again now (Fable M10.3), given the address only, and
/// named with its path in the launch note (M10.5). Never a password.
fn custom_vnc_viewer(os: Os, t: &Target, text: &str, probe: &Probe) -> Result<Launch, LaunchError> {
    let program = check_viewer(text, os, probe.regular_file)
        .map_err(|why| {
            LaunchError::Failed(tr!(
                "the VNC viewer program in Settings can't be used: {why}. Change it in Settings › Remote desktop.",
                why = why
            ))
        })?
        .ok_or(LaunchError::NoClient {
            os,
            protocol: t.protocol,
        })?;
    let address = t.vnc_address();
    // `target` already refuses a host that starts with `-`; checked here too, so it can never be read as an option.
    if address.starts_with('-') {
        return Err(LaunchError::Failed(tr!(
            "invalid host `{host}`",
            host = t.host
        )));
    }
    let turbo = (os == Os::Windows)
        .then(|| TurboVnc::of_path(&program.to_string_lossy()))
        .flatten()
        .filter(|t| t.installed(probe.regular_file));
    let client = tr!(
        "the VNC viewer from Settings ({path})",
        path = program.display()
    );
    let (program, args) = match turbo {
        Some(t) => (PathBuf::from(&t.java), t.args(address)),
        None => (program, vec![address]),
    };
    Ok(Launch {
        client,
        program,
        args,
        rdp_file: None,
        hands_off: false,
    })
}

/// What [`plan`] may look at: lookups are injected so the plan is pure and testable for every OS.
pub struct Probe<'a> {
    /// A program on `PATH` (or the usual install dirs); `name` without `.exe`.
    pub on_path: &'a dyn Fn(&str) -> Option<PathBuf>,
    /// Whether a file or app bundle exists.
    pub exists: &'a dyn Fn(&Path) -> bool,
    /// Windows `%ProgramFiles%` directories.
    pub program_files: Vec<PathBuf>,
    /// Windows `System32`.
    pub system32: Option<PathBuf>,
    /// macOS application folders (`/Applications`, `~/Applications`).
    pub app_dirs: Vec<PathBuf>,
    /// Settings › VNC viewer program as set (empty: none), checked by [`plan`] at every launch.
    pub vnc_viewer: String,
    /// Whether a path is an existing regular file.
    pub regular_file: &'a dyn Fn(&Path) -> bool,
}

impl Probe<'static> {
    /// The real machine.
    pub fn system() -> Probe<'static> {
        let mut app_dirs = vec![PathBuf::from("/Applications")];
        if let Some(h) = crate::platform::home_dir() {
            // l10n: not-ui program, app and folder names, kept as they are
            app_dirs.push(h.join("Applications"));
        }
        fn exists(p: &Path) -> bool {
            p.exists()
        }
        Probe {
            on_path: &crate::platform::find_program,
            exists: &exists,
            program_files: crate::platform::program_files(),
            system32: crate::platform::system32(),
            app_dirs,
            vnc_viewer: vnc_viewer(),
            regular_file: &is_regular_file,
        }
    }
}

/// One client launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// Shown to the user: "Windows App", "Remote Desktop Connection", "xfreerdp" … (a program's own name, or words in
    /// the language shown).
    pub client: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Write this `.rdp` content to the path given to [`plan`] before starting the program.
    pub rdp_file: Option<String>,
    /// The program hands the session to another app and exits at once (`open`): wait for its status.
    pub hands_off: bool,
}

/// Where to get a client when none is installed.
pub const MAC_RDP_CLIENT_URL: &str = "https://apps.apple.com/app/windows-app/id1295203466";

/// Why a launch didn't happen. "No client on this computer" is its own kind, so the caller never has to compare the
/// words of a message (which are translated) to know it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchError {
    /// No client for `protocol` is installed on `os`.
    NoClient { os: Os, protocol: Protocol },
    /// Any other reason, in words.
    Failed(String),
}

impl LaunchError {
    /// Whether this is the "no client on this computer" error (the only failure the built-in tab can replace).
    pub fn is_no_client(&self, os: Os, p: Protocol) -> bool {
        matches!(self, LaunchError::NoClient { os: o, protocol } if *o == os && *protocol == p)
    }
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LaunchError::NoClient { os, protocol } => f.write_str(&no_client(*os, *protocol)),
            LaunchError::Failed(m) => f.write_str(m),
        }
    }
}

impl From<String> for LaunchError {
    fn from(m: String) -> Self {
        LaunchError::Failed(m)
    }
}

impl From<&str> for LaunchError {
    fn from(m: &str) -> Self {
        LaunchError::Failed(m.to_string())
    }
}

fn no_client(os: Os, p: Protocol) -> String {
    match (os, p) {
        (Os::Mac, Protocol::Rdp) => tr!(
            "No app on this Mac opens .rdp files. Install Microsoft's Windows App: {url}",
            url = MAC_RDP_CLIENT_URL
        ),
        (Os::Mac, Protocol::Vnc) => tr!(
            "Screen Sharing wasn't found; it ships with macOS in /System/Applications/Utilities."
        )
        .into(),
        (Os::Windows, Protocol::Rdp) => {
            tr!("Remote Desktop Connection (mstsc.exe) wasn't found in System32.").into()
        }
        (Os::Windows, Protocol::Vnc) => {
            tr!("No VNC viewer found. Install TigerVNC (https://tigervnc.org) or RealVNC Viewer.")
                .into()
        }
        (Os::Linux, Protocol::Rdp) => {
            tr!("No RDP client found. Install Remmina or FreeRDP (e.g. sudo apt install remmina).")
                .into()
        }
        (Os::Linux, Protocol::Vnc) => {
            tr!("No VNC viewer found. Install TigerVNC (tigervnc-viewer) or Remmina.").into()
        }
    }
}

fn freerdp_args(t: &Target) -> Vec<String> {
    let mut args = vec![format!("/v:{}", t.address())];
    if let Some(u) = &t.user {
        args.push(format!("/u:{u}"));
    }
    if t.fullscreen {
        args.push("/f".into());
    }
    if t.cert_tofu {
        args.push("/cert:tofu".into());
    }
    args
}

const FREERDP: [&str; 4] = ["sdl-freerdp3", "sdl-freerdp", "xfreerdp3", "xfreerdp"];

fn freerdp(t: &Target, probe: &Probe) -> Option<Launch> {
    FREERDP.iter().find_map(|name| {
        (probe.on_path)(name).map(|program| Launch {
            client: (*name).to_string(),
            program,
            args: freerdp_args(t),
            rdp_file: None,
            hands_off: false,
        })
    })
}

fn remmina(t: &Target, probe: &Probe) -> Option<Launch> {
    (probe.on_path)("remmina").map(|program| Launch {
        // l10n: not-ui program, app and folder names, kept as they are
        client: "Remmina".into(),
        program,
        args: vec!["-c".into(), t.url()],
        rdp_file: None,
        hands_off: false,
    })
}

/// Whether [`plan`] finds a system RDP client here. With none, an RDP session left on "As in Settings" opens in a
/// MyXterm tab when the helper is installed (a fresh Linux install has no Remmina/FreeRDP), instead of an error.
/// macOS always has a fallback (`open` reports a missing `.rdp` handler itself), so this is `true` there.
pub fn rdp_client_available(os: Os, probe: &Probe) -> bool {
    let t = Target {
        protocol: Protocol::Rdp,
        host: "localhost".into(),
        port: 3389,
        user: None,
        fullscreen: false,
        cert_tofu: false,
        gateway: None,
    };
    plan(os, &t, probe, Path::new("probe.rdp")).is_ok()
}

/// Picks the client and builds its argument vector. `rdp_path` is where the caller will write the `.rdp` file.
pub fn plan(os: Os, t: &Target, probe: &Probe, rdp_path: &Path) -> Result<Launch, LaunchError> {
    if t.protocol == Protocol::Vnc && !probe.vnc_viewer.trim().is_empty() {
        return custom_vnc_viewer(os, t, &probe.vnc_viewer, probe);
    }
    let open = PathBuf::from(crate::platform::OPEN);
    match (os, t.protocol) {
        (Os::Mac, Protocol::Rdp) => {
            // l10n: not-ui program, app and folder names, kept as they are
            let ms_app = ["Windows App.app", "Microsoft Remote Desktop.app"]
                .iter()
                .find(|app| probe.app_dirs.iter().any(|d| (probe.exists)(&d.join(app))));
            if ms_app.is_none()
                && t.gateway.is_none()
                && let Some(l) = freerdp(t, probe)
            {
                return Ok(l);
            }
            // Without a Microsoft app another .rdp handler may still be registered; `open` reports if none is.
            Ok(Launch {
                client: ms_app
                    .map_or_else(
                        || tr!("the default RDP app"),
                        |a| a.trim_end_matches(".app"),
                    )
                    .into(),
                program: open,
                args: vec![rdp_path.to_string_lossy().into_owned()],
                rdp_file: Some(rdp_file(t)),
                hands_off: true,
            })
        }
        (Os::Mac, Protocol::Vnc) => Ok(Launch {
            // l10n: not-ui program, app and folder names, kept as they are
            client: "Screen Sharing".into(),
            program: open,
            args: vec![t.url()],
            rdp_file: None,
            hands_off: true,
        }),
        (Os::Windows, Protocol::Rdp) => {
            let program = probe
                .system32
                .as_ref()
                .map(|d| d.join("mstsc.exe"))
                .filter(|p| (probe.exists)(p))
                .ok_or(LaunchError::NoClient {
                    os,
                    protocol: t.protocol,
                })?;
            Ok(Launch {
                // l10n: not-ui program, app and folder names, kept as they are
                client: "Remote Desktop Connection".into(),
                program,
                args: vec![
                    rdp_path.to_string_lossy().into_owned(),
                    format!("/v:{}", t.address()),
                ],
                rdp_file: Some(rdp_file(t)),
                hands_off: false,
            })
        }
        (Os::Windows, Protocol::Vnc) => {
            const VIEWERS: [(&str, &str); 4] = [
                ("TigerVNC", "TigerVNC\\vncviewer.exe"),
                // l10n: not-ui program, app and folder names, kept as they are
                ("RealVNC Viewer", "RealVNC\\VNC Viewer\\vncviewer.exe"),
                ("TightVNC", "TightVNC\\tvnviewer.exe"),
                // l10n: not-ui program, app and folder names, kept as they are
                ("UltraVNC", "uvnc bvba\\UltraVNC\\vncviewer.exe"),
            ];
            let installed = VIEWERS.iter().find_map(|(name, rel)| {
                probe
                    .program_files
                    .iter()
                    .map(|d| d.join(rel))
                    .find(|p| (probe.exists)(p))
                    .map(|p| (name.to_string(), p))
            });
            let address = t.vnc_address();
            let turbo = || {
                probe
                    .program_files
                    .iter()
                    .map(|d| TurboVnc::in_folder(&format!("{}\\TurboVNC", d.display())))
                    .find(|t| t.installed(probe.exists))
            };
            let found = installed
                .or_else(|| (probe.on_path)("vncviewer").map(|p| ("vncviewer".into(), p)))
                .or_else(|| (probe.on_path)("tvnviewer").map(|p| ("TightVNC".into(), p)))
                .map(|(name, p)| (name, p, vec![address.clone()]))
                .or_else(|| {
                    turbo().map(|t| {
                        (
                            "TurboVNC".to_string(),
                            PathBuf::from(&t.java),
                            t.args(address.clone()),
                        )
                    })
                })
                .ok_or(LaunchError::NoClient {
                    os,
                    protocol: t.protocol,
                })?;
            Ok(Launch {
                client: found.0,
                program: found.1,
                args: found.2,
                rdp_file: None,
                hands_off: false,
            })
        }
        // They would connect without it, maybe to another computer of that name.
        (Os::Linux, Protocol::Rdp) if t.gateway.is_some() => Err(tr!(
            "MyXterm can't tell Remmina or FreeRDP about the session's Remote Desktop Gateway. Open it in a MyXterm tab."
        )
        .into()),
        (Os::Linux, Protocol::Rdp) => {
            remmina(t, probe)
                .or_else(|| freerdp(t, probe))
                .ok_or(LaunchError::NoClient {
                    os,
                    protocol: t.protocol,
                })
        }
        (Os::Linux, Protocol::Vnc) => (probe.on_path)("vncviewer")
            .map(|program| Launch {
                client: "vncviewer".into(),
                program,
                args: vec![t.vnc_address()],
                rdp_file: None,
                hands_off: false,
            })
            .or_else(|| remmina(t, probe))
            .ok_or(LaunchError::NoClient {
                os,
                protocol: t.protocol,
            }),
    }
}

/// Where one launch's `.rdp` file goes: its own fresh folder in the private directory, and the file named after the
/// session, because Windows App and mstsc title the remote window with the file name ("win-lab", not
/// "myxterm-18ec…-0"). The folder is created by [`write_private`].
pub fn rdp_path(dir: &Path, session_name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!(
        "myxterm-{nanos:x}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ))
    .join(format!("{}.rdp", rdp_file_stem(session_name)))
}

/// A session name as one plain file name on every OS: letters, digits, space, `.`, `_`, `-`; anything else becomes
/// `-`; no leading dot or dash; at most 64 characters; "Remote desktop" when nothing is left.
fn rdp_file_stem(name: &str) -> String {
    let mapped: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    let stem = mapped
        .trim_start_matches(['.', '-', ' '])
        .trim_end_matches(['.', ' ']);
    if stem.is_empty() {
        "Remote desktop".into() // l10n: not-ui a file name: English in every language
    } else {
        stem.into()
    }
}

/// Creates `path` (never overwrites; 0600 on Unix) with `content`.
pub fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        #[cfg(unix)]
        let b = {
            use std::os::unix::fs::DirBuilderExt;
            let mut b = std::fs::DirBuilder::new();
            b.mode(0o700);
            b
        };
        #[cfg(not(unix))]
        let b = std::fs::DirBuilder::new();
        match b.create(parent) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path)?;
    f.write_all(content)?;
    f.sync_all()
}

/// Deletes `.rdp` files older than `age` in `dir` (left behind if MyXterm quit before its delayed delete ran).
pub fn sweep(dir: &Path, age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let Some(name) = p.file_name().and_then(|f| f.to_str()) else {
            continue;
        };
        if !name.starts_with("myxterm-") {
            continue;
        }
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|el| el >= age);
        if !old {
            continue;
        }
        match e.file_type() {
            // A launch folder: only its .rdp files, then the folder if that left it empty.
            Ok(t) if t.is_dir() => remove_launch_folder(&p),
            // Files from before launch folders existed.
            Ok(t) if t.is_file() && name.ends_with(".rdp") => {
                let _ = std::fs::remove_file(&p);
            }
            _ => {}
        }
    }
}

/// Removes the `.rdp` files in one launch folder, then the folder itself if it is empty. Never follows links and
/// never removes anything else.
fn remove_launch_folder(folder: &Path) {
    if let Ok(files) = std::fs::read_dir(folder) {
        for f in files.flatten() {
            let is_rdp = f.file_type().is_ok_and(|t| t.is_file())
                && f.path().extension().is_some_and(|x| x == "rdp");
            if is_rdp {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
    let _ = std::fs::remove_dir(folder);
}

/// Seconds after launch at which the `.rdp` file is deleted (the client has read it by then).
pub const RDP_FILE_LIFETIME: std::time::Duration = std::time::Duration::from_secs(20);

/// How a launched client ended, reported by its watcher thread.
#[derive(Debug, Clone)]
pub struct ClientExit {
    pub client: String,
    pub success: bool,
    pub code: Option<i32>,
    /// Exited within [`QUICK_EXIT`]: most likely a failure to connect, worth reporting.
    pub quick: bool,
    /// Last stderr lines (control characters replaced), bounded.
    pub tail: String,
}

pub const QUICK_EXIT: std::time::Duration = std::time::Duration::from_secs(8);

/// Last `max` non-empty lines of `text`, control characters replaced, each line capped.
pub fn tail_lines(text: &str, max: usize) -> String {
    let lines: Vec<String> = text
        .lines()
        .map(|l| {
            l.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(200)
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|l| !l.is_empty())
        .collect();
    lines[lines.len().saturating_sub(max)..].join(" · ")
}

/// Turns `open`'s failure into the precise reason.
pub fn open_failure(stderr: &str, t: &Target) -> LaunchError {
    let s = tail_lines(stderr, 2);
    // l10n: not-ui macOS's own English message, matched in `open`'s output
    if s.contains("No application knows how to open") || s.contains("kLSApplicationNotFoundErr") {
        LaunchError::NoClient {
            os: Os::Mac,
            protocol: t.protocol,
        }
    } else if s.is_empty() {
        LaunchError::Failed(tr!("open failed").into())
    } else {
        LaunchError::Failed(tr!("open failed: {why}", why = s))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Launcher: the app-side state (tunnels, PROD confirmation, outcome notices). Owned by the workspace for the life of
// the window; dropping it stops the tunnels it started.

use crate::workspace::toasts::Severity;
use gpui::{AppContext, Context, EventEmitter, Task};
use myxterm_tunnels::{
    Event as TunnelEvent, Kind as TunnelKind, RunOptions, SshVia, State, Tunnel, Tunnels, Via,
};
use std::collections::HashMap;

/// A one-line outcome for the workspace banner: "Opened … in Windows App", or the precise reason it didn't.
pub struct Notice {
    pub severity: crate::workspace::toasts::Severity,
    pub text: String,
    /// No VNC viewer could be started: out of date as soon as the viewer in Settings changes (issue #422).
    pub about_viewer: bool,
}

enum Msg {
    Tunnel(TunnelEvent),
    Exit {
        tunnel: Option<String>,
        exit: ClientExit,
    },
}

/// A launch waiting for its tunnel to come up.
struct Pending {
    target: Target,
    name: String,
    via: String,
}

pub struct Launcher {
    /// Started on first use. No control directory: these tunnels must not be touched by the Tunnels tab's
    /// orphan cleanup (ADR-0005), and they live only as long as this app.
    runner: Option<Tunnels>,
    tx: futures::channel::mpsc::UnboundedSender<Msg>,
    pending: HashMap<String, Pending>,
    /// Local port of each desktop tunnel that is starting or up.
    ports: HashMap<String, u16>,
    /// PROD session armed by a first open; the second open launches (UI_SPEC §5, like PROD multi-input).
    armed: Option<String>,
    _events: Task<()>,
}

impl EventEmitter<Notice> for Launcher {}

/// No system RDP client could open this saved session (none is installed, or no app opens `.rdp` files): the
/// workspace opens it in a MyXterm tab when the built-in engine can run, else shows `message`.
pub struct NoSystemClient {
    pub session: String,
    pub message: String,
}

impl EventEmitter<NoSystemClient> for Launcher {}

fn clean_name(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(80)
        .collect()
}

impl Launcher {
    pub fn new(cx: &mut Context<Self>) -> Launcher {
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Msg>();
        let events = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(m) = rx.next().await {
                if this.update(cx, |l, cx| l.handle(m, cx)).is_err() {
                    break;
                }
            }
        });
        Launcher {
            runner: None,
            tx,
            pending: HashMap::new(),
            ports: HashMap::new(),
            armed: None,
            _events: events,
        }
    }

    /// "Via SSH" tunnels this launcher keeps for system RDP/VNC clients (they stop when the app quits; BUG-064).
    pub fn tunnel_count(&self) -> usize {
        self.runner.as_ref().map_or(0, |r| r.running_ids().len())
    }

    /// A problem: stays a banner until dismissed. The call site decides, never the wording (it is translated).
    fn warn(&self, text: String, cx: &mut Context<Self>) {
        cx.emit(Notice {
            severity: Severity::Warning,
            text,
            about_viewer: false,
        });
    }

    /// A confirmation or progress note: a short-lived toast.
    fn info(&self, text: String, cx: &mut Context<Self>) {
        cx.emit(Notice {
            severity: Severity::Info,
            text,
            about_viewer: false,
        });
    }

    /// Opens a saved RDP/VNC session. `via`: the saved session named by `desktop.tunnel_via`, resolved by the
    /// caller (`None` when it no longer exists).
    ///
    /// `tab_fallback`: when no system RDP client exists, emit [`NoSystemClient`] instead of the error notice (the
    /// caller then opens the built-in tab). Off when the request came from an RDP tab itself.
    pub fn open(
        &mut self,
        e: &Entry,
        via: Option<&Entry>,
        tab_fallback: bool,
        cx: &mut Context<Self>,
    ) {
        let name = clean_name(&e.name);
        let t = match target(e) {
            Ok(t) => t,
            Err(m) => {
                return self.warn(
                    tr!(
                        "Can't open \"{name}\": {m}. Edit the session.",
                        name = name,
                        m = m
                    ),
                    cx,
                );
            }
        };
        let prod = launch_is_prod(e, via, t.protocol);
        if prod && self.armed.as_deref() != Some(e.id.as_str()) {
            self.armed = Some(e.id.clone());
            return self.info(
                tr!(
                    safety,
                    "\"{name}\" is a PROD session. Open it again to launch the {protocol} client to {address}.",
                    name = name,
                    protocol = t.protocol.name(),
                    address = t.address()
                ),
                cx,
            );
        }
        self.armed = None;
        if e.desktop.tunnel_via.is_none() {
            let fallback = (tab_fallback && t.protocol == Protocol::Rdp).then(|| e.id.clone());
            return self.launch(t, name, None, fallback, cx);
        }
        match via {
            None => self.warn(
                tr!(
                    "\"{name}\": the SSH session for its tunnel no longer exists. Edit the session.",
                    name = name
                ),
                cx,
            ),
            Some(v) if v.kind != Kind::Ssh => self.warn(
                tr!(
                    "\"{name}\": its tunnel session \"{via}\" isn't an SSH session.",
                    name = name,
                    via = clean_name(&v.name)
                ),
                cx,
            ),
            Some(v) => self.tunnel(e, t, v, cx),
        }
    }

    /// Starts (or reuses) a local forward `127.0.0.1:<free port> → host:port` through `via`, then launches.
    fn tunnel(&mut self, e: &Entry, t: Target, via: &Entry, cx: &mut Context<Self>) {
        let name = clean_name(&e.name);
        let via_name = clean_name(&via.name);
        let id = format!("desktop-{}", e.id);
        let tx = self.tx.clone();
        let runner = self.runner.get_or_insert_with(|| {
            let opts = RunOptions {
                control_dir: None,
                ..RunOptions::default()
            };
            Tunnels::new(opts, move |ev| {
                let _ = tx.unbounded_send(Msg::Tunnel(ev));
            })
        });
        match runner.state(&id) {
            State::Up => {
                if let Some(&port) = self.ports.get(&id) {
                    return self.launch(
                        t.through_local_port(port),
                        name,
                        Some((id, via_name)),
                        None,
                        cx,
                    );
                }
            }
            State::Starting { .. } => {
                return self.info(
                    tr!(
                        "The SSH tunnel for \"{name}\" is still connecting…",
                        name = name
                    ),
                    cx,
                );
            }
            // The system runner never waits for the user (that is the built-in engine's tunnels, TUN-004).
            State::Failed { .. } | State::Waiting { .. } => {
                runner.stop(&id);
            }
            State::Stopped => {}
        }
        let port = match std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr())
        {
            Ok(a) => a.port(),
            Err(err) => {
                return self.warn(
                    tr!(
                        "Couldn't pick a local port for the tunnel: {err}.",
                        err = err
                    ),
                    cx,
                );
            }
        };
        let ssh = match tunnel_carrier(via) {
            Ok(s) => s,
            Err(m) => return self.warn(m, cx),
        };
        let mut tun = Tunnel::new(
            &format!("{name} ({})", t.protocol.name()),
            TunnelKind::Local,
            port,
            Via::Ssh(ssh.clone()),
        );
        tun.id = id.clone();
        tun.target_host = Some(t.host.clone());
        tun.target_port = Some(t.port);
        if let Err(err) = runner.start(&tun, &ssh) {
            return self.warn(
                tr!(
                    "Couldn't start the SSH tunnel for \"{name}\": {err}.",
                    name = name,
                    err = err
                ),
                cx,
            );
        }
        self.ports.insert(id.clone(), port);
        self.pending.insert(
            id,
            Pending {
                target: t.through_local_port(port),
                name: name.clone(),
                via: via_name.clone(),
            },
        );
        self.info(
            tr!(
                "Connecting an SSH tunnel through \"{via_name}\" for \"{name}\"…",
                via_name = via_name,
                name = name
            ),
            cx,
        );
    }

    fn stop_tunnel(&mut self, id: &str) {
        if let Some(r) = self.runner.as_mut() {
            r.stop(id);
        }
        self.ports.remove(id);
    }

    fn handle(&mut self, m: Msg, cx: &mut Context<Self>) {
        match m {
            Msg::Tunnel(TunnelEvent::State { id, state }) => match state {
                State::Up => {
                    if let Some(p) = self.pending.remove(&id) {
                        self.launch(p.target, p.name, Some((id, p.via)), None, cx);
                    }
                }
                State::Failed { reason, .. } => {
                    if let Some(p) = self.pending.remove(&id) {
                        self.stop_tunnel(&id);
                        self.warn(
                            tr!(
                                "The SSH tunnel through \"{via}\" failed: {reason}. \"{name}\" wasn't opened (tunnels sign in with keys or the SSH agent only).",
                                via = p.via,
                                reason = reason,
                                name = p.name
                            ),
                            cx,
                        );
                    }
                }
                State::Stopped => {
                    self.ports.remove(&id);
                }
                State::Starting { .. } | State::Waiting { .. } => {}
            },
            Msg::Tunnel(TunnelEvent::Log { .. }) => {}
            Msg::Exit { tunnel, exit } => {
                if let Some(id) = tunnel {
                    self.stop_tunnel(&id);
                }
                if exit.quick && !exit.success {
                    let client = exit.client;
                    let text = match (exit.code, exit.tail.is_empty()) {
                        (None, true) => tr!("{client} closed right away", client = client),
                        (Some(code), true) => tr!(
                            "{client} closed right away (exit code {code})",
                            client = client,
                            code = code
                        ),
                        (None, false) => tr!(
                            "{client} closed right away: {tail}",
                            client = client,
                            tail = exit.tail
                        ),
                        (Some(code), false) => tr!(
                            "{client} closed right away (exit code {code}): {tail}",
                            client = client,
                            code = code,
                            tail = exit.tail
                        ),
                    };
                    self.warn(text, cx);
                }
            }
        }
    }

    /// Starts the client off the UI thread and reports the outcome. `tunnel`: (tunnel id, carrier name).
    /// `fallback`: the saved session to hand back as [`NoSystemClient`] when no client exists (direct launches only:
    /// the built-in tab can't use a tunnel yet).
    fn launch(
        &mut self,
        t: Target,
        name: String,
        tunnel: Option<(String, String)>,
        fallback: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let tx = self.tx.clone();
        let tunnel_id = tunnel.as_ref().map(|(id, _)| id.clone());
        cx.spawn(async move |this, cx| {
            let port = t.port;
            let protocol = t.protocol;
            let id = tunnel_id.clone();
            let file_name = name.clone();
            let res = cx
                .background_spawn(async move { run(&t, &file_name, id, tx) })
                .await;
            let _ = this.update(cx, |l, cx| match res {
                Ok(client) => {
                    let text = match &tunnel {
                        Some((_, via)) => tr!(
                            "Opened \"{name}\" in {client} through an SSH tunnel via \"{via}\" (127.0.0.1:{port}; it closes with the client, or when MyXterm quits).",
                            name = name,
                            client = client,
                            via = via,
                            port = port
                        ),
                        None => tr!(
                            "Opened \"{name}\" in {client}.",
                            name = name,
                            client = client
                        ),
                    };
                    l.info(text, cx);
                }
                Err(m) => {
                    if let Some(id) = &tunnel_id {
                        l.stop_tunnel(id);
                    }
                    let message = tr!("Couldn't open \"{name}\": {m}", name = name, m = m);
                    match fallback {
                        Some(session) if m.is_no_client(Os::current(), protocol) => {
                            cx.emit(NoSystemClient { session, message })
                        }
                        _ => cx.emit(Notice {
                            severity: Severity::Warning,
                            text: message,
                            about_viewer: protocol == Protocol::Vnc,
                        }),
                    }
                }
            });
        })
        .detach();
    }
}

/// Plans, writes the `.rdp` file if needed, and starts the client (blocking; runs on a background thread).
fn run(
    t: &Target,
    session_name: &str,
    tunnel: Option<String>,
    tx: futures::channel::mpsc::UnboundedSender<Msg>,
) -> Result<String, LaunchError> {
    let os = Os::current();
    let dir = (t.protocol == Protocol::Rdp && os != Os::Linux)
        .then(|| crate::platform::private_cache_dir("rdp"))
        .flatten();
    if let Some(d) = &dir {
        sweep(d, std::time::Duration::from_secs(600));
    }
    let path = dir
        .as_deref()
        .map(|d| rdp_path(d, session_name))
        .unwrap_or_default();
    let l = plan(os, t, &Probe::system(), &path)?;
    let file = match &l.rdp_file {
        Some(content) => {
            if dir.is_none() {
                return Err(tr!(
                    "there's no private folder for the temporary .rdp file (the cache folder is unavailable)."
                )
                .into());
            }
            write_private(&path, &rdp_file_bytes(os, content))
                .map_err(|e| tr!("couldn't write the .rdp file: {e}", e = e))?;
            Some(path)
        }
        None => None,
    };
    let remove_now = |f: &Option<PathBuf>| {
        if let Some(f) = f {
            let _ = std::fs::remove_file(f);
        }
    };
    let mut cmd = std::process::Command::new(&l.program);
    cmd.args(&l.args)
        // Never inherit a Bitwarden session key from MyXterm's launch environment (VAULT-102 F10).
        .env_remove("BW_SESSION")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    if l.hands_off {
        let run = cmd.spawn_alone();
        let out = run
            .and_then(std::process::Child::wait_with_output)
            .map_err(|e| {
                remove_now(&file);
                LaunchError::Failed(tr!(
                    "couldn't run {program}: {e}",
                    program = l.program.display(),
                    e = e
                ))
            })?;
        if !out.status.success() {
            remove_now(&file);
            return Err(open_failure(&String::from_utf8_lossy(&out.stderr), t));
        }
        delete_later(file);
        return Ok(l.client);
    }
    let child = cmd.spawn_alone().map_err(|e| {
        remove_now(&file);
        LaunchError::Failed(tr!(
            "couldn't start {client}: {e}",
            client = l.client,
            e = e
        ))
    })?;
    delete_later(file);
    let client = l.client.clone();
    std::thread::Builder::new()
        .name("remote-desktop client".into()) // l10n: not-ui thread name
        .spawn(move || watch(child, client, tunnel, tx))
        .map_err(|e| tr!("couldn't watch {client}: {e}", client = l.client, e = e))?;
    Ok(l.client)
}

/// Deletes the `.rdp` file once the client has read it (retried once; [`sweep`] catches anything left).
fn delete_later(file: Option<PathBuf>) {
    let Some(f) = file else { return };
    let _ = std::thread::Builder::new()
        .name("rdp file cleanup".into()) // l10n: not-ui thread name
        .spawn(move || {
            std::thread::sleep(RDP_FILE_LIFETIME);
            if std::fs::remove_file(&f).is_err() && f.exists() {
                std::thread::sleep(std::time::Duration::from_secs(60));
                let _ = std::fs::remove_file(&f);
            }
            // The launch folder it lived in (empty now).
            if let Some(parent) = f.parent() {
                let _ = std::fs::remove_dir(parent);
            }
        });
}

/// Waits for the client, keeping the last 8 KiB of its stderr, then reports how it ended.
fn watch(
    mut child: std::process::Child,
    client: String,
    tunnel: Option<String>,
    tx: futures::channel::mpsc::UnboundedSender<Msg>,
) {
    use std::io::Read;
    let started = std::time::Instant::now();
    let mut tail: Vec<u8> = Vec::new();
    if let Some(mut err) = child.stderr.take() {
        let mut buf = [0u8; 4096];
        while let Ok(n) = err.read(&mut buf) {
            if n == 0 {
                break;
            }
            tail.extend_from_slice(&buf[..n]);
            if tail.len() > 8192 {
                tail.drain(..tail.len() - 8192);
            }
        }
    }
    let status = child.wait();
    let exit = ClientExit {
        client,
        success: status.as_ref().is_ok_and(|s| s.success()),
        code: status.ok().and_then(|s| s.code()),
        quick: started.elapsed() < QUICK_EXIT,
        tail: tail_lines(&String::from_utf8_lossy(&tail), 2),
    };
    let _ = tx.unbounded_send(Msg::Exit { tunnel, exit });
}

/// Whether opening `e` is a PROD launch (two presses). VNC: the session or its tunnel session is PROD (review
/// VNC-TUNNEL-R1 M8, the same rule as the VNC tab); RDP keeps its own session's environment only.
fn launch_is_prod(e: &Entry, via: Option<&Entry>, protocol: Protocol) -> bool {
    let prod = |e: &Entry| myxterm_sessions::is_prod_tag(e.environment.as_deref());
    prod(e)
        || (protocol == Protocol::Vnc
            && e.desktop.tunnel_via.is_some()
            && via
                .is_some_and(|v| Some(v.id.as_str()) == e.desktop.tunnel_via.as_deref() && prod(v)))
}

/// The SSH carrier for an RDP/VNC tunnel through saved session `via`. A session with a proxy is refused: the tunnel
/// runner can't use proxies yet, and connecting to its host directly would bypass the proxy (SSH_PROXIES_R1 B4).
fn tunnel_carrier(via: &myxterm_sessions::Entry) -> Result<SshVia, String> {
    crate::connect::seen_once(via)?;
    crate::connect::asks_each_time(via)?;
    if via.ssh.proxy.is_some() || !via.ssh.proxy_command.is_empty() {
        return Err(tr!(
            "\"{name}\" goes through a proxy, and remote-desktop tunnels can't use proxies yet. Pick another session for the tunnel.",
            name = via.name
        ));
    }
    SshVia::from_entry(via).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review VNC-TUNNEL-R1 M8: a VNC session through a PROD SSH session launches as PROD; RDP is unchanged.
    #[test]
    fn a_prod_tunnel_session_makes_a_vnc_launch_prod() {
        let via = Entry {
            id: "s-ssh".into(),
            kind: Kind::Ssh,
            environment: Some("prod".into()),
            ..Entry::default()
        };
        let mut vnc = Entry {
            id: "s-vnc".into(),
            kind: Kind::Vnc,
            ..Entry::default()
        };
        assert!(!launch_is_prod(&vnc, Some(&via), Protocol::Vnc), "direct");
        vnc.desktop.tunnel_via = Some("s-ssh".into());
        assert!(launch_is_prod(&vnc, Some(&via), Protocol::Vnc));
        assert!(
            !launch_is_prod(&vnc, None, Protocol::Vnc),
            "gone: refused later"
        );
        let mut rdp = vnc.clone();
        rdp.kind = Kind::Rdp;
        assert!(
            !launch_is_prod(&rdp, Some(&via), Protocol::Rdp),
            "RDP keeps its rule"
        );
        vnc.environment = Some("prod".into());
        assert!(launch_is_prod(&vnc, None, Protocol::Vnc));
    }

    /// Discussion #89: only the "no client on this computer" error hands an RDP session to the built-in tab.
    #[test]
    fn only_a_missing_client_is_a_no_client_error() {
        let t = Target {
            protocol: Protocol::Rdp,
            host: "h".into(),
            port: 3389,
            user: None,
            fullscreen: false,
            cert_tofu: false,
            gateway: None,
        };
        let missing = open_failure("No application knows how to open URL file:///tmp/x.rdp", &t);
        assert!(missing.is_no_client(Os::Mac, Protocol::Rdp));
        assert!(!missing.is_no_client(Os::Mac, Protocol::Vnc));
        assert!(!open_failure("boom", &t).is_no_client(Os::Mac, Protocol::Rdp));
        assert!(
            !LaunchError::from("couldn't write the .rdp file: full")
                .is_no_client(Os::Mac, Protocol::Rdp)
        );
    }

    #[test]
    fn a_proxied_session_is_never_a_direct_tunnel_carrier() {
        let mut e = myxterm_sessions::entry("gw", "gw.example", Some("ops"), None);
        assert!(tunnel_carrier(&e).is_ok());
        e.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        assert!(tunnel_carrier(&e).unwrap_err().contains("proxy"));
        e.ssh.proxy_command.clear();
        e.ssh.proxy = Some(myxterm_sessions::Proxy {
            kind: myxterm_sessions::ProxyKind::Socks5,
            host: "proxy.corp".into(),
            port: 1080,
            username: None,
            credential: None,
        });
        assert!(tunnel_carrier(&e).is_err());
    }

    /// REG-294, review R3 G1: an RDP or VNC session of one's own through a team's session that nobody has opened here.
    #[test]
    fn a_teams_session_carries_no_tunnel_before_its_answer() {
        let mut e = myxterm_sessions::entry("gw", "gw.example", Some("ops"), None);
        for (ask, ok) in [
            (myxterm_sessions::Ask::New, false),
            (myxterm_sessions::Ask::Changed, true),
            (myxterm_sessions::Ask::No, true),
        ] {
            e.team = Some(myxterm_sessions::TeamMark {
                ask,
                ..Default::default()
            });
            assert_eq!(tunnel_carrier(&e).is_ok(), ok, "{ask:?}");
        }
    }

    fn rdp(host: &str, user: Option<&str>) -> Target {
        let mut e = myxterm_sessions::entry("win", host, user, None);
        e.kind = Kind::Rdp;
        target(&e).expect("valid")
    }

    fn probe<'a>(
        on_path: &'a dyn Fn(&str) -> Option<PathBuf>,
        exists: &'a dyn Fn(&Path) -> bool,
    ) -> Probe<'a> {
        Probe {
            on_path,
            exists,
            program_files: vec![PathBuf::from("C:\\Program Files")],
            system32: Some(PathBuf::from("C:\\Windows\\System32")),
            app_dirs: vec![PathBuf::from("/Applications")],
            vnc_viewer: String::new(),
            regular_file: &file_no,
        }
    }

    fn file_yes(_: &Path) -> bool {
        true
    }

    fn file_no(_: &Path) -> bool {
        false
    }

    /// Issue #362 (Fable M10.3): the viewer path is absolute, an existing regular file, and on Windows an `.exe` only.
    #[test]
    fn a_vnc_viewer_path_must_be_an_absolute_existing_program() {
        let (yes, no) = (file_yes, file_no);
        assert_eq!(
            check_viewer("  ", Os::Windows, &no),
            Ok(None),
            "empty: as before"
        );
        assert_eq!(
            check_viewer("C:\\Tools\\TigerVNC\\vncviewer.exe", Os::Windows, &yes),
            Ok(Some(PathBuf::from("C:\\Tools\\TigerVNC\\vncviewer.exe")))
        );
        assert!(check_viewer("D:/portable/VNCVIEWER.EXE", Os::Windows, &yes).is_ok());
        for bad in [
            "C:\\Tools\\viewer.bat",
            "C:\\Tools\\viewer.cmd",
            "C:\\Tools\\viewer.ps1",
            "C:\\Users\\me\\Desktop\\VNC.lnk",
            "C:\\Tools\\vncviewer",
            "vncviewer.exe",
            "Tools\\vncviewer.exe",
            "\\\\server\\share\\vncviewer.exe",
            "C:\\Tools\\vnc\nviewer.exe",
        ] {
            assert!(check_viewer(bad, Os::Windows, &yes).is_err(), "{bad:?}");
        }
        assert!(
            check_viewer("C:\\Tools\\vncviewer.exe", Os::Windows, &no).is_err(),
            "must exist"
        );
        assert!(check_viewer("/opt/tigervnc/bin/vncviewer", Os::Linux, &yes).is_ok());
        assert!(check_viewer("bin/vncviewer", Os::Linux, &yes).is_err());
        assert!(check_viewer("~/vncviewer", Os::Mac, &yes).is_err());
        assert!(check_viewer("/Applications/TigerVNC.app", Os::Mac, &no).is_err());
        // A directory is not a regular file on the real machine.
        assert!(!is_regular_file(&std::env::temp_dir()));
    }

    /// Issue #362 (Fable M10): the viewer from Settings comes before every other viewer, gets the address only (never
    /// an option, never a password), is checked again at launch, and the launch note names it with its path.
    #[test]
    fn the_vnc_viewer_from_settings_is_used_checked_and_named() {
        let tiger = |n: &str| (n == "vncviewer").then(|| PathBuf::from("/usr/bin/vncviewer"));
        let exists = |_: &Path| true;
        let mut t = rdp("vnc-lab.example", Some("ops"));
        t.protocol = Protocol::Vnc;
        t.port = 5901;
        for (os, path) in [
            (Os::Windows, "C:\\Portable\\TigerVNC\\vncviewer.exe"),
            (Os::Linux, "/opt/tigervnc/vncviewer"),
            (Os::Mac, "/Users/me/bin/vncviewer"),
        ] {
            let mut p = probe(&tiger, &exists);
            p.vnc_viewer = path.into();
            p.regular_file = &file_yes;
            let l = plan(os, &t, &p, Path::new("x")).expect("custom viewer");
            assert_eq!(l.program, PathBuf::from(path), "{os:?}");
            assert_eq!(l.args, ["vnc-lab.example::5901"], "{os:?}");
            assert!(l.client.contains(path), "the note names it: {}", l.client);
            assert!(!l.hands_off && l.rdp_file.is_none());
            assert_clean(&l);
            // Gone since it was set: refused with the reason, never another viewer in its place.
            p.regular_file = &file_no;
            let err = plan(os, &t, &p, Path::new("x")).expect_err("checked at launch");
            assert!(
                err.to_string().contains("VNC viewer program in Settings"),
                "{err}"
            );
        }
        // RDP never uses it.
        let mstsc = |p: &Path| p.ends_with("mstsc.exe");
        let none = |_: &str| None;
        let mut p = probe(&none, &mstsc);
        p.vnc_viewer = "C:\\Portable\\vncviewer.exe".into();
        p.regular_file = &file_yes;
        let l = plan(
            Os::Windows,
            &rdp("win01.example", None),
            &p,
            Path::new("x.rdp"),
        )
        .expect("rdp");
        assert!(l.program.ends_with("mstsc.exe"));
        // The host and user that could become arguments keep their checks (M10.4): no leading `-`.
        let mut e = myxterm_sessions::entry("x", "-via=evil", None, None);
        e.kind = Kind::Vnc;
        assert!(target(&e).is_err());
        e.host = "vnc-lab.example".into();
        e.user = Some("-via".into());
        assert!(target(&e).is_err());
        let mut odd = t.clone();
        odd.host = "-via".into();
        let mut p = probe(&tiger, &exists);
        p.vnc_viewer = "/opt/tigervnc/vncviewer".into();
        p.regular_file = &file_yes;
        assert!(plan(Os::Linux, &odd, &p, Path::new("x")).is_err());
    }

    /// Issue #422: TurboVNC's viewer is a Java program behind a batch file. Its own Java is started directly, with the
    /// batch file's arguments; no `cmd.exe`, and any other batch file stays refused.
    #[test]
    fn turbovnc_is_started_without_its_batch_file() {
        const DIR: &str = "C:\\Program Files\\TurboVNC";
        let files = |p: &Path| {
            let p = p.to_string_lossy();
            [
                format!("{DIR}\\vncviewer.bat"),
                format!("{DIR}\\java\\jre\\bin\\javaw.exe"),
                format!("{DIR}\\java\\VncViewer.jar"),
            ]
            .contains(&p.into_owned())
        };
        let mut t = rdp("vnc-lab.example", None);
        t.protocol = Protocol::Vnc;
        t.port = 5901;
        let none = |_: &str| None;
        let wanted = [
            "-Dsun.java2d.d3d=false".to_string(),
            format!("-Djava.library.path={DIR}\\java"),
            "-jar".into(),
            format!("{DIR}\\java\\VncViewer.jar"),
            "-reqarch".into(),
            "amd64".into(),
            "vnc-lab.example::5901".into(),
        ];
        // Installed and nothing set: found by itself, after the viewers that are programs of their own.
        let l = plan(Os::Windows, &t, &probe(&none, &files), Path::new("x")).expect("found");
        assert_eq!(l.client, "TurboVNC");
        assert_eq!(
            l.program,
            PathBuf::from(format!("{DIR}\\java\\jre\\bin\\javaw.exe"))
        );
        assert_eq!(l.args, wanted);
        assert_clean(&l);
        let tiger = |p: &Path| files(p) || p.ends_with("TigerVNC\\vncviewer.exe");
        let l = plan(Os::Windows, &t, &probe(&none, &tiger), Path::new("x")).expect("found");
        assert_eq!(l.client, "TigerVNC");
        // Set in Settings: the batch file or the Java in it, both mean this viewer.
        for path in [
            "C:\\Program Files\\TurboVNC\\vncviewer.bat",
            "C:\\Program Files\\TurboVNC\\java\\jre\\bin\\javaw.exe",
        ] {
            assert!(check_viewer(path, Os::Windows, &files).is_ok(), "{path}");
            let mut p = probe(&none, &tiger);
            p.vnc_viewer = path.into();
            p.regular_file = &files;
            let l = plan(Os::Windows, &t, &p, Path::new("x")).expect("from Settings");
            assert_eq!(
                l.program,
                PathBuf::from(format!("{DIR}\\java\\jre\\bin\\javaw.exe"))
            );
            assert_eq!(l.args, wanted);
            assert!(l.client.contains(path), "the note names it: {}", l.client);
        }
        // A batch file of that name without TurboVNC's Java beside it is a script like any other.
        let only_bat = |p: &Path| p.to_string_lossy().ends_with("vncviewer.bat");
        assert!(check_viewer("C:\\Tools\\vncviewer.bat", Os::Windows, &only_bat).is_err());
        assert!(check_viewer("/opt/TurboVNC/vncviewer.bat", Os::Linux, &file_no).is_err());
    }

    const SECRET: &str = "hunter2-Secret!";

    /// Every launch for every OS and client: nothing that looks like a password, and nothing can be an option.
    fn assert_clean(l: &Launch) {
        for a in &l.args {
            assert!(!a.contains(SECRET), "{a}");
            assert!(!a.starts_with("/p:") && !a.starts_with("-p"), "{a}");
            assert!(!a.to_lowercase().contains("password"), "{a}");
        }
        if let Some(f) = &l.rdp_file {
            assert!(!f.to_lowercase().contains("password"), "{f}");
            assert!(!f.contains(SECRET), "{f}");
            assert!(f.is_ascii());
        }
    }

    #[test]
    fn validation_matches_ssh_rules() {
        let mut e = myxterm_sessions::entry("x", "", None, None);
        e.kind = Kind::Rdp;
        assert!(target(&e).is_err(), "host is required");
        e.host = "-oProxyCommand=x".into();
        assert!(target(&e).is_err());
        e.host = "win01\nfull address:s:evil".into();
        assert!(target(&e).is_err(), "no newline into the .rdp file");
        e.host = "win01.example".into();
        e.user = Some("-u".into());
        assert!(target(&e).is_err());
        e.user = Some("CORP\\ops".into());
        e.port = Some(0);
        assert!(target(&e).is_err());
        e.port = None;
        let t = target(&e).expect("valid");
        assert_eq!((t.port, t.protocol), (3389, Protocol::Rdp));
        e.kind = Kind::Vnc;
        assert_eq!(target(&e).expect("vnc").port, 5900);
        e.kind = Kind::Ssh;
        assert!(target(&e).is_err());
    }

    #[test]
    fn rdp_file_holds_address_user_and_screen_mode_only() {
        let mut t = rdp("win01.example", Some("CORP\\ops"));
        assert_eq!(
            rdp_file(&t),
            "full address:s:win01.example:3389\r\nusername:s:CORP\\ops\r\nscreen mode id:i:1\r\n"
        );
        t.fullscreen = true;
        t.user = None;
        t.host = "2001:db8::5".into();
        assert_eq!(
            rdp_file(&t),
            "full address:s:[2001:db8::5]:3389\r\nscreen mode id:i:2\r\n"
        );
    }

    /// PROTO-106: a system client gets the gateway, or isn't started.
    #[test]
    fn a_gateway_is_never_left_out() {
        let mut e = myxterm_sessions::entry("win", "desk01", Some("me"), None);
        e.kind = Kind::Rdp;
        e.desktop.gateway = Some(RdpGateway {
            host: "GW.example".into(),
            same_user: true,
            ..RdpGateway::default()
        });
        let t = target(&e).expect("valid");
        let all = |_: &str| Some(PathBuf::from("/usr/bin/x"));
        let file = Path::new("/x.rdp");
        for (os, exists) in [(Os::Mac, false), (Os::Mac, true), (Os::Windows, true)] {
            let l = plan(os, &t, &probe(&all, &|_| exists), file).expect("plan");
            let text = l.rdp_file.expect("a file, not FreeRDP");
            assert!(
                text.contains("\r\ngatewayhostname:s:gw.example:443\r\n"),
                "{text}"
            );
            assert!(text.contains("\r\ngatewayusagemethod:i:1\r\n"), "{text}");
            assert!(text.contains("\r\npromptcredentialonce:i:1\r\n"), "{text}");
        }
        let linux = plan(Os::Linux, &t, &probe(&all, &|_| true), file);
        assert!(matches!(linux, Err(LaunchError::Failed(_))));
        let with = |f: fn(&mut Entry)| {
            let mut e = e.clone();
            f(&mut e);
            target(&e)
        };
        assert!(with(|e| e.desktop.tunnel_via = Some("hop".into())).is_err());
        assert!(with(|e| e.desktop.gateway.as_mut().unwrap().host = "a\r\nb".into()).is_err());
        assert!(with(|e| e.kind = Kind::Vnc).is_ok_and(|t| t.gateway.is_none()));
    }

    /// User feedback 2026-12-03: a Windows local account `John Smith` was refused with "invalid user name". RDP/VNC
    /// names follow Windows rules, not SSH's; SSH's stay as they were.
    #[test]
    fn windows_user_names_with_spaces_and_other_scripts_are_accepted() {
        for ok in [
            "John Smith",
            "Иван Петров",
            "CORP\\John Smith",
            ".\\John Smith",
            "john.smith@corp.example",
            "O'Brien",
            "José Müller",
            "ops",
        ] {
            assert!(valid_desktop_user(ok), "{ok}");
            assert!(
                // SSH names stay stricter (no spaces, other scripts or quotes); `@` is allowed there too since
                // issue #261.
                !crate::connect::valid_user(ok) || ok == "ops" || ok == "john.smith@corp.example",
                "SSH rules stay stricter: {ok}"
            );
            let t = rdp("win01.example", Some(ok));
            assert_eq!(t.user.as_deref(), Some(ok));
        }
        let long = "a".repeat(300);
        for bad in [
            "",
            "   ",
            "a\"b",
            "a|b",
            "a/b",
            "a:b",
            "a;b",
            "a=b",
            "a,b",
            "a+b",
            "a*b",
            "a?b",
            "a<b",
            "a>b",
            "a[b]",
            "John\nSmith",
            "John\r\nfull address:s:evil",
            "John\tSmith",
            "a\u{7f}b",
            "a\u{85}b",
            "a\u{2028}b",
            "admin\u{202E}nimda",
            "zero\u{200B}width",
            "-u",
            "\\John",
            "CORP\\",
            "A\\B\\C",
            long.as_str(),
        ] {
            assert!(!valid_desktop_user(bad), "{bad:?}");
        }
        assert!(valid_desktop_user(&"a".repeat(256)));
        assert!(
            !valid_desktop_user(&"я".repeat(257)),
            "counted in characters"
        );

        let mut e = myxterm_sessions::entry("x", "win01.example", Some("a|b"), None);
        e.kind = Kind::Rdp;
        assert_eq!(target(&e).unwrap_err(), "invalid user name `a|b`");
        e.user = Some("John\nSmith".into());
        assert!(
            !target(&e).unwrap_err().contains('\n'),
            "the error never prints a raw newline"
        );
        // Kept trimmed; blank means none.
        e.user = Some("  John Smith ".into());
        assert_eq!(target(&e).unwrap().user.as_deref(), Some("John Smith"));
        e.user = Some("  ".into());
        assert_eq!(target(&e).unwrap().user, None);
    }

    /// The space (and the domain) survive every launch path intact: `.rdp` line, FreeRDP argv, Remmina URL.
    #[test]
    fn a_user_name_with_a_space_reaches_every_client_intact() {
        let t = rdp("win01.example", Some("CORP\\John Smith"));
        assert_eq!(
            rdp_file(&t),
            "full address:s:win01.example:3389\r\nusername:s:CORP\\John Smith\r\nscreen mode id:i:1\r\n"
        );
        let free = |n: &str| (n == "xfreerdp3").then(|| PathBuf::from("/usr/bin/xfreerdp3"));
        let l = plan(Os::Linux, &t, &probe(&free, &|_| false), Path::new("x")).expect("plan");
        assert_eq!(l.args, ["/v:win01.example:3389", "/u:CORP\\John Smith"]);
        let remmina = |n: &str| (n == "remmina").then(|| PathBuf::from("/usr/bin/remmina"));
        let l = plan(Os::Linux, &t, &probe(&remmina, &|_| false), Path::new("x")).expect("plan");
        assert_eq!(
            l.args,
            ["-c", "rdp://CORP%5CJohn%20Smith@win01.example:3389"]
        );
        let mstsc = |p: &Path| p == Path::new("C:\\Windows\\System32").join("mstsc.exe");
        let none = |_: &str| None;
        let l = plan(Os::Windows, &t, &probe(&none, &mstsc), Path::new("x.rdp")).expect("plan");
        assert!(
            l.rdp_file
                .as_deref()
                .is_some_and(|f| f.contains("username:s:CORP\\John Smith\r\n"))
        );
        assert!(
            !l.args.iter().any(|a| a.contains("John")),
            "mstsc reads the user from the file"
        );
        let upn = rdp("win01.example", Some("john.smith@corp.example"));
        assert_eq!(
            upn.url(),
            "rdp://john.smith%40corp.example@win01.example:3389"
        );
    }

    /// ASCII `.rdp` files are written as before; a non-ASCII name is UTF-16LE with a BOM on Windows (mstsc's own
    /// encoding) and UTF-8 elsewhere, so `Иван Петров` isn't garbled by the ANSI code page.
    #[test]
    fn rdp_file_bytes_keep_a_non_ascii_name() {
        let ascii = rdp_file(&rdp("win01.example", Some("John Smith")));
        for os in [Os::Mac, Os::Windows, Os::Linux] {
            assert_eq!(rdp_file_bytes(os, &ascii), ascii.as_bytes());
        }
        let cyr = rdp_file(&rdp("win01.example", Some("Иван Петров")));
        assert_eq!(rdp_file_bytes(Os::Mac, &cyr), cyr.as_bytes());
        let w = rdp_file_bytes(Os::Windows, &cyr);
        assert_eq!(&w[..2], &[0xFF, 0xFE]);
        let units: Vec<u16> = w[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        assert_eq!(String::from_utf16(&units).unwrap(), cyr);
        assert!(cyr.contains("username:s:Иван Петров\r\n"));
    }

    #[test]
    fn macos_rdp_opens_a_file_with_the_microsoft_app_or_falls_back() {
        let t = rdp("win01.example", Some("ops"));
        let file = Path::new("/tmp/x/myxterm-1.rdp");
        let none = |_: &str| None;
        let app = |p: &Path| p == Path::new("/Applications/Windows App.app");
        let l = plan(Os::Mac, &t, &probe(&none, &app), file).expect("plan");
        assert_eq!(l.program, PathBuf::from(crate::platform::OPEN));
        assert_eq!(l.args, ["/tmp/x/myxterm-1.rdp"]);
        assert_eq!(l.client, "Windows App");
        assert!(l.hands_off);
        assert!(
            l.rdp_file
                .as_deref()
                .is_some_and(|f| f.contains("username:s:ops"))
        );
        assert_clean(&l);
        // No Microsoft app, Homebrew FreeRDP present: FreeRDP.
        let brew = |n: &str| (n == "xfreerdp").then(|| PathBuf::from("/opt/homebrew/bin/xfreerdp"));
        let l = plan(Os::Mac, &t, &probe(&brew, &|_| false), file).expect("plan");
        assert_eq!(l.client, "xfreerdp");
        assert_eq!(l.args, ["/v:win01.example:3389", "/u:ops"]);
        // Nothing at all: still `open`, which names the missing handler itself.
        let l = plan(Os::Mac, &t, &probe(&none, &|_| false), file).expect("plan");
        assert_eq!(l.client, "the default RDP app");
        assert!(
            open_failure("No application knows how to open URL file:///tmp/x.rdp", &t)
                .to_string()
                .contains(MAC_RDP_CLIENT_URL)
        );
    }

    #[test]
    fn macos_vnc_uses_a_vnc_url() {
        let mut e = myxterm_sessions::entry("kvm", "192.0.2.30", Some("ops"), Some(5901));
        e.kind = Kind::Vnc;
        let t = target(&e).expect("valid");
        let none = |_: &str| None;
        let l = plan(Os::Mac, &t, &probe(&none, &|_| false), Path::new("/x")).expect("plan");
        assert_eq!(l.args, ["vnc://ops@192.0.2.30:5901"]);
        assert_eq!(l.client, "Screen Sharing");
        assert!(l.rdp_file.is_none() && l.hands_off);
        let v6 = Target {
            host: "fe80::1%en0".into(),
            user: Some("CORP\\ops".into()),
            ..t
        };
        assert_eq!(v6.url(), "vnc://CORP%5Cops@[fe80::1%25en0]:5901");
    }

    #[test]
    fn windows_rdp_runs_mstsc_with_the_file_and_address() {
        let t = rdp("10.1.2.3", Some("ops")).through_local_port(53211);
        let none = |_: &str| None;
        let mstsc = |p: &Path| p == Path::new("C:\\Windows\\System32").join("mstsc.exe");
        let file = Path::new("C:\\Users\\u\\AppData\\Local\\MyXterm\\rdp\\myxterm-1.rdp");
        let l = plan(Os::Windows, &t, &probe(&none, &mstsc), file).expect("plan");
        assert_eq!(
            l.program,
            Path::new("C:\\Windows\\System32").join("mstsc.exe")
        );
        assert_eq!(l.args[1], "/v:127.0.0.1:53211");
        assert_eq!(l.args[0], file.to_string_lossy());
        assert!(!l.hands_off);
        assert!(
            l.rdp_file
                .as_deref()
                .is_some_and(|f| f.starts_with("full address:s:127.0.0.1:53211"))
        );
        assert_clean(&l);
        assert!(plan(Os::Windows, &t, &probe(&none, &|_| false), file).is_err());
    }

    #[test]
    fn windows_vnc_finds_installed_viewers_in_order() {
        let mut e = myxterm_sessions::entry("kvm", "kvm.example", None, None);
        e.kind = Kind::Vnc;
        let t = target(&e).expect("valid");
        let none = |_: &str| None;
        let real = |p: &Path| p.ends_with("RealVNC\\VNC Viewer\\vncviewer.exe");
        let l = plan(Os::Windows, &t, &probe(&none, &real), Path::new("x")).expect("plan");
        assert_eq!(l.client, "RealVNC Viewer");
        assert_eq!(l.args, ["kvm.example::5900"]);
        let tiger = |p: &Path| p.ends_with("TigerVNC\\vncviewer.exe") || real(p);
        assert_eq!(
            plan(Os::Windows, &t, &probe(&none, &tiger), Path::new("x"))
                .expect("plan")
                .client,
            "TigerVNC"
        );
        let err = plan(Os::Windows, &t, &probe(&none, &|_| false), Path::new("x")).unwrap_err();
        assert!(err.to_string().contains("TigerVNC"), "{err}");
    }

    #[test]
    fn rdp_client_available_per_os() {
        let nothing = |_: &str| None;
        let no_file = |_: &Path| false;
        let remmina = |n: &str| (n == "remmina").then(|| PathBuf::from("/usr/bin/remmina"));
        let xfreerdp = |n: &str| (n == "xfreerdp3").then(|| PathBuf::from("/usr/bin/xfreerdp3"));
        assert!(!rdp_client_available(Os::Linux, &probe(&nothing, &no_file)));
        assert!(rdp_client_available(Os::Linux, &probe(&remmina, &no_file)));
        assert!(rdp_client_available(Os::Linux, &probe(&xfreerdp, &no_file)));
        assert!(!rdp_client_available(
            Os::Windows,
            &probe(&nothing, &no_file)
        ));
        assert!(rdp_client_available(
            Os::Windows,
            &probe(&nothing, &|_: &Path| true)
        ));
        // macOS: `open` is always the last resort.
        assert!(rdp_client_available(Os::Mac, &probe(&nothing, &no_file)));
    }

    #[test]
    fn linux_rdp_prefers_remmina_then_freerdp_and_tofu_only_when_ticked() {
        let mut t = rdp("win01.example", Some("ops"));
        let both = |n: &str| match n {
            "remmina" => Some(PathBuf::from("/usr/bin/remmina")),
            "xfreerdp3" => Some(PathBuf::from("/usr/bin/xfreerdp3")),
            _ => None,
        };
        let l = plan(Os::Linux, &t, &probe(&both, &|_| false), Path::new("x")).expect("plan");
        assert_eq!(l.args, ["-c", "rdp://ops@win01.example:3389"]);
        assert_clean(&l);
        let free = |n: &str| (n == "xfreerdp3").then(|| PathBuf::from("/usr/bin/xfreerdp3"));
        let l = plan(Os::Linux, &t, &probe(&free, &|_| false), Path::new("x")).expect("plan");
        assert_eq!(l.args, ["/v:win01.example:3389", "/u:ops"]);
        assert!(!l.args.iter().any(|a| a.starts_with("/cert")));
        t.cert_tofu = true;
        t.fullscreen = true;
        let l = plan(Os::Linux, &t, &probe(&free, &|_| false), Path::new("x")).expect("plan");
        assert_eq!(
            l.args,
            ["/v:win01.example:3389", "/u:ops", "/f", "/cert:tofu"]
        );
        assert_clean(&l);
        let none = |_: &str| None;
        assert!(plan(Os::Linux, &t, &probe(&none, &|_| false), Path::new("x")).is_err());
    }

    #[test]
    fn linux_vnc_uses_vncviewer_then_remmina() {
        let mut e = myxterm_sessions::entry("kvm", "2001:db8::7", None, Some(5902));
        e.kind = Kind::Vnc;
        let t = target(&e).expect("valid");
        let viewer = |n: &str| (n == "vncviewer").then(|| PathBuf::from("/usr/bin/vncviewer"));
        let l = plan(Os::Linux, &t, &probe(&viewer, &|_| false), Path::new("x")).expect("plan");
        assert_eq!(l.args, ["[2001:db8::7]::5902"]);
        let rem = |n: &str| (n == "remmina").then(|| PathBuf::from("/usr/bin/remmina"));
        let l = plan(Os::Linux, &t, &probe(&rem, &|_| false), Path::new("x")).expect("plan");
        assert_eq!(l.args, ["-c", "vnc://[2001:db8::7]:5902"]);
    }

    #[test]
    fn a_credential_on_the_session_never_reaches_args_or_file() {
        // The entry refers to a keychain credential and its notes even hold a secret: neither is ever read here.
        for kind in [Kind::Rdp, Kind::Vnc] {
            let mut e = myxterm_sessions::entry("win", "win01.example", Some("ops"), None);
            e.kind = kind;
            e.credential = Some("cred-1".into());
            e.notes = Some(format!("password {SECRET}"));
            let t = target(&e).expect("valid");
            let all = |n: &str| Some(PathBuf::from(format!("/usr/bin/{n}")));
            for os in [Os::Mac, Os::Windows, Os::Linux] {
                if let Ok(l) = plan(os, &t, &probe(&all, &|_| true), Path::new("/p/f.rdp")) {
                    assert_clean(&l);
                }
            }
        }
    }

    #[test]
    fn the_rdp_file_is_private_named_after_the_session_and_swept() {
        let dir = std::env::temp_dir().join(format!("myxterm-rdp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let p = rdp_path(&dir, "win-lab");
        // The client titles its window with the file name.
        assert_eq!(p.file_name().and_then(|f| f.to_str()), Some("win-lab.rdp"));
        let launch = p.parent().expect("launch folder").to_path_buf();
        assert_eq!(launch.parent(), Some(dir.as_path()));
        // Two launches of one session never share a folder or a file.
        assert_ne!(rdp_path(&dir, "win-lab"), p);
        write_private(&p, b"full address:s:h:3389\r\n").expect("write");
        assert!(write_private(&p, b"x").is_err(), "never overwrites");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let mode = std::fs::metadata(&launch)
                .expect("meta")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let other = dir.join("keep.txt");
        std::fs::write(&other, "x").expect("write");
        let old_style = dir.join("myxterm-1-2-3.rdp");
        write_private(&old_style, b"x").expect("write");
        sweep(&dir, std::time::Duration::from_secs(3600));
        assert!(p.exists(), "fresh files stay");
        sweep(&dir, std::time::Duration::ZERO);
        assert!(
            !p.exists() && !launch.exists() && !old_style.exists() && other.exists(),
            "only our .rdp files and launch folders are swept"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_names_become_one_plain_file_name() {
        assert_eq!(rdp_file_stem("win-lab"), "win-lab");
        assert_eq!(rdp_file_stem("DC-East/Firewalls"), "DC-East-Firewalls");
        assert_eq!(rdp_file_stem("../../etc/passwd"), "etc-passwd");
        assert_eq!(rdp_file_stem("..."), "Remote desktop");
        assert_eq!(rdp_file_stem("a:b*c?\"<>|\u{7}"), "a-b-c------");
        assert_eq!(rdp_file_stem("Сервер 1"), "Сервер 1");
        assert!(rdp_file_stem(&"x".repeat(300)).chars().count() <= 64);
        assert!(!rdp_file_stem("win-lab").contains(std::path::MAIN_SEPARATOR));
    }

    /// Manual check on a desktop session: really launches this OS's clients at an address nothing listens on
    /// (they show "can't connect"). `MYXTERM_LAUNCH_TEST=1 cargo nextest run -p myxterm-desktop --run-ignored all
    /// real_client_launch`. Quit the clients afterwards.
    #[test]
    #[ignore = "opens GUI clients on the desktop"]
    fn real_client_launch() {
        if std::env::var_os("MYXTERM_LAUNCH_TEST").is_none() {
            return;
        }
        let (tx, _rx) = futures::channel::mpsc::unbounded::<Msg>();
        let mut e = myxterm_sessions::entry("launch test", "127.0.0.1", None, Some(59001));
        e.kind = Kind::Vnc;
        let vnc = run(&target(&e).expect("valid"), "launch test", None, tx.clone());
        eprintln!("VNC: {vnc:?}");
        assert!(vnc.is_ok(), "{vnc:?}");
        e.kind = Kind::Rdp;
        e.user = Some("launch-test".into());
        e.port = Some(59002);
        let rdp = run(&target(&e).expect("valid"), "launch test", None, tx);
        eprintln!("RDP: {rdp:?}");
        assert!(rdp.is_ok(), "{rdp:?}");
        if let Some(dir) = crate::platform::private_cache_dir("rdp") {
            let count = || {
                std::fs::read_dir(&dir)
                    .map(|d| {
                        d.flatten()
                            .filter(|f| f.path().extension().is_some_and(|x| x == "rdp"))
                            .count()
                    })
                    .unwrap_or(0)
            };
            eprintln!("rdp files right after launch: {}", count());
            std::thread::sleep(RDP_FILE_LIFETIME + std::time::Duration::from_secs(2));
            eprintln!(
                "rdp files after {} s: {}",
                RDP_FILE_LIFETIME.as_secs() + 2,
                count()
            );
            assert_eq!(count(), 0, "the .rdp file is deleted after launch");
        }
    }

    #[test]
    fn stderr_tails_are_bounded_and_clean() {
        let t = tail_lines("a\n\n\x1b[31mb\nc\n", 2);
        assert_eq!(t, "[31mb · c");
        assert_eq!(tail_lines(&"x".repeat(1000), 1).len(), 200);
    }
}
