//! Session editor (New / Edit session). Structure follows MobaXterm's editor, as the owner asked: a session-type
//! row, "Basic settings", then settings pages (Advanced SSH, Network, Bookmark). The look follows MyXterm's tokens
//! (DES-004). It adds a live, copyable preview of the equivalent OpenSSH command and field-level validation.
//! Nothing here stores a secret: credentials come from the vault (VAULT-001), never from this form.

mod agent;
mod code;
mod from_folder;
mod gateway;
mod keyboard;
mod monitors;
mod rlogin;
mod root_choice;
mod shares;
mod vnc;

use crate::assets::icon;
use crate::connect;
use crate::file_conn::own::{problem_text, s3_problem_text};
use crate::secure_input::SecureInput;
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, c, color, size};
use crate::workspace::{Workspace, band, env_plate, keycap};
use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, SharedString, Subscription, Task, Window, div, prelude::*, px,
};
use myxterm_file_login::{Problem, Target, typed_server};
use myxterm_l10n::tr;
use myxterm_sessions::s3::{S3Addressing, S3Options, S3Problem, S3Security, S3Service};
use myxterm_sessions::terminal::{
    BellMode, PASTE_BLOCK_MAX, PASTE_PAUSE_MAX, PasteWait, Picture, TerminalOptions,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use myxterm_sessions::{
    Engine, Entry, Flow, Kind, LogFormat, LogIfExists, LogMode, LogOptions, LogStamps, MoshClient,
    MoshOptions, Parity, Proxy, ProxyKind, SerialOptions,
};

pub enum EditorEvent {
    /// The validated entry (id empty for a new session) and whether to connect right away.
    Save {
        entry: Box<Entry>,
        connect: bool,
    },
    Cancel,
    /// A stored password was changed or forgotten here: the Credentials tab and the pickers re-read the index.
    CredentialsChanged,
}

/// "Change password" for the chosen credential (GitHub Discussion #87): two secret fields (wiped fixed buffers, never
/// a `String`; BUG-074), shared with the quick "Change saved password…" sheet.
type PasswordChange = crate::password_change::PasswordFields;

/// A saved SSH session that can carry an RDP/VNC tunnel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TunnelHost {
    pub id: String,
    pub name: String,
    /// Its host and port (22 when unset) as a VNC identity names a tunnel (`myxterm_vnc::records::via_addr`).
    pub via: String,
    /// It goes through a proxy: tunnels refuse it (review VNC-TUNNEL-R1 M9).
    pub proxied: bool,
    /// It goes through a jump host: the VNC tab refuses it on Windows and in a portable install (review
    /// VNC-TUNNEL-R2 S4).
    pub jump: bool,
    /// It is PROD: a tab through it is PROD too (review VNC-TUNNEL-R1 M8).
    pub prod: bool,
    /// It was set to the system's ssh, which goes through no proxy, and not always through a jump host.
    pub system: bool,
}

/// A VNC identity as the record and the pin key it (review VNC-TUNNEL-R1 B2): the tunnel's SSH `host:port` (`None`
/// on a direct route), the target host and port.
type VncIdentity = (Option<String>, String, u16);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Advanced,
    Network,
    /// Serial sessions: BREAK length and vendor presets.
    Serial,
    /// Terminal sessions: the terminal type (TERM-126), colours, the bell.
    Terminal,
    /// Terminal sessions: this session's log (TERM-014).
    Logging,
    Bookmark,
}

/// Session types whose terminal type can be set: what SSH and mosh send as TERM, telnet answers to TTYPE, and local
/// shells get as TERM (not on Windows, where ConPTY programs don't read TERM).
fn has_term_type(k: Kind) -> bool {
    match k {
        Kind::Ssh | Kind::Mosh | Kind::Telnet | Kind::Rlogin => true,
        Kind::Local => !cfg!(windows),
        Kind::Serial | Kind::Rdp | Kind::Vnc | Kind::Web | Kind::Ftp | Kind::S3 => false,
    }
}

/// Session types with a terminal: they can log, and have the Terminal page.
fn has_terminal_page(k: Kind) -> bool {
    matches!(
        k,
        Kind::Ssh | Kind::Mosh | Kind::Telnet | Kind::Rlogin | Kind::Serial | Kind::Local
    )
}

/// The Terminal page's choice: one of [`myxterm_sessions::TERM_CHOICES`] or a typed name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TermPick {
    Preset(usize),
    Other,
}

/// "Background tint" on the Terminal page (issues #330, #442).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TintPick {
    Environment,
    Plain,
    Own,
}

/// "Background image" on the Terminal page (APP-123).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PicturePick {
    Settings,
    Nothing,
    Own,
}

/// A typed `#RRGGBB`; empty: none.
fn typed_colour(text: &str) -> Result<Option<u32>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    myxterm_sessions::look::parse_colour(text)
        .map(Some)
        .ok_or_else(|| tr!("colour: six hex digits such as #3366FF").to_owned())
}

/// The choice for a stored terminal type, and the typed name when it is none of the listed ones.
fn term_pick_of(term: Option<&str>) -> (TermPick, String) {
    match term {
        None => (TermPick::Preset(0), String::new()),
        Some(t) => match myxterm_sessions::TERM_CHOICES.iter().position(|c| *c == t) {
            Some(i) => (TermPick::Preset(i), String::new()),
            None => (TermPick::Other, t.to_string()),
        },
    }
}

/// The terminal type to store for a choice: `None` for the default; an error for a typed name that isn't one.
fn term_of_pick(pick: TermPick, typed: &str) -> Result<Option<String>, String> {
    use myxterm_sessions::{DEFAULT_TERM, TERM_CHOICES, valid_term};
    let t = match pick {
        TermPick::Preset(i) => TERM_CHOICES
            .get(i)
            .copied()
            .unwrap_or(DEFAULT_TERM)
            .to_string(),
        TermPick::Other => {
            let t = typed.trim();
            if t.is_empty() {
                return Err(
                    tr!("terminal type: type a name such as xterm-256color, or pick one").into(),
                );
            }
            if !valid_term(t) {
                return Err(
                    tr!("terminal type: letters, digits and . _ + - only, up to 64, starting with a letter or digit")
                        .into(),
                );
            }
            t.to_string()
        }
    };
    Ok((t != DEFAULT_TERM).then_some(t))
}

/// The editor's text fields, as Tab stops.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Field {
    /// Web sessions: the address.
    Url,
    Host,
    User,
    Port,
    TelnetPort,
    /// rlogin and rsh (PROTO-101).
    RloginPort,
    RloginLocalUser,
    RloginCommand,
    RdpPort,
    /// RDP: its Remote Desktop Gateway (PROTO-106).
    GatewayHost,
    GatewayPort,
    GatewayUser,
    VncPort,
    FtpPort,
    /// FTP sessions: the folder shown first.
    FtpFolder,
    S3Port,
    S3Region,
    S3Bucket,
    /// S3 sessions: the folder shown first, inside the bucket.
    S3Folder,
    Workdir,
    /// Local shell: the path typed for "Another shell" (issue #456).
    ShellPath,
    SerialPort,
    Baud,
    ViaQuery,
    PwSecret,
    PwAgain,
    /// The setup key of a one-time code (OTP-001).
    CodeKey,
    Name,
    /// The custom environment's name (shown after "Custom…" is picked).
    EnvCustom,
    Key,
    Certificate,
    /// Mosh: the server's path on the host, and its UDP ports.
    MoshServer,
    MoshPorts,
    RemoteCmd,
    /// SSH-017: fingerprints of the keys that may be forwarded.
    AgentKeys,
    /// SSH-103: variables sent to the server.
    SendEnv,
    Keepalive,
    /// Issue #335: the session's port forwards, `;`-separated rules.
    Forwards,
    Jump,
    Timeout,
    ProxyCmd,
    ProxyHost,
    ProxyPort,
    ProxyUser,
    BreakMs,
    PasteLine,
    PasteBlock,
    PastePause,
    TermOther,
    TintColour,
    CursorColour,
    LogFolder,
    LogTemplate,
    Folder,
    Notes,
    AgentNotes,
}

/// Segmented controls and chip groups: each is ONE Tab stop; the arrow keys pick inside it (S14.01).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Group {
    Kind,
    SerialPorts,
    Baud,
    DataBits,
    Parity,
    StopBits,
    Flow,
    /// Telnet, rlogin or rsh (PROTO-101).
    Cleartext,
    RloginSize,
    Via,
    OpenIn,
    /// SSH: a terminal, or files only (SFTP-110).
    OpenAs,
    Become,
    /// SSH-017: how the agent is forwarded, and which of its keys.
    AgentHow,
    AgentKeys,
    MoshClient,
    KeepAlive,
    /// VNC: the picture's exactness (issue #422) and the clipboard (PROTO-114).
    VncPicture,
    VncClipboard,
    Sharp,
    /// RDP: whose keyboard layout counts (issue #544).
    RdpKeyboard,
    /// RDP: which monitors show the desktop (PROTO-105).
    Monitors,
    Env,
    Pages,
    Presets,
    ProxyMode,
    TermType,
    LogMode,
    LogExists,
    LogFormat,
    LogStamps,
    FilesAuto,
    Tint,
    Picture,
    PictureFit,
    PictureStrength,
    Bell,
    PasteWait,
    /// FTP sessions: FTPS or plain FTP.
    FtpMode,
    /// S3 sessions: Amazon's or another server.
    S3Service,
    /// S3 sessions: https or http.
    S3Security,
    /// S3 sessions: where the bucket's name goes.
    S3Addressing,
}

impl Group {
    fn id(self) -> &'static str {
        match self {
            Group::Kind => "g-kind",
            Group::SerialPorts => "g-ports",
            Group::Baud => "g-baud",
            Group::DataBits => "g-db",
            Group::Parity => "g-par",
            Group::StopBits => "g-sb",
            Group::Flow => "g-flow",
            Group::Cleartext => "g-cleartext",
            Group::RloginSize => "g-rlogin-size",
            Group::Via => "g-via",
            Group::OpenIn => "g-open-in",
            Group::OpenAs => "g-open-as",
            Group::Become => "g-become",
            Group::AgentHow => "g-agent-how",
            Group::AgentKeys => "g-agent-keys",
            Group::MoshClient => "g-mosh",
            Group::FilesAuto => "g-files-auto",
            Group::KeepAlive => "g-keep-alive",
            Group::VncPicture => "g-vnc-picture",
            Group::VncClipboard => "g-vnc-clipboard",
            Group::Sharp => "g-sharp",
            Group::RdpKeyboard => "g-rdp-keyboard",
            Group::Monitors => "g-monitors",
            Group::Env => "g-env",
            Group::Pages => "g-pages",
            Group::Presets => "g-presets",
            Group::ProxyMode => "g-proxy-mode",
            Group::TermType => "g-term",
            Group::LogMode => "g-log-mode",
            Group::LogExists => "g-log-exists",
            Group::LogFormat => "g-log-format",
            Group::LogStamps => "g-log-stamps",
            Group::Tint => "g-tint",
            Group::Picture => "g-picture",
            Group::PictureFit => "g-picture-fit",
            Group::PictureStrength => "g-picture-strength",
            Group::Bell => "g-bell",
            Group::PasteWait => "g-paste-wait",
            Group::FtpMode => "g-ftp-mode",
            Group::S3Service => "g-s3-service",
            Group::S3Security => "g-s3-security",
            Group::S3Addressing => "g-s3-addressing",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Check {
    Fullscreen,
    Tofu,
    /// RDP: "Through a Remote Desktop Gateway", and its "same user" (PROTO-106).
    Gateway,
    GatewaySame,
    RequireNla,
    LegacyGraphics,
    RequireTls,
    Compress,
    X11,
    Agent,
    X11Trusted,
    /// MyXterm's own X server, and its Full mode (Windows).
    X11Own,
    X11Full,
    LinesOff,
    Engine,
    Favorite,
    LegacyKex,
    LegacyGroup1,
    LegacyHostKey,
    LegacyCbc,
    LegacyMac,
    LegacyRsaSig,
    NoAutoReconnect,
    AskSignIn,
    /// "Record every connection" (REC-001).
    Record,
    /// "Show the host's load" (MON-001).
    Monitor,
    /// RDP: "This account has no password" (issue #471).
    Blank,
    /// RDP: "Play sound from the remote computer" (PROTO-107).
    Sound,
    /// FTP: the public login, without a user name or a password.
    Anonymous,
    /// rlogin, rsh: "Allow for this production host" (PROTO-101).
    RloginProd,
    /// RDP: "Allow changes" of a shared folder, by its place in the list (PROTO-107).
    ShareChanges(u8),
    /// RDP: a monitor of this computer, by its place in the list (PROTO-105).
    Screen(u8),
}

impl Check {
    fn id(self) -> &'static str {
        match self {
            Check::Fullscreen => "o-fullscreen",
            Check::Tofu => "o-tofu",
            Check::Gateway => "o-gateway",
            Check::GatewaySame => "o-gateway-same",
            Check::RequireNla => "o-require-nla",
            Check::LegacyGraphics => "o-legacy-graphics",
            Check::Sound => "o-sound",
            Check::RloginProd => "o-rlogin-prod",
            Check::ShareChanges(i) => shares::changes_id(i),
            Check::Screen(i) => monitors::screen_id(i),
            Check::RequireTls => "o-require-tls",
            Check::Compress => "o-compress",
            Check::X11 => "o-x11",
            Check::Record => "o-record",
            Check::Agent => "o-agent",
            Check::X11Trusted => "o-x11-trusted",
            Check::X11Own => "o-x11-own",
            Check::X11Full => "o-x11-full",
            Check::LinesOff => "o-lines-off",
            Check::Engine => "o-engine",
            Check::Favorite => "o-fav",
            Check::LegacyKex => "o-legacy-kex",
            Check::LegacyGroup1 => "o-legacy-group1",
            Check::LegacyHostKey => "o-legacy-ssh-rsa",
            Check::LegacyCbc => "o-legacy-cbc",
            Check::LegacyMac => "o-legacy-hmac-sha1",
            Check::LegacyRsaSig => "o-legacy-rsa-sig",
            Check::NoAutoReconnect => "o-no-auto-reconnect",
            Check::AskSignIn => "o-ask-sign-in",
            Check::Monitor => "o-monitor",
            Check::Blank => "o-blank-password",
            Check::Anonymous => "o-ftp-anonymous",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Button {
    Close,
    PortsRefresh,
    PwChange,
    PwForget,
    PwSave,
    PwCancel,
    CodeSet,
    CodeRemove,
    CodePicture,
    CodeClipboard,
    CodeSave,
    CodeCancel,
    CodeEmpty,
    TlsForget,
    EngineHint,
    PickKey,
    PickCertificate,
    /// The question before Full mode of MyXterm's own X server.
    X11FullYes,
    X11FullNo,
    /// Bookmark page: the session's icon (issue #343).
    Icon,
    /// Local shell: the drop-down list of shells (issue #456).
    Shell,
    /// RDP: the list of keyboard layouts.
    RdpLayout,
    /// The list of folders, at the folder field.
    Folders,
    /// "Sign in with" and the proxy's password: the list of saved logins.
    SignIn,
    /// "Use the folder's" (SESS-002).
    UseFolders,
    ProxyCred,
    /// The password of the button for `su` and `sudo`, its question, and what to do about an unknown result (AUTO-107).
    RootCred,
    RootAllow,
    RootDeny,
    RootAgain,
    RootEngine,
    PickLogFolder,
    /// Terminal page: the session's own background image.
    PickPicture,
    LogPutty,
    /// RDP: "Add folder…", and "Remove" of a shared folder by its place in the list (PROTO-107).
    ShareAdd,
    ShareRemove(u8),
    CopyCmd,
    Cancel,
    Save,
    Connect,
}

/// One Tab stop of the editor (RC2 S14.01: Tab skipped Username and Port and walked the Environment chips one by
/// one, because text fields weren't Tab stops and every chip was). The order is explicit: [`tab_order`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Stop {
    Field(Field),
    Group(Group),
    Check(Check),
    Button(Button),
}

impl From<Field> for Stop {
    fn from(f: Field) -> Stop {
        Stop::Field(f)
    }
}
impl From<Group> for Stop {
    fn from(g: Group) -> Stop {
        Stop::Group(g)
    }
}
impl From<Check> for Stop {
    fn from(c: Check) -> Stop {
        Stop::Check(c)
    }
}
impl From<Button> for Stop {
    fn from(b: Button) -> Stop {
        Stop::Button(b)
    }
}

/// MyXterm's own X server on the form, with X11 forwarding on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OwnXShape {
    /// Not on this system, or the session uses the system's ssh.
    NotOffered,
    Off,
    On,
    /// On, and the question before Full mode shows.
    Asking,
}

/// What the visible form holds beyond its type and page: everything [`tab_order`] needs, nothing else.
#[derive(Clone, Copy, Debug)]
struct Shape {
    kind: Kind,
    page: Page,
    /// Serial: the last scan found ports (one chip each).
    ports_listed: bool,
    /// Telnet or rlogin: the choice between them shows (PROTO-101).
    protocol: bool,
    /// rlogin: with a command, and with the switch for a production host.
    rlogin: (bool, bool),
    /// RDP/VNC: no tunnel host chosen, so the search field shows.
    via_search: bool,
    /// The chosen credential is in the index: Change / Forget password show.
    pw_listed: bool,
    /// "Use the folder's" shows under the login (SESS-002).
    use_folders: bool,
    /// The Change password fields are open.
    pw_fields: bool,
    /// Windows: the "stored passwords need the built-in engine" link shows.
    engine_hint: bool,
    /// The one-time code row (OTP-001).
    code: code::CodeShape,
    x11: bool,
    agent: bool,
    /// Its keys are chosen: the field for them shows.
    agent_keys: bool,
    own_x: OwnXShape,
    builtin: bool,
    root: root_choice::RootShape,
    proxy: ProxyMode,
    /// There are folders to choose from: the button of their list shows.
    folders: bool,
    putty: bool,
    raw_log: bool,
    /// The footer shows the command preview with its Copy button.
    copy_cmd: bool,
    /// "Custom…" is the environment: its name field shows after the chips.
    env_custom: bool,
    /// Local shell: "Another shell" is chosen, so its path field shows.
    shell_other: bool,
    /// VNC: the tab can open the session, so Require TLS shows.
    vnc_tls: bool,
    /// VNC: something is recorded for this host and port and the session isn't PROD: "Forget TLS record…" shows.
    tls_forget: bool,
    /// Terminal page: "Other…" is the terminal type, so its name field shows.
    term_other: bool,
    /// Terminal page: the tint is the session's own colour, so its field shows.
    tint_own: bool,
    /// Terminal page: the session has its own background image, so its file, size and strength show.
    picture_own: bool,
    /// SSH, with AI agents on: "Notes for AI agents" shows (MCP-001).
    agent_notes: bool,
    /// FTP: anonymous, so no user name and no "Sign in with".
    anonymous: bool,
    /// S3: a server of the user's choice, so its name, port, protection and addressing show.
    s3_server: bool,
    /// RDP: the shared folders, one bit each: listed, and with a usable "Allow changes" (PROTO-107). `None`:
    /// they can't be shared on this system.
    shares: Option<(u8, u8)>,
    /// RDP: a gateway is on, and with the computer's own user.
    gateway: (bool, bool),
    /// Mosh: there is a client to choose, and the built-in one's own fields show.
    mosh: (bool, bool),
    /// RDP: how many monitors are listed to choose from (0 while the choice is another one; PROTO-105).
    monitors: u8,
    /// RDP: the remote computer's keyboard layout counts, so the list of layouts shows.
    layouts: bool,
}

/// The editor's Tab order: every control of the visible form in visual order (header, type row, basic settings,
/// sign-in, name and environment, page tabs, the page, footer). Tab wraps from the last to the first.
/// MCP-001: longest notes for AI agents (the grant's limit, `myxterm_agent_policy::grants::MAX_AGENT_NOTES`).
pub(crate) const AGENT_NOTES_MAX: usize = 500;

fn root_stops(shape: root_choice::RootShape) -> Vec<Stop> {
    use root_choice::RootShape as R;
    let buttons: &[Button] = match shape {
        R::Hidden => &[],
        R::Engine => &[Button::RootEngine],
        R::Pick => &[Button::RootCred],
        R::Asking => &[Button::RootCred, Button::RootAllow, Button::RootDeny],
        R::Unsure => &[Button::RootCred, Button::RootAgain],
    };
    buttons.iter().map(|b| (*b).into()).collect()
}

/// Issue #292: the remote commands "Become root" sets.
const BECOME_SU: &str = "su -";
const BECOME_SUDO: &str = "sudo -i";
fn become_note() -> &'static str {
    tr!(
        "Runs instead of the login shell, so leaving root ends the session. su asks for the root password, sudo for yours, in the tab: type it there. Works with both SSH engines."
    )
}

/// Session types with a "Sign in with" choice (an anonymous FTP login has none).
fn signs_in(kind: Kind, anonymous: bool) -> bool {
    match kind {
        Kind::Ssh | Kind::Rdp | Kind::Telnet | Kind::Serial | Kind::S3 => true,
        Kind::Ftp => !anonymous,
        // Never a saved password: whoever is on the way could ask for it.
        Kind::Rlogin => false,
        Kind::Mosh | Kind::Vnc | Kind::Local | Kind::Web => false,
    }
}

fn tab_order(s: &Shape) -> Vec<Stop> {
    order_in(crate::edition::STORE, s)
}

/// The stops of the form in one edition: only what it shows.
fn order_in(store: bool, s: &Shape) -> Vec<Stop> {
    let mut o = every_stop(s);
    // The App Store edition has one SSH engine; the other two show while they are on, so they can be turned off.
    o.retain(|stop| match stop {
        Stop::Check(Check::Engine) => !store,
        Stop::Check(Check::X11) => !store || s.x11,
        Stop::Check(Check::Agent) => !store || s.agent,
        Stop::Group(Group::AgentHow | Group::AgentKeys) | Stop::Field(Field::AgentKeys) => !store,
        _ => true,
    });
    o
}

fn every_stop(s: &Shape) -> Vec<Stop> {
    use Button as B;
    use Check as C;
    use Field as F;
    use Group as G;
    let mut o: Vec<Stop> = vec![B::Close.into(), G::Kind.into()];
    match s.kind {
        Kind::Ssh | Kind::Mosh => {
            o.extend([Stop::from(F::Host), F::User.into(), F::Port.into()]);
            if s.kind == Kind::Ssh {
                o.push(G::OpenAs.into());
            }
        }
        Kind::Telnet | Kind::Rlogin => {
            let (rlogin, (rsh, prod)) = (s.kind == Kind::Rlogin, s.rlogin);
            if s.protocol {
                o.push(G::Cleartext.into());
            }
            o.push(F::Host.into());
            if rlogin {
                o.extend([Stop::from(F::User), F::RloginPort.into()]);
                if rsh {
                    o.push(F::RloginCommand.into());
                }
                o.push(F::RloginLocalUser.into());
                if !rsh {
                    o.push(G::RloginSize.into());
                }
            } else {
                o.push(F::TelnetPort.into());
            }
            if s.via_search {
                o.push(F::ViaQuery.into());
            }
            o.push(G::Via.into());
            if rlogin && prod {
                o.push(C::RloginProd.into());
            }
        }
        Kind::Rdp | Kind::Vnc => {
            let rdp = s.kind == Kind::Rdp;
            o.push(F::Host.into());
            if rdp {
                o.push(F::User.into());
            }
            o.push(if rdp { F::RdpPort } else { F::VncPort }.into());
            if s.via_search {
                o.push(F::ViaQuery.into());
            }
            o.push(G::Via.into());
            if rdp {
                o.push(C::Gateway.into());
                if s.gateway.0 {
                    o.extend([
                        Stop::from(F::GatewayHost),
                        F::GatewayPort.into(),
                        C::GatewaySame.into(),
                    ]);
                    if !s.gateway.1 {
                        o.push(F::GatewayUser.into());
                    }
                }
                o.extend([
                    Stop::from(C::Fullscreen),
                    C::Tofu.into(),
                    G::OpenIn.into(),
                    C::RequireNla.into(),
                    C::LegacyGraphics.into(),
                    C::Sound.into(),
                ]);
                o.push(G::Monitors.into());
                o.extend((0..s.monitors).map(|i| Stop::from(C::Screen(i))));
                o.extend([Stop::from(G::Sharp), G::RdpKeyboard.into()]);
                if s.layouts {
                    o.push(B::RdpLayout.into());
                }
                o.push(G::KeepAlive.into());
                if let Some((listed, tick)) = s.shares {
                    for i in (0..8u8).filter(|i| listed & (1 << i) != 0) {
                        if tick & (1 << i) != 0 {
                            o.push(C::ShareChanges(i).into());
                        }
                        o.push(B::ShareRemove(i).into());
                    }
                    if listed != u8::MAX {
                        o.push(B::ShareAdd.into());
                    }
                }
            } else {
                o.push(G::OpenIn.into());
                if s.vnc_tls {
                    o.push(C::RequireTls.into());
                }
                if s.tls_forget {
                    o.push(B::TlsForget.into());
                }
                if s.vnc_tls {
                    o.extend([G::VncPicture, G::VncClipboard, G::KeepAlive].map(Stop::from));
                }
            }
        }
        Kind::Local => {
            o.extend([Stop::from(F::Workdir), B::Shell.into()]);
            if s.shell_other {
                o.push(F::ShellPath.into());
            }
        }
        Kind::Web => o.extend([Stop::from(F::Url), F::User.into()]),
        Kind::Ftp => {
            o.push(F::Host.into());
            if !s.anonymous {
                o.push(F::User.into());
            }
            o.extend([
                Stop::from(F::FtpPort),
                G::FtpMode.into(),
                C::Anonymous.into(),
                F::FtpFolder.into(),
            ]);
        }
        Kind::S3 => {
            o.push(G::S3Service.into());
            if s.s3_server {
                o.extend([
                    Stop::from(F::Host),
                    F::S3Port.into(),
                    G::S3Security.into(),
                    G::S3Addressing.into(),
                ]);
            }
            o.extend([
                Stop::from(F::S3Region),
                F::User.into(),
                F::S3Bucket.into(),
                F::S3Folder.into(),
            ]);
        }
        Kind::Serial => {
            o.extend([Stop::from(F::SerialPort), B::PortsRefresh.into()]);
            if s.ports_listed {
                o.push(G::SerialPorts.into());
            }
            o.extend([
                Stop::from(G::Baud),
                F::Baud.into(),
                G::DataBits.into(),
                G::Parity.into(),
                G::StopBits.into(),
                G::Flow.into(),
            ]);
        }
    }
    if signs_in(s.kind, s.anonymous) {
        o.push(B::SignIn.into());
        if s.use_folders {
            o.push(B::UseFolders.into());
        }
        if s.kind == Kind::Ssh {
            o.extend([Stop::from(F::Key), B::PickKey.into()]);
            o.extend([C::AskSignIn, C::Monitor].map(Stop::Check));
        }
        if s.kind == Kind::Rdp {
            o.push(C::Blank.into());
        }
        if s.pw_listed {
            if !s.pw_fields {
                o.push(B::PwChange.into());
            }
            o.push(B::PwForget.into());
        }
        if s.pw_fields {
            o.extend([
                Stop::from(F::PwSecret),
                F::PwAgain.into(),
                B::PwSave.into(),
                B::PwCancel.into(),
            ]);
        }
        if s.engine_hint {
            o.push(B::EngineHint.into());
        }
        let (set_up, remove, fields, empty) = s.code;
        if set_up {
            o.push(B::CodeSet.into());
        }
        if remove {
            o.push(B::CodeRemove.into());
        }
        if fields {
            o.extend([
                Stop::from(F::CodeKey),
                B::CodePicture.into(),
                B::CodeClipboard.into(),
                B::CodeSave.into(),
                B::CodeCancel.into(),
            ]);
        }
        if empty {
            o.push(B::CodeEmpty.into());
        }
    }
    o.extend([Stop::from(F::Name), G::Env.into()]);
    if s.env_custom {
        o.push(F::EnvCustom.into());
    }
    o.push(F::Folder.into());
    if s.folders {
        o.push(B::Folders.into());
    }
    o.push(G::Pages.into());
    match s.page {
        Page::Advanced => {
            // SSH has its key on the first page, with "Sign in with".
            if s.kind == Kind::Mosh {
                if s.mosh.0 {
                    o.push(G::MoshClient.into());
                }
                o.extend([Stop::from(F::Key), B::PickKey.into()]);
                if s.mosh.1 {
                    o.extend([Stop::from(F::MoshServer), F::MoshPorts.into()]);
                }
            }
            if s.kind == Kind::Ssh {
                o.extend([
                    Stop::from(F::Certificate),
                    B::PickCertificate.into(),
                    F::RemoteCmd.into(),
                    G::Become.into(),
                ]);
                o.extend(root_stops(s.root));
                o.extend([
                    Stop::from(F::SendEnv),
                    F::Keepalive.into(),
                    C::Compress.into(),
                    C::X11.into(),
                    C::Agent.into(),
                ]);
                o.push(C::NoAutoReconnect.into());
                if s.x11 {
                    if s.own_x != OwnXShape::NotOffered {
                        o.push(C::X11Own.into());
                    }
                    match s.own_x {
                        OwnXShape::NotOffered | OwnXShape::Off => o.push(C::X11Trusted.into()),
                        OwnXShape::On => o.push(C::X11Full.into()),
                        OwnXShape::Asking => o.extend([
                            Stop::from(C::X11Full),
                            B::X11FullYes.into(),
                            B::X11FullNo.into(),
                        ]),
                    }
                }
                if s.agent {
                    o.extend([Stop::from(G::AgentHow), G::AgentKeys.into()]);
                    if s.agent_keys {
                        o.push(F::AgentKeys.into());
                    }
                }
                o.extend([
                    Stop::from(C::Engine),
                    G::FilesAuto.into(),
                    F::Forwards.into(),
                ]);
                // #346: the legacy-algorithm switches, in the order they are shown.
                o.extend([
                    Stop::from(C::LegacyKex),
                    C::LegacyGroup1.into(),
                    C::LegacyHostKey.into(),
                    C::LegacyCbc.into(),
                    C::LegacyMac.into(),
                    C::LegacyRsaSig.into(),
                ]);
            }
        }
        Page::Network => {
            o.extend([Stop::from(F::Jump), F::Timeout.into(), G::ProxyMode.into()]);
            match s.proxy {
                ProxyMode::None => {}
                ProxyMode::Command => o.push(F::ProxyCmd.into()),
                ProxyMode::Socks5 | ProxyMode::Http => {
                    o.extend([
                        Stop::from(F::ProxyHost),
                        F::ProxyPort.into(),
                        F::ProxyUser.into(),
                    ]);
                    if s.builtin {
                        o.push(B::ProxyCred.into());
                    }
                }
            }
        }
        Page::Serial => o.extend([
            Stop::from(G::Presets),
            F::BreakMs.into(),
            C::LinesOff.into(),
        ]),
        Page::Terminal => {
            if has_term_type(s.kind) {
                o.push(G::TermType.into());
                if s.term_other {
                    o.push(F::TermOther.into());
                }
            }
            o.push(G::Tint.into());
            if s.tint_own {
                o.push(F::TintColour.into());
            }
            o.extend([Stop::from(F::CursorColour), G::Picture.into()]);
            if s.picture_own {
                o.extend([
                    Stop::from(B::PickPicture),
                    G::PictureFit.into(),
                    G::PictureStrength.into(),
                ]);
            }
            o.extend([
                Stop::from(G::Bell),
                F::PasteLine.into(),
                F::PasteBlock.into(),
                F::PastePause.into(),
                G::PasteWait.into(),
            ]);
        }
        Page::Logging => {
            o.extend([
                Stop::from(G::LogMode),
                F::LogFolder.into(),
                B::PickLogFolder.into(),
                F::LogTemplate.into(),
            ]);
            if s.putty {
                o.push(B::LogPutty.into());
            }
            o.extend([Stop::from(G::LogExists), G::LogFormat.into()]);
            if !s.raw_log {
                o.push(G::LogStamps.into());
            }
        }
        Page::Bookmark => {
            o.extend([Stop::from(B::Icon), F::Notes.into()]);
            if s.agent_notes {
                o.push(F::AgentNotes.into());
            }
            o.push(C::Favorite.into());
        }
    }
    if s.copy_cmd {
        o.push(B::CopyCmd.into());
    }
    o.extend([Stop::from(B::Cancel), B::Save.into(), B::Connect.into()]);
    o
}

/// The settings pages of a session type, in tab order.
fn pages_for(kind: Kind) -> Vec<(Page, &'static str)> {
    let mut v = Vec::new();
    match kind {
        Kind::Ssh => v.extend([
            (Page::Advanced, tr!("Advanced SSH")),
            (Page::Network, tr!("Network")),
        ]),
        Kind::Mosh => v.push((Page::Advanced, tr!("SSH login"))),
        Kind::Serial => v.push((Page::Serial, tr!("Serial settings"))),
        Kind::Telnet
        | Kind::Rlogin
        | Kind::Rdp
        | Kind::Vnc
        | Kind::Local
        | Kind::Web
        | Kind::Ftp
        | Kind::S3 => {}
    }
    if has_terminal_page(kind) {
        v.push((Page::Terminal, tr!("Terminal")));
        v.push((Page::Logging, tr!("Logging")));
    }
    v.push((Page::Bookmark, tr!("Bookmark")));
    v
}

/// Tab (`forward`) or Shift+Tab from position `at` of `len` stops, wrapping within the sheet. From nowhere (the sheet
/// itself focused), Tab goes to the first stop and Shift+Tab to the last.
pub(crate) fn step(len: usize, at: Option<usize>, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (at, forward) {
        (Some(i), true) => (i + 1) % len,
        (Some(i), false) => (i + len - 1) % len,
        (None, true) => 0,
        (None, false) => len - 1,
    })
}

/// The choice an arrow key picks in a group of `len` choices whose current one is `at` (wrapping, like radio
/// buttons): ←/↑ previous, →/↓ next, Home first, End last. `None` for any other key.
fn arrow_target(key: &str, at: Option<usize>, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match key {
        "left" | "up" => Some(at.map_or(len - 1, |i| (i + len - 1) % len)),
        "right" | "down" => Some(at.map_or(0, |i| (i + 1) % len)),
        "home" => Some(0),
        "end" => Some(len - 1),
        _ => None,
    }
}

/// What a chip does when picked, by click or by arrow key.
type Pick = Rc<dyn Fn(&mut SessionEditor, &mut Window, &mut Context<SessionEditor>)>;

fn pick(
    f: impl Fn(&mut SessionEditor, &mut Window, &mut Context<SessionEditor>) + 'static,
) -> Pick {
    Rc::new(f)
}

/// The editor's proxy choice (SSH-010): none, a SOCKS5 / HTTP proxy, or a ProxyCommand argv.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ProxyMode {
    None,
    Socks5,
    Http,
    Command,
}

/// Serial ports found by the last scan: `None` while scanning.
type PortScan = Option<Result<Vec<myxterm_serial::PortInfo>, String>>;

/// One line under the type control describing the selected type.
/// The sheet: 680 px wide (DES-007 §5.9), at most 94 % of the window either way.
const SHEET_W: f32 = 680.0;
const SHEET_MAX: f32 = 0.94;
/// The sheet's side padding (`px_5`, both sides).
const SHEET_PAD: f32 = 40.0;
/// The tokens a log file name template may hold (typed by the user as written; never translated).
const LOG_NAME_TOKENS: &str =
    "{folder} {session} {host} {user} {port} {date} {time} {year} {month} {day} {pid}";

/// A type tile's side padding, and the gap between its icon and its name.
const TYPE_PAD: f32 = 4.0;
/// The selected tile: wide enough for the longest name ("Telnet", ~42 px, beside the 14 px icon).
#[cfg(test)]
const TYPE_W: f32 = 14.0 + 3.0 * TYPE_PAD + 42.0;
/// All ten names together: most are three letters (~26 px), "Telnet" ~42, "Serial" and "Local" ~36.
const TYPE_NAMES_W: f32 = 6.0 * 26.0 + 42.0 + 3.0 * 36.0;
/// The type row with every name shown: each tile as wide as its name needs (the rest is shared out), 2 px apart, in a
/// 2 px frame.
const TYPE_ROW_NAMED_W: f32 = KINDS.len() as f32 * (14.0 + 3.0 * TYPE_PAD)
    + TYPE_NAMES_W
    + (KINDS.len() - 1) as f32 * 2.0
    + 4.0;
/// The type row with only the selected type named: the others are icon tiles (checked by the tests against the
/// smallest window).
#[cfg(test)]
const TYPE_ROW_COMPACT_W: f32 =
    (KINDS.len() - 1) as f32 * (14.0 + 2.0 * TYPE_PAD + 2.0) + TYPE_W + 4.0;
/// Cancel, Save and Save & connect with their gaps: they never shrink.
const FOOTER_BUTTONS_W: f32 = 300.0;
/// The three keyboard hints (⌘↩ save · ⇧⌘↩ connect · tab next) with their gaps.
const FOOTER_HINTS_W: f32 = 280.0;

/// What the editor shows in a window `window_w` px wide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EditorFit {
    /// Every type tile shows its name (else only the selected one; the others are icons with a tooltip).
    type_labels: bool,
    /// The footer shows the keyboard hints beside the buttons.
    key_hints: bool,
}

/// RC1 S13.05: at the smallest window (480 px) the type row clipped its last name and the footer cut off most of
/// Save & connect. What doesn't fit gives way (names, then hints) so every control stays on screen.
fn editor_fit(window_w: f32) -> EditorFit {
    let inner = SHEET_W.min(window_w * SHEET_MAX) - SHEET_PAD;
    EditorFit {
        type_labels: inner >= TYPE_ROW_NAMED_W,
        key_hints: inner >= FOOTER_BUTTONS_W + FOOTER_HINTS_W,
    }
}

fn kind_blurb(k: Kind) -> &'static str {
    match k {
        Kind::Ssh => tr!("Terminal and files over SSH."),
        Kind::Mosh if crate::mosh_tab::CAN_START => tr!(
            "Goes on after sleep and a change of network: with this computer's mosh, or with MyXterm's own Mosh-compatible client (preview)."
        ),
        Kind::Mosh => built_in_mosh(),
        Kind::Telnet => tr!("Plain-text terminal for legacy devices. Unencrypted."),
        Kind::Rlogin => tr!("Old Unix remote terminal or command. Unencrypted."),
        Kind::Serial => tr!("A console port on this computer (USB or built-in)."),
        Kind::Rdp => {
            tr!(
                "Remote desktop (Windows, xrdp, GNOME): in a MyXterm tab or the system RDP client, as set in \u{201c}Open in\u{201d} below."
            )
        }
        Kind::Vnc => tr!("Remote screen, in a MyXterm tab or the system VNC viewer."),
        Kind::Local => tr!("A shell on this computer."),
        Kind::Web => tr!(
            "A device's web page, opened in a MyXterm tab. MyXterm keeps the address and the login name, never a password."
        ),
        Kind::Ftp => tr!("Files on an FTP server, in the Commander. No terminal."),
        Kind::S3 => tr!("Files in S3 buckets, in the Commander. No terminal."),
    }
}

/// What the built-in Mosh client does and doesn't (PROTO-112).
fn built_in_mosh() -> &'static str {
    tr!(
        "Mosh-compatible (preview). The session goes on after sleep and a change of network, but it ends when MyXterm closes or updates. The host needs mosh-server and an open UDP port. No local echo yet, no scrollback, no log, no files, no tunnels."
    )
}

/// The checks a Mosh tab makes when it opens, for the client it would use.
fn check_mosh(e: &Entry) -> Result<(), String> {
    match crate::mosh_tab::client(e) {
        MoshClient::BuiltIn => crate::mosh_tab::built_in(e).map(|_| ()),
        MoshClient::System => connect::mosh_command(
            e,
            std::path::Path::new("mosh"),
            "ssh",
            None,
            &[("LANG", Some("C.UTF-8"))],
        )
        .map(|_| ()),
    }
}

fn kind_name(k: Kind) -> &'static str {
    k.name()
}

/// A value that can be changed below the session list, without this window (`session_details`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    Name,
    Host,
    User,
    Port,
    Notes,
}

impl Detail {
    /// It says where the session leads, or as whom.
    pub fn leads(self) -> bool {
        matches!(self, Detail::Host | Detail::User | Detail::Port)
    }

    /// The longest text of its field here.
    pub fn max_len(self) -> usize {
        match self {
            Detail::Name => 128,
            Detail::Host | Detail::User | Detail::Notes => 1024,
            Detail::Port => 5,
        }
    }
}

/// The type tiles, in display order.
const KINDS: [Kind; KIND_COUNT] = [
    Kind::Ssh,
    Kind::Mosh,
    Kind::Telnet,
    Kind::Serial,
    Kind::Rdp,
    Kind::Vnc,
    Kind::Ftp,
    Kind::S3,
    Kind::Web,
    #[cfg(not(feature = "mac-app-store"))]
    Kind::Local,
];

/// The App Store edition offers no local shell (`edition::has_kind`).
const KIND_COUNT: usize = if crate::edition::STORE { 9 } else { 10 };

const ENVIRONMENTS: [Option<&str>; 4] = [None, Some("prod"), Some("staging"), Some("lab")];

/// Two environment tags are the same chip: case and surrounding spaces ignored, and a built-in's other spellings
/// (`production`, `prd`, `live`, `stage`, `stg`) are that built-in.
fn same_env(a: &str, b: &str) -> bool {
    fn canon(e: &str) -> String {
        if myxterm_sessions::is_prod_alias(e) {
            return "prod".into();
        }
        match e.trim().to_lowercase().as_str() {
            "stage" | "stg" => "staging".into(),
            other => other.to_string(),
        }
    }
    canon(a) == canon(b)
}

/// What S3-compatible servers mostly call their region; a new session has it unless something else is typed.
const S3_USUAL_REGION: &str = "us-east-1";

/// The longest custom environment name, in characters: it is a tag on the identity strip and in the tree.
pub(crate) const ENV_CUSTOM_MAX: usize = 12;

/// Whether `env` has a chip of its own: a built-in environment (any of its spellings) or an installed custom label.
fn env_has_chip(env: &str) -> bool {
    ENVIRONMENTS.iter().flatten().any(|b| same_env(b, env))
        || myxterm_sessions::env_labels::installed().get(env).is_some()
}

/// A session's environment opens as "Custom…" when it is set and has no chip (typed in the editor before, imported
/// as "dev" or "qa", or a label since removed from Settings): kept as it is, never dropped.
fn opens_as_custom(env: Option<&str>) -> bool {
    env.is_some_and(|e| !e.trim().is_empty() && !env_has_chip(e))
}

/// The custom environment the name field holds: trimmed, `None` when empty. The editor checks it at Save
/// ([`check_custom_env`]); a name that is one of the production words is PROD everywhere (`is_prod_env`).
fn custom_env(text: &str) -> Option<String> {
    let t = text.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// A custom environment name: at most [`ENV_CUSTOM_MAX`] characters, letters, digits, spaces, `-`, `_` and `.`.
fn check_custom_env(name: &str) -> Result<(), String> {
    if name.chars().count() > ENV_CUSTOM_MAX {
        return Err(tr!(
            "environment: at most {max} characters",
            max = ENV_CUSTOM_MAX
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
    {
        return Err(tr!("environment: letters, digits, spaces, - _ and . only").into());
    }
    Ok(())
}

struct TypedAddress {
    user: Option<String>,
    host: String,
    port: Option<u16>,
}

/// What a host field holds when it is more than a host: `user@host`, `host:port`, both, or an `ssh://` address.
fn typed_address(text: &str) -> Option<TypedAddress> {
    let text = text.trim();
    let rest = text.strip_prefix("ssh://").unwrap_or(text);
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    let (user, host, port) = connect::parse_destination(rest).ok()?;
    // Two of them: a gateway's login, which only the user can take apart.
    let clear = user.as_ref().is_none_or(|u| !u.contains('@')) && port != Some(0);
    (clear && host != text).then_some(TypedAddress { user, host, port })
}

/// The fields only S3 sessions have (PROTO-007); the server is the host field, the access key ID the user field.
struct S3Form {
    service: S3Service,
    security: S3Security,
    addressing: S3Addressing,
    port: Entity<TextInput>,
    region: Entity<TextInput>,
    bucket: Entity<TextInput>,
    folder: Entity<TextInput>,
}

pub struct SessionEditor {
    base: Entry,
    is_new: bool,
    kind: Kind,
    page: Page,
    host: Entity<TextInput>,
    user: Entity<TextInput>,
    port: Entity<TextInput>,
    /// Web sessions (PROTO-008): the address as typed.
    url: Entity<TextInput>,
    key: Entity<TextInput>,
    /// SSH: the user certificate (SSH-006).
    certificate: Entity<TextInput>,
    agent_keys: Entity<TextInput>,
    /// Mosh (PROTO-112).
    mosh_client: Option<MoshClient>,
    mosh_server: Entity<TextInput>,
    mosh_ports: Entity<TextInput>,
    remote_cmd: Entity<TextInput>,
    send_env: Entity<TextInput>,
    keepalive: Entity<TextInput>,
    /// Issue #335: the session's forwards (see `myxterm_sessions::parse_forward_lines`).
    forwards: Entity<TextInput>,
    /// Network listeners already allowed on this computer: a rule with `allow-network` that isn't is listed for a
    /// second Save (M6.1, M6.3).
    forward_consent: crate::session_forwards::Consent,
    jump: Entity<TextInput>,
    timeout: Entity<TextInput>,
    /// Proxy (SSH-010): mode, server fields, the ProxyCommand line and the proxy password's credential.
    proxy_mode: ProxyMode,
    proxy_host: Entity<TextInput>,
    proxy_port: Entity<TextInput>,
    proxy_user: Entity<TextInput>,
    proxy_cmd: Entity<TextInput>,
    proxy_credential: Option<String>,
    name: Entity<TextInput>,
    folder: Entity<TextInput>,
    notes: Entity<TextInput>,
    /// MCP-001: notes for AI agents (never the `notes` above), shown only where [`Self::agent_notes_shown`].
    agent_notes: Entity<TextInput>,
    /// See [`Self::set_agent_notes_allowed`].
    agent_notes_allowed: bool,
    /// The notes are a team's (TEAM-001): who wrote them, and whether they are others than those that were seen last.
    team_notes: Option<(String, bool)>,
    /// The page with the notes was drawn.
    notes_drawn: std::cell::Cell<bool>,
    workdir: Entity<TextInput>,
    shell_path: Entity<TextInput>,
    serial_port: Entity<TextInput>,
    baud: Entity<TextInput>,
    break_ms: Entity<TextInput>,
    /// Terminal page (TERM-126): the terminal type, and the name typed after "Other…".
    term_pick: TermPick,
    term_text: Entity<TextInput>,
    /// Terminal page (issue #330): "Background tint: None".
    tint: TintPick,
    tint_text: Entity<TextInput>,
    cursor_text: Entity<TextInput>,
    /// Terminal page (APP-123): the picture is kept while another choice is picked.
    picture_pick: PicturePick,
    picture: Picture,
    /// Terminal page (TERM-109); `None`: as in Settings.
    bell: Option<BellMode>,
    /// A slow paste (TERM-104).
    paste_line: Entity<TextInput>,
    paste_block: Entity<TextInput>,
    paste_pause: Entity<TextInput>,
    paste_wait: PasteWait,
    /// Bookmark page (issue #343): the icon id as stored (one this build doesn't draw is kept as it is).
    icon: Option<String>,
    /// The icon picker, while open.
    icon_picker: Option<(Entity<crate::list_picker::ListPicker>, Subscription)>,
    icon_uses: crate::own_icons::Uses,
    icon_failed: crate::own_icons::Failed,
    /// The list of folders while it is open.
    folder_list: Option<(Entity<crate::list_picker::ListPicker>, Subscription)>,
    /// The mouse button went down on a list's button while the list was open: that closes it, and the click doesn't open
    /// it again.
    press_closes: bool,
    /// The open list of saved logins, and the button it belongs to ("Sign in with" or the proxy's password).
    login_list: Option<(
        Button,
        (Entity<crate::list_picker::ListPicker>, Subscription),
    )>,
    telnet_port: Entity<TextInput>,
    rdp_port: Entity<TextInput>,
    ftp_port: Entity<TextInput>,
    ftp_folder: Entity<TextInput>,
    ftp_mode: myxterm_sessions::ftp::FtpMode,
    ftp_anonymous: bool,
    s3: S3Form,
    vnc_port: Entity<TextInput>,
    /// RDP/VNC: full screen, FreeRDP trust-on-first-use, and the saved SSH session carrying a tunnel.
    fullscreen: bool,
    cert_tofu: bool,
    /// RDP: open in a MyXterm tab (Some(true)), the system client (Some(false)) or as Settings says (None).
    embed: Option<bool>,
    /// RDP in a tab: NLA required (otherwise NLA and TLS are offered, TLS only with the user's consent per host).
    require_nla: bool,
    /// RDP in a tab: the account has no password (issue #471).
    blank_password: bool,
    /// RDP in a tab: no graphics pipeline (bitmap updates only).
    legacy_graphics: bool,
    /// RDP in a tab: play the remote computer's sound (PROTO-107).
    play_sound: bool,
    /// RDP in a tab: folders of this computer the remote computer sees (PROTO-107).
    shares: shares::Shares,
    gateway: gateway::GatewayForm,
    rlogin: rlogin::RloginForm,
    /// RDP and VNC in a tab: keep-alive interval in minutes (issue #288), None = off.
    keep_alive: Option<u16>,
    /// VNC in a tab: JPEG pictures (issue #422); the shared clipboard (PROTO-114), None = on unless PROD.
    fast_picture: bool,
    vnc_clipboard: Option<bool>,
    /// … and a server that can't ask gets the text with the keyboard.
    vnc_clip_click: bool,
    /// RDP in a tab: sharp picture on a scaled display (issue #354), None = as in Settings.
    sharp_picture: Option<bool>,
    /// RDP in a tab: whose keyboard layout counts (issue #544), and the open list of layouts.
    rdp_keyboard: Option<myxterm_sessions::RdpKeyboard>,
    layout_menu: Option<(Entity<crate::list_picker::ListPicker>, Subscription)>,
    /// RDP in a tab: the monitors that show the desktop (PROTO-105), None = its tab.
    monitors: Option<myxterm_sessions::RdpMonitors>,
    /// VNC in a tab: TLS only (sessions.toml `require_tls`).
    require_tls: bool,
    /// VNC: what was recorded for (via, host, port) when the editor opened, when the tunnel hosts arrived or after
    /// Forget.
    vnc_tls_known: Option<(VncIdentity, crate::vnc_view::TlsKnown)>,
    tls_forget_armed: bool,
    /// See [`Self::set_vnc_tab_possible`].
    vnc_tab_possible: bool,
    /// The saved session is PROD (Forget is never offered for it, whatever the unsaved chip says).
    saved_prod: bool,
    /// The result of "Forget TLS record…" (text, error).
    tls_note: Option<(String, bool)>,
    tunnel_via: Option<String>,
    /// Saved SSH sessions offered as tunnel carriers.
    tunnel_hosts: Vec<TunnelHost>,
    /// Search over saved SSH sessions for the RDP/VNC tunnel (no chip wall, no preselection: UI review R2).
    via_query: Entity<TextInput>,
    /// Local shell: detected shells (`None` while detecting), and the chosen shell path or WSL distribution.
    shells: Option<Vec<crate::shells::Profile>>,
    shell: Option<String>,
    /// "Another shell": the path typed in `shell_path` is the shell (issue #456).
    shell_other: bool,
    /// The saved shell's path is no program on this computer (looked up with the scan).
    shell_gone: bool,
    /// The drop-down list of shells while it is open.
    shell_menu: Option<(Entity<crate::list_picker::ListPicker>, Subscription)>,
    wsl_distro: Option<String>,
    _shell_scan: Option<Task<()>>,
    data_bits: u8,
    parity: Parity,
    stop_bits: u8,
    flow: Flow,
    /// DTR and RTS stay off (SER-104).
    lines_off: bool,
    ports: PortScan,
    _scan: Option<Task<()>>,
    compression: bool,
    x11: bool,
    /// Trusted X11 forwarding (only with `x11`).
    x11_trusted: bool,
    /// MyXterm's own X server (only with `x11`, where [`Self::own_x_offered`]).
    x11_own: Option<myxterm_sessions::OwnXServer>,
    /// The question before Full mode is open.
    x11_full_asked: bool,
    root: root_choice::RootChoice,
    own_x_offered: bool,
    /// Update checks run by themselves: they bring the notice that switches a flawed X server off.
    update_checks: bool,
    agent: agent::AgentForm,
    /// "Never reconnect automatically" (issue #327, Fable S2).
    no_auto_reconnect: bool,
    ask_sign_in: bool,
    /// "Open as: Files only" (SFTP-110).
    files_only: bool,
    no_monitor: bool,
    /// Which SSH implementation opens the terminal (ADR-0004).
    engine: Engine,
    /// Legacy algorithms for old network equipment (#346): each switch separate, off by default.
    legacy: myxterm_sessions::SshLegacy,
    /// "Open Files automatically" for this session (issue #348); `None` = as in Settings.
    files_auto: Option<bool>,
    favorite: bool,
    env: Option<String>,
    /// "Custom…" is picked: `env` is what `env_text` holds.
    env_custom: bool,
    env_text: Entity<TextInput>,
    folders: Vec<String>,
    /// Named credentials (id, label) for the picker; `credential` is the chosen id.
    credentials: Vec<(String, String)>,
    /// Ids that name the passphrase of a key: no login, never sent to a host.
    key_passphrases: Vec<String>,
    credential: Option<String>,
    /// What the session's folder has for signing in (SESS-002).
    from_folder: from_folder::FromFolder,
    /// "Change password" fields for the chosen credential, while open.
    pw_change: Option<PasswordChange>,
    /// "Forget password" pressed once: the next press deletes it.
    pw_forget_armed: bool,
    /// A Change / Forget running on the vault thread (BUG-019): what it is doing.
    pw_busy: Option<String>,
    /// The one-time code of this destination (OTP-001).
    code: code::CodeRow,
    /// The outcome of the last Change / Forget: text and whether it failed.
    pw_notice: Option<(String, bool)>,
    _pw_task: Option<gpui::Task<()>>,
    error: Option<String>,
    /// Risky PROD changes awaiting a second, explicit Save (DES-005 M9 / UI_SPEC §5).
    confirm: Option<Vec<String>>,
    /// Logging page (TERM-014): `None` = the app setting.
    log_mode: LogMode,
    /// REC-001: "Record every connection".
    record: bool,
    log_folder: Entity<TextInput>,
    log_template: Entity<TextInput>,
    log_if_exists: Option<LogIfExists>,
    log_format: Option<LogFormat>,
    log_stamps: Option<LogStamps>,
    /// Settings → Logging, for the "App setting" values and the preview.
    app_log: crate::app_settings::LogSettings,
    copied: bool,
    focus: FocusHandle,
    /// The scrolling body between the header and the footer (Tab keeps the focused field in view).
    body_scroll: crate::page_scroll::PageScroll,
    /// Focus handles of the stops that aren't text fields (made on first use).
    handles: RefCell<HashMap<Stop, FocusHandle>>,
    /// The stops the last render drew, in paint order: Tab never moves to one that isn't on screen.
    rendered: RefCell<Vec<Stop>>,
    /// Where the last frame painted each non-field stop (Tab scrolls the body to it).
    stop_bounds: Rc<RefCell<HashMap<Stop, gpui::Bounds<gpui::Pixels>>>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<EditorEvent> for SessionEditor {}

impl Focusable for SessionEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// One line under the engine checkbox: what the choice means.
/// Under the X11 options (SSH-018).
/// The "Legacy algorithms" group's text (#346): what they are for, the risk, and what MyXterm does and doesn't do.
/// Issue #335: what the Forwards field takes and where each engine shows them. The rule syntax (`L`, `R`, `D`, `;`,
/// `allow-network`, `-L/-R/-D`) goes in as values, never as words of the text (APP-111 review M8): the user types
/// them as they are in every language. Made once per language and kept (the row takes `&'static str`).
fn forwards_hint() -> &'static str {
    static MADE: [std::sync::OnceLock<String>; 9] = [const { std::sync::OnceLock::new() }; 9];
    MADE[myxterm_l10n::current() as usize].get_or_init(|| {
        tr!(
            "{l} local port \u{2192} host:port, {r} server port \u{2192} host:port, {d} SOCKS port; separated by `{sep}`. They listen on this computer's loopback (127.0.0.1) unless a rule names another address and ends with {allow}, which also needs a second Save on this computer. They run over this tab's own connection, in the first tab of the session only. MyXterm's engine shows each forward's state in the tab menu; system ssh gets them as {flags} and reports problems in the terminal.",
            l = "L",
            r = "R",
            d = "D",
            sep = ";",
            allow = myxterm_sessions::ALLOW_NETWORK,
            flags = "-L/-R/-D"
        )
    })
}

fn legacy_hint() -> &'static str {
    tr!(
        "Off unless a device offers nothing newer. They are weaker than the defaults, so turn on only what the device needs. Offered after every modern algorithm, for this host only (never a jump host), never turned on by themselves; the connection strip shows when they are allowed and when they are in use. 3DES is not offered."
    )
}

/// Short names of the switches that are on (PROD change confirmation).
fn legacy_labels(l: &myxterm_sessions::SshLegacy) -> Vec<&'static str> {
    crate::connect::legacy_algorithms(l).allowed()
}

fn x11_hint() -> &'static str {
    tr!(
        "Untrusted (the default) limits what remote X programs can see and needs the xauth program; some programs only work trusted. Needs a local X server: XQuartz on macOS, VcXsrv or X410 on Windows."
    )
}

fn engine_hint(e: Engine) -> &'static str {
    match e {
        Engine::Builtin => {
            tr!(
                "Sign-in in the tab, stored passwords, and Files over the same connection. Of ~/.ssh/config it uses only IdentityAgent."
            )
        }
        Engine::System if cfg!(windows) => {
            tr!(
                "Off: the system ssh in the terminal. Windows OpenSSH can't share the connection, so Files signs in again."
            )
        }
        Engine::System => {
            tr!("Off: your system ssh (reads ~/.ssh/config, asks for passwords in the terminal).")
        }
    }
}

fn opt(s: &Option<String>) -> &str {
    s.as_deref().unwrap_or("")
}

fn num<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

fn none_if_empty(s: String) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn parse_num<T: std::str::FromStr>(what: &str, s: &str) -> Result<Option<T>, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    s.parse().map(Some).map_err(|_| {
        if s.bytes().all(|b| b.is_ascii_digit()) {
            tr!("{what}: {s} is too large", what = what, s = s)
        } else {
            tr!("{what}: `{s}` is not a number", what = what, s = s)
        }
    })
}

/// The Save and Save & connect labels. While risky PROD changes wait for their second Save, the buttons say that
/// the next press confirms them (S13.02: the first Save of a PROD removal looked like it did nothing).
pub(crate) fn save_labels(confirm_pending: bool) -> (&'static str, &'static str) {
    if confirm_pending {
        (
            tr!(button, "Confirm save"),
            tr!(button, "Confirm & connect"),
        )
    } else {
        (tr!("Save"), tr!("Save & connect"))
    }
}

/// Whether this Save only asks: there are risky PROD changes and they are not exactly the ones already shown (a
/// second Save of the same changes applies them; any edit in between asks again).
pub(crate) fn needs_confirm(risky: &[String], shown: Option<&[String]>) -> bool {
    !risky.is_empty() && shown != Some(risky)
}

/// The footer line shown after the first Save of risky PROD changes: what changes, and that one more Save applies it.
pub(crate) fn confirm_text(risky: &[String]) -> String {
    // The change list is English (a diff: see `risky_changes`), so the test is not about words of the interface.
    let removes_prod = risky.iter().any(|r| r.starts_with("environment: ")); // l10n: not-ui change list key
    let changes = risky.join("; ");
    if removes_prod {
        tr!(
            safety,
            "Removes the PROD mark: {changes}. Nothing is saved yet: press Confirm save (or Confirm & connect) to apply.",
            changes = changes
        )
    } else {
        tr!(
            safety,
            "Changes a PROD session: {changes}. Nothing is saved yet: press Confirm save (or Confirm & connect) to apply.",
            changes = changes
        )
    }
}

/// Changes to an existing PROD session that change *where* or *how* it connects, or lower its environment.
/// Issue #335 (M6.1, M6.3): the forwards of `new` that would accept connections from the network and aren't allowed on
/// this computer yet. Saving them is the opt-in, so the first Save lists them and only a second Save goes through,
/// for every session (an imported or shared one included).
pub(crate) fn new_network_listeners(
    new: &Entry,
    consent: &crate::session_forwards::Consent,
) -> Vec<String> {
    if new.kind != Kind::Ssh {
        return Vec::new();
    }
    new.ssh
        .forwards
        .iter()
        .filter(|f| f.network && f.listens_on_network())
        .filter(|f| new.id.is_empty() || !consent.allows(&f.consent_key(&new.id)))
        .map(|f| {
            format!(
                "forward {} accepts connections from the network on this computer", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
                f.label()
            )
        })
        .collect()
}

pub(crate) fn risky_changes(old: &Entry, new: &Entry, is_new: bool) -> Vec<String> {
    let is_prod = |e: &Entry| {
        e.environment
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env)
    };
    if is_new || !is_prod(old) {
        return Vec::new();
    }
    let show = |v: Option<&str>| v.filter(|s| !s.is_empty()).unwrap_or("(none)").to_string();
    let mut out = Vec::new();
    let mut diff = |what: &str, a: Option<&str>, b: Option<&str>| {
        if a.unwrap_or("") != b.unwrap_or("") {
            out.push(format!("{what}: {} → {}", show(a), show(b)));
        }
    };
    diff("host", Some(&old.host), Some(&new.host));
    diff("user", old.user.as_deref(), new.user.as_deref());
    let (op, np) = (
        old.port.map(|p| p.to_string()),
        new.port.map(|p| p.to_string()),
    );
    diff("port", op.as_deref(), np.as_deref());
    diff("jump hosts", old.jump.as_deref(), new.jump.as_deref()); // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
    diff(
        "key file", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        old.identity_file.as_deref(),
        new.identity_file.as_deref(),
    );
    diff(
        "certificate file", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        old.ssh.certificate_file.as_deref(),
        new.ssh.certificate_file.as_deref(),
    );
    diff(
        "mosh-server", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        old.mosh.server.as_deref(),
        new.mosh.server.as_deref(),
    );
    diff(
        "UDP ports", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        old.mosh.ports.as_deref(),
        new.mosh.ports.as_deref(),
    );
    diff(
        "remote command", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        old.ssh.remote_command.as_deref(),
        new.ssh.remote_command.as_deref(),
    );
    let env = |e: &Entry| (!e.ssh.env.is_empty()).then(|| connect::join_args(&e.ssh.env));
    diff(
        "environment variables", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        env(old).as_deref(),
        env(new).as_deref(),
    );
    // Issue #335: a PROD session's forwards are part of what it reaches.
    let (of, nf) = (
        myxterm_sessions::forward_lines(&old.ssh.forwards),
        myxterm_sessions::forward_lines(&new.ssh.forwards),
    );
    diff("forwards", Some(&of), Some(&nf));
    let root = |e: &Entry| e.ssh.root_password.as_ref().map(|r| r.credential.clone());
    diff(
        "root password", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        root(old).as_deref(),
        root(new).as_deref(),
    );
    diff(
        "credential",
        old.credential.as_deref(),
        new.credential.as_deref(),
    );
    let own = |on: bool| Some(if on { "not used" } else { "used" }); // l10n: not-ui change list: an English diff
    diff(
        "the folder's sign-in", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        own(old.own.sign_in),
        own(new.own.sign_in),
    );
    diff(
        "the folder's \"become root\"", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        own(old.own.root),
        own(new.own.root),
    );
    let proxy = |e: &Entry| match (&e.ssh.proxy, e.ssh.proxy_command.is_empty()) {
        (Some(p), _) => Some(format!(
            "{} {}:{}",
            match p.kind {
                ProxyKind::Socks5 => "socks5",
                ProxyKind::Http => "http",
            },
            p.host,
            p.port
        )),
        (None, false) => Some(connect::join_args(&e.ssh.proxy_command)),
        (None, true) => None,
    };
    diff("proxy", proxy(old).as_deref(), proxy(new).as_deref());
    if !is_prod(new) {
        diff(
            "environment",
            old.environment.as_deref(),
            new.environment.as_deref(),
        );
    }
    // Plain FTP to a PROD host is what the unencrypted card asks about; the change itself is shown here too.
    let ftp = |e: &Entry| {
        (e.kind == Kind::Ftp).then(|| {
            let anonymous = if e.ftp.anonymous { " anonymous" } else { "" };
            format!("{}{anonymous}", e.ftp.mode.scheme())
        })
    };
    diff("protocol", ftp(old).as_deref(), ftp(new).as_deref());
    let s3 = |e: &Entry| (e.kind == Kind::S3).then(|| e.label());
    diff("s3 server", s3(old).as_deref(), s3(new).as_deref()); // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
    diff(
        "serial port", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        Some(&old.serial.port),
        Some(&new.serial.port),
    );
    diff(
        "tunnel via", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        old.desktop.tunnel_via.as_deref(),
        new.desktop.tunnel_via.as_deref(),
    );
    let gateway = |e: &Entry| {
        let g = e.desktop.gateway.as_ref()?;
        let same = if g.same_user { ", same password" } else { "" }; // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        Some(format!("{}{same}", g.address()))
    };
    diff("gateway", gateway(old).as_deref(), gateway(new).as_deref());
    // A PROD web session's address is what it reaches; the list shows it without its query (a token stays unshown).
    if old.web.url != new.web.url {
        let shown = |u: &str| {
            myxterm_sessions::web::parse_url(u)
                .map(|w| w.shown)
                .unwrap_or_else(|_| "(invalid)".into()) // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        };
        out.push(format!(
            "address: {} → {}", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
            shown(&old.web.url),
            shown(&new.web.url)
        ));
    }
    if old.kind != new.kind {
        out.push(format!(
            "type: {} → {}",
            kind_name(old.kind),
            kind_name(new.kind)
        ));
    }
    out.extend(agent::widened(&old.ssh, &new.ssh));
    // #346: allowing weaker algorithms on PROD is confirmed like any other widening.
    let added: Vec<&str> = legacy_labels(&new.ssh.legacy)
        .into_iter()
        .filter(|l| !legacy_labels(&old.ssh.legacy).contains(l))
        .collect();
    if !added.is_empty() {
        out.push(format!("legacy algorithms allowed: {}", added.join(", "))); // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
    }
    // Trusted X11 gives the host full access to this display (UI_SPEC §5: widening access on PROD is confirmed).
    let x11 = |e: &Entry| match e.ssh.x11_mode() {
        myxterm_sessions::X11Forward::Off => "off",
        myxterm_sessions::X11Forward::Untrusted => "untrusted",
        myxterm_sessions::X11Forward::Trusted => "trusted",
    };
    let own = |e: &Entry| match e.ssh.x11_own.filter(|_| e.ssh.x11) {
        None => "off",
        Some(myxterm_sessions::OwnXServer::Limited) => "limited",
        Some(myxterm_sessions::OwnXServer::Full) => "full",
    };
    if own(new) != "off" && own(old) != own(new) {
        let (from, to) = (own(old), own(new));
        out.push(format!("MyXterm's own X server: {from} → {to}")); // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
    }
    if new.ssh.x11_mode() == myxterm_sessions::X11Forward::Trusted
        && old.ssh.x11_mode() != new.ssh.x11_mode()
    {
        out.push(format!("X11 forwarding: {} → trusted", x11(old))); // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
    }
    // Whether and where a production record exists (SESSION_LOGGING_R1 M8).
    if new.log.mode == LogMode::Never && old.log.mode != LogMode::Never {
        out.push(format!(
            "log automatically: {} → never", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
            log_mode_name(old.log.mode)
        ));
    }
    let mut diff = |what: &str, a: Option<&str>, b: Option<&str>| {
        if a.unwrap_or("") != b.unwrap_or("") {
            out.push(format!(
                "{what}: {} → {}",
                a.filter(|s| !s.is_empty()).unwrap_or("(app setting)"), // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
                b.filter(|s| !s.is_empty()).unwrap_or("(app setting)") // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
            ));
        }
    };
    diff(
        "log folder", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        old.log.folder.as_deref(),
        new.log.folder.as_deref(),
    );
    diff(
        "log file name", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        old.log.template.as_deref(),
        new.log.template.as_deref(),
    );
    let ie = |o: Option<LogIfExists>| o.map(if_exists_name);
    diff(
        "if the log exists", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        ie(old.log.if_exists),
        ie(new.log.if_exists),
    );
    out
}

fn log_mode_name(m: LogMode) -> &'static str {
    match m {
        LogMode::Follow => "app setting", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        LogMode::Always => "always",
        LogMode::Never => "never",
    }
}

fn if_exists_name(m: LogIfExists) -> &'static str {
    match m {
        LogIfExists::New => "new file", // l10n: not-ui change list: an English diff, compared as text (see risky_changes)
        LogIfExists::Append => "append",
    }
}

impl SessionEditor {
    /// `entry`: `None` for a new session; `folder` preselects a folder for new sessions.
    pub fn new(
        entry: Option<&Entry>,
        folder: Vec<String>,
        folders: Vec<Vec<String>>,
        credentials: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SessionEditor {
        let is_new = entry.is_none();
        let base = entry.cloned().unwrap_or_else(|| Entry {
            folder,
            ..Entry::default()
        });
        let mut subs = Vec::new();
        let mut field = |ph: &str, v: &str, mono: bool, max: usize, cx: &mut Context<Self>| {
            let input = cx.new(|cx| {
                let t = TextInput::new(ph, v, cx).max_len(max);
                if mono { t.mono() } else { t }
            });
            subs.push(
                cx.subscribe(&input, |this: &mut Self, _, _: &InputEvent, cx| {
                    this.error = None;
                    this.confirm = None;
                    this.copied = false;
                    cx.notify();
                }),
            );
            input
        };
        let e = &base;
        let host = field(tr!("server.example or 192.0.2.10"), &e.host, true, 253, cx);
        // Bytes, not characters: an RDP name may be 256 characters of any script (SSH still checks its own 64).
        let user = field(tr!("login (optional)"), opt(&e.user), true, 1024, cx);
        let port = field("22", &num(e.port), true, 5, cx);
        // Characters, not bytes, are checked at Save (2048); the field takes the bytes of that many.
        let url = field(
            "https://192.0.2.10:8443/",
            &e.web.url,
            true,
            myxterm_sessions::web::MAX_URL_LEN * 4,
            cx,
        );
        let key = field(
            tr!("agent keys by default, or ~/.ssh/id_ed25519"),
            opt(&e.identity_file),
            true,
            1024,
            cx,
        );
        let certificate = field(
            tr!("the key's own -cert.pub file, or a path"),
            opt(&e.ssh.certificate_file),
            true,
            1024,
            cx,
        );
        let agent_keys = field(
            "SHA256:…", // l10n: not-ui a fingerprint
            &agent::keys_text(&e.ssh),
            true,
            2048,
            cx,
        );
        let mosh_client = e.mosh.client;
        let mosh_server = field(
            myxterm_moshterm::PROGRAM,
            opt(&e.mosh.server),
            true,
            256,
            cx,
        );
        let mosh_ports = field("60000-61000", opt(&e.mosh.ports), true, 16, cx);
        let remote_cmd = field(
            tr!("e.g. sudo -i   (runs instead of the login shell)"),
            opt(&e.ssh.remote_command),
            true,
            1024,
            cx,
        );
        let send_env = field(
            "LANG=de_DE.UTF-8 EDITOR=vim", // l10n: not-ui example values
            &connect::join_args(&e.ssh.env),
            true,
            4096,
            cx,
        );
        let keepalive = field(
            tr!(ctx = "placeholder", "off"),
            &num(e.ssh.keepalive_secs),
            true,
            4,
            cx,
        );
        let forwards = field(
            tr!("e.g. L 8080 db:5432; D 1080; R 9000 localhost:3000"),
            &myxterm_sessions::forward_lines(&e.ssh.forwards),
            true,
            2048,
            cx,
        );
        let jump = field(
            tr!("user@bastion:22, user@inner   (in order)"),
            opt(&e.jump),
            true,
            1024,
            cx,
        );
        let timeout = field(
            tr!("system default"),
            &num(e.ssh.connect_timeout_secs),
            true,
            4,
            cx,
        );
        let px = e.ssh.proxy.as_ref();
        let proxy_host = field(
            tr!("proxy.example or 192.0.2.1"),
            px.map(|p| p.host.as_str()).unwrap_or(""),
            true,
            253,
            cx,
        );
        let proxy_port = field("1080 / 3128", &num(px.map(|p| p.port)), true, 5, cx);
        let proxy_user = field(
            tr!("none, or the credential's login"),
            px.and_then(|p| p.username.as_deref()).unwrap_or(""),
            true,
            255,
            cx,
        );
        let proxy_cmd = field(
            tr!("e.g. aws ssm start-session --target %h --document-name AWS-StartSSHSession"),
            &connect::join_args(&e.ssh.proxy_command),
            true,
            4096,
            cx,
        );
        let name = field(tr!("defaults to user@host"), &e.name, false, 128, cx);
        let env_custom = opens_as_custom(e.environment.as_deref());
        // Bytes: 12 characters of any script fit; the character count is checked at Save.
        let env_text = field(
            tr!("e.g. QA"),
            if env_custom {
                e.environment.as_deref().unwrap_or("")
            } else {
                ""
            },
            false,
            ENV_CUSTOM_MAX * 4,
            cx,
        );
        let folder = field(
            tr!("e.g. DC-East/Firewalls   (empty = top level)"),
            &e.folder.join("/"),
            false,
            256,
            cx,
        );
        let notes = field(
            tr!(ctx = "placeholder", "optional"),
            opt(&e.notes),
            false,
            1024,
            cx,
        );
        let agent_notes = field(
            tr!("advice for agents, e.g. how to restart the web service"),
            opt(&e.agent_notes),
            false,
            AGENT_NOTES_MAX,
            cx,
        );
        let workdir = field(tr!("home folder"), opt(&e.working_dir), true, 1024, cx);
        let shell_path = field(
            if cfg!(windows) {
                r"C:\Tools\shell.exe"
            } else {
                "/opt/tools/bin/fish"
            },
            opt(&e
                .shell
                .clone()
                .filter(|s| s != myxterm_unix_shell::SAVED_AS)),
            true,
            1024,
            cx,
        );
        let via_query = field(
            tr!("Tunnel through a saved SSH session…"),
            "",
            false,
            128,
            cx,
        );
        let log_folder = field(
            tr!("app log folder   (or a folder inside it, e.g. DC-East/Core)"),
            opt(&e.log.folder),
            true,
            1024,
            cx,
        );
        let log_template = field(
            &tr!(
                "app setting   (e.g. {example})",
                example = "{host}_{date}_{time}.log"
            ),
            opt(&e.log.template),
            true,
            512,
            cx,
        );
        let serial_port = field(
            if cfg!(windows) {
                "COM3"
            } else if cfg!(target_os = "macos") {
                "/dev/cu.usbserial-…"
            } else {
                "/dev/ttyUSB0"
            },
            &e.serial.port,
            true,
            256,
            cx,
        );
        let baud = field(
            tr!(ctx = "placeholder", "custom"),
            &if myxterm_serial::BAUD_PRESETS.contains(&e.serial.baud) {
                String::new()
            } else {
                e.serial.baud.to_string()
            },
            true,
            7,
            cx,
        );
        let break_ms = field("250", &num(e.serial.break_ms), true, 4, cx);
        let paste_line = field("0", &num(e.terminal.paste_line_ms), true, 5, cx);
        let paste_block = field(
            tr!(ctx = "placeholder, slow paste", "whole line"),
            &num(e.terminal.paste_block),
            true,
            4,
            cx,
        );
        let paste_pause = field("0", &num(e.terminal.paste_block_ms), true, 5, cx);
        let (term_pick, typed_term) = rlogin::term_pick_of(e);
        let tint = if e.look.tint_off() {
            TintPick::Plain
        } else if e.look.background().is_some() {
            TintPick::Own
        } else {
            TintPick::Environment
        };
        let hex = |v: Option<u32>| v.map(|v| format!("#{v:06X}")).unwrap_or_default();
        let tint_text = field("#3366FF", &hex(e.look.background()), true, 9, cx);
        let cursor_text = field("#FFB000", &hex(e.look.cursor()), true, 9, cx);
        let icon_id = e.look.icon.clone();
        let term_text = field(myxterm_sessions::DEFAULT_TERM, &typed_term, true, 64, cx);
        let telnet_port = field(
            "23",
            &if e.kind == Kind::Telnet {
                num(e.port)
            } else {
                String::new()
            },
            true,
            5,
            cx,
        );
        let kind_port = |k: Kind| {
            if e.kind == k {
                num(e.port)
            } else {
                String::new()
            }
        };
        let rdp_port = field("3389", &kind_port(Kind::Rdp), true, 5, cx);
        let vnc_port = field("5900", &kind_port(Kind::Vnc), true, 5, cx);
        let rlogin = rlogin::RloginForm::new(e, |ph, v, max| field(ph, v, true, max, cx));
        let gateway = gateway::GatewayForm::new(e.desktop.gateway.as_ref(), |ph, v, max| {
            field(ph, v, true, max, cx)
        });
        let ftp_port = field("21", &kind_port(Kind::Ftp), true, 5, cx);
        let ftp_folder = field(
            tr!("the folder the server opens"),
            opt(&e.ftp.folder),
            true,
            myxterm_sessions::ftp::MAX_FOLDER_LEN,
            cx,
        );
        // A new session is for a server of one's own; Amazon's is a choice, never what an empty field means.
        let s3 = S3Form {
            service: if e.kind == Kind::S3 {
                e.s3.service
            } else {
                S3Service::Custom
            },
            security: e.s3.security,
            addressing: e.s3.addressing,
            port: field(
                tr!(ctx = "s3 port field", "usual"),
                &kind_port(Kind::S3),
                true,
                5,
                cx,
            ),
            region: field(S3_USUAL_REGION, &e.s3.region, true, 64, cx),
            bucket: field(
                tr!("empty: the buckets the key may list"),
                opt(&e.s3.bucket),
                true,
                63,
                cx,
            ),
            folder: field(
                tr!("backups/2026 (optional)"),
                opt(&e.s3.folder),
                true,
                myxterm_sessions::s3::MAX_FOLDER_LEN,
                cx,
            ),
        };
        // While "Custom…" is the environment, the environment is what its field holds (`None` while empty).
        subs.push(
            cx.subscribe(&env_text, |this: &mut Self, input, _: &InputEvent, cx| {
                if this.env_custom {
                    this.env = custom_env(&input.read(cx).text());
                }
            }),
        );
        // `user@host:port` typed or pasted there goes into the fields it belongs to once the field is left.
        subs.push(
            cx.on_blur(&host.focus_handle(cx), window, |this: &mut Self, _, cx| {
                this.split_host(cx);
            }),
        );
        let focus = cx.focus_handle();
        let first = match base.kind {
            Kind::Local => &workdir,
            Kind::Serial => &serial_port,
            Kind::Web => &url,
            Kind::S3 if s3.service == S3Service::Aws => &s3.region,
            Kind::Ssh
            | Kind::Telnet
            | Kind::Rlogin
            | Kind::Rdp
            | Kind::Vnc
            | Kind::Mosh
            | Kind::Ftp
            | Kind::S3 => &host,
        };
        window.focus(&first.focus_handle(cx), cx);
        let proxy_mode = match (&base.ssh.proxy, base.ssh.proxy_command.is_empty()) {
            (Some(p), _) if p.kind == ProxyKind::Socks5 => ProxyMode::Socks5,
            (Some(_), _) => ProxyMode::Http,
            (None, false) => ProxyMode::Command,
            (None, true) => ProxyMode::None,
        };
        let proxy_credential = base.ssh.proxy.as_ref().and_then(|p| p.credential.clone());
        let base_log = base.log.clone();
        let mut editor = SessionEditor {
            is_new,
            kind: base.kind,
            page: match base.kind {
                Kind::Ssh | Kind::Mosh => Page::Advanced,
                Kind::Serial => Page::Serial,
                Kind::Local
                | Kind::Telnet
                | Kind::Rlogin
                | Kind::Rdp
                | Kind::Vnc
                | Kind::Web
                | Kind::Ftp
                | Kind::S3 => Page::Bookmark,
            },
            serial_port,
            baud,
            break_ms,
            term_pick,
            term_text,
            tint,
            tint_text,
            cursor_text,
            picture_pick: match &e.terminal.picture {
                None => PicturePick::Settings,
                Some(p) if p.file.is_empty() => PicturePick::Nothing,
                Some(_) => PicturePick::Own,
            },
            picture: e.terminal.picture.clone().unwrap_or_default(),
            bell: e.terminal.bell,
            paste_line,
            paste_block,
            paste_pause,
            paste_wait: e.terminal.paste_wait,
            icon: icon_id,
            icon_picker: None,
            icon_uses: std::rc::Rc::new(|_, _| (0, 0)),
            icon_failed: std::rc::Rc::new(|_, _| ()),
            folder_list: None,
            press_closes: false,
            login_list: None,
            telnet_port,
            rlogin,
            rdp_port,
            vnc_port,
            ftp_port,
            ftp_folder,
            ftp_mode: base.ftp.mode,
            ftp_anonymous: base.ftp.anonymous,
            s3,
            fullscreen: base.desktop.fullscreen,
            cert_tofu: base.desktop.cert_tofu,
            embed: base.desktop.embed,
            require_nla: base.desktop.nla == myxterm_sessions::RdpNla::Require,
            blank_password: base.has_no_password(),
            legacy_graphics: base.desktop.legacy_graphics,
            play_sound: base.desktop.play_sound,
            shares: shares::Shares::new(&base.desktop.shared_folders),
            gateway,
            keep_alive: base.desktop.keep_alive(),
            fast_picture: base.desktop.fast_picture,
            vnc_clipboard: base.desktop.clipboard,
            vnc_clip_click: base.desktop.clipboard_on_click && base.desktop.clipboard == Some(true),
            sharp_picture: base.desktop.sharp_picture,
            rdp_keyboard: base.desktop.keyboard,
            layout_menu: None,
            monitors: base.desktop.monitors.clone(),
            require_tls: base.desktop.require_tls,
            // A tunnelled identity needs the via session's host: read once the tunnel hosts arrive.
            vnc_tls_known: (base.kind == Kind::Vnc
                && !base.host.trim().is_empty()
                && base.desktop.tunnel_via.is_none())
            .then(|| {
                let port = base.port.unwrap_or(myxterm_sessions::VNC_PORT);
                let host = base.host.trim().to_string();
                let k = crate::vnc_view::tls_known(None, &host, port);
                ((None, host, port), k)
            }),
            tls_forget_armed: false,
            vnc_tab_possible: false,
            saved_prod: base
                .environment
                .as_deref()
                .is_some_and(myxterm_sessions::is_prod_env),
            tls_note: None,
            tunnel_via: base.desktop.tunnel_via.clone(),
            tunnel_hosts: Vec::new(),
            via_query,
            shells: None,
            shell: base.shell.clone(),
            shell_other: false,
            shell_gone: false,
            shell_menu: None,
            wsl_distro: base.wsl_distro.clone(),
            _shell_scan: None,
            data_bits: base.serial.data_bits,
            parity: base.serial.parity,
            stop_bits: base.serial.stop_bits,
            flow: base.serial.flow,
            lines_off: base.serial.lines_off,
            ports: None,
            _scan: None,
            compression: base.ssh.compression,
            x11: base.ssh.x11,
            x11_trusted: base.ssh.x11_trusted,
            x11_own: base.ssh.x11_own,
            x11_full_asked: false,
            root: root_choice::RootChoice::of(entry),
            update_checks: true,
            own_x_offered: crate::own_x::offered(base.ssh.x11_own.is_some()),
            agent: agent::AgentForm::of(&base.ssh),
            no_auto_reconnect: base.ssh.no_auto_reconnect,
            ask_sign_in: base.ssh.ask_sign_in,
            files_only: base.ssh.files_only,
            no_monitor: base.ssh.no_monitor,
            engine: base.ssh.engine(),
            legacy: base.ssh.legacy,
            files_auto: base.files_auto,
            favorite: base.favorite,
            env: base.environment.clone(),
            env_custom,
            env_text,
            folders: folders.into_iter().map(|f| f.join("/")).collect(),
            credential: base.credential.clone(),
            from_folder: from_folder::FromFolder {
                own_sign_in: base.own.sign_in,
                own_root: base.own.root,
                ..Default::default()
            },
            pw_change: None,
            pw_forget_armed: false,
            pw_busy: None,
            code: code::CodeRow::load(),
            pw_notice: None,
            _pw_task: None,
            credentials,
            key_passphrases: Vec::new(),
            base,
            host,
            user,
            port,
            url,
            key,
            certificate,
            agent_keys,
            mosh_client,
            mosh_server,
            mosh_ports,
            remote_cmd,
            send_env,
            keepalive,
            forwards,
            forward_consent: Default::default(),
            jump,
            timeout,
            proxy_mode,
            proxy_credential,
            proxy_host,
            proxy_port,
            proxy_user,
            proxy_cmd,
            name,
            folder,
            notes,
            agent_notes,
            agent_notes_allowed: false,
            team_notes: None,
            notes_drawn: std::cell::Cell::new(false),
            workdir,
            shell_path,
            error: None,
            confirm: None,
            log_mode: base_log.mode,
            record: base_log.record,
            log_folder,
            log_template,
            log_if_exists: base_log.if_exists,
            log_format: base_log.format,
            log_stamps: base_log.timestamps,
            app_log: crate::app_settings::LogSettings::default(),
            copied: false,
            focus,
            body_scroll: crate::page_scroll::PageScroll::new(),
            handles: RefCell::default(),
            rendered: RefCell::default(),
            stop_bounds: Rc::default(),
            _subs: subs,
        };
        if editor.kind == Kind::Serial {
            editor.scan_ports(cx);
        }
        if editor.kind == Kind::Local {
            editor.scan_shells(cx);
        }
        editor
    }

    /// The saved key passphrases ([`crate::credentials_view::key_passphrases`]).
    pub fn set_key_passphrases(&mut self, ids: Vec<String>) {
        self.key_passphrases = ids;
    }

    fn is_key_passphrase(&self, id: Option<&str>) -> bool {
        id.is_some_and(|id| self.key_passphrases.iter().any(|k| k == id))
    }

    /// Saved SSH sessions that can carry an RDP/VNC tunnel. A VNC session through one of them reads what is
    /// recorded for its identity now (the via is that session's host and port).
    pub fn set_tunnel_hosts(&mut self, hosts: Vec<TunnelHost>, cx: &App) {
        self.tunnel_hosts = hosts;
        if self.kind == Kind::Vnc && self.tunnel_via.is_some() {
            self.vnc_tls_known = self.vnc_identity(cx).map(|id| {
                let k = crate::vnc_view::tls_known(id.0.as_deref(), &id.1, id.2);
                (id, k)
            });
        }
    }

    /// The notes came from a team: said under them, a warning when they have changed.
    pub fn set_team_notes(&mut self, text: String, changed: bool) {
        self.team_notes = Some((text, changed));
    }

    #[cfg(test)]
    pub(crate) fn show_notes_for_test(&mut self, on: bool, cx: &mut Context<Self>) {
        self.page = if on { Page::Bookmark } else { Page::Terminal };
        cx.notify();
    }

    /// The session whose changed notes of a team the person has had in front of them.
    pub fn notes_of_whom(&self) -> Option<String> {
        let changed = self.team_notes.as_ref().is_some_and(|(_, c)| *c);
        (changed && self.notes_drawn.get()).then(|| self.base.id.clone())
    }

    /// Settings > Remote desktop > VNC client is Built-in and the engine is installed: only then can a VNC session's
    /// "MyXterm tab" choice open a tab (review VNC-VIEW-R1 M5); otherwise the editor says so under Open in.
    /// MCP-001: the app serves AI agents (built with them, and switched on), so SSH sessions show "Notes for AI
    /// agents". Off, the field is not drawn and what is stored stays.
    pub fn set_agent_notes_allowed(&mut self, allowed: bool) {
        self.agent_notes_allowed = allowed;
    }

    /// The FTP page filled in, and Save pressed.
    #[cfg(test)]
    pub(crate) fn save_ftp_for_test(
        &mut self,
        host: &str,
        port: &str,
        prod: bool,
        cx: &mut Context<Self>,
    ) {
        self.set_kind(Kind::Ftp, cx);
        self.ftp_mode = myxterm_sessions::ftp::FtpMode::Plain;
        self.ftp_anonymous = true;
        for (field, text) in [(&self.host, host), (&self.ftp_port, port)] {
            field.update(cx, |f, cx| f.set_text(text, cx));
        }
        if prod {
            self.env = Some("prod".into());
        }
        self.save(false, cx);
    }

    /// The S3 page filled in for a server over http, and Save pressed.
    #[cfg(test)]
    pub(crate) fn credential_for_test(&mut self, id: String, cx: &mut Context<Self>) {
        self.credential = Some(id);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn save_s3_for_test(
        &mut self,
        server: &str,
        bucket: &str,
        prod: bool,
        cx: &mut Context<Self>,
    ) {
        self.set_kind(Kind::S3, cx);
        self.s3.security = S3Security::Plain;
        for (field, text) in [
            (&self.host, server),
            (&self.s3.port, ""),
            (&self.s3.bucket, bucket),
        ] {
            field.update(cx, |f, cx| f.set_text(text, cx));
        }
        if prod {
            self.env = Some("prod".into());
        }
        self.save(false, cx);
    }

    /// Only MyXterm's own SSH engine can reach it: it takes no connection from outside.
    fn own_x_fits(&self) -> bool {
        self.engine == Engine::Builtin
    }

    fn agent_notes_shown(&self) -> bool {
        self.agent_notes_allowed && self.kind == Kind::Ssh
    }

    pub fn set_vnc_tab_possible(&mut self, possible: bool) {
        self.vnc_tab_possible = possible;
    }

    /// Who has an own icon: asked before one is removed from the list. `failed` says why that didn't work when the list is
    /// closed.
    pub(crate) fn set_icon_uses(
        &mut self,
        uses: crate::own_icons::Uses,
        failed: crate::own_icons::Failed,
    ) {
        (self.icon_uses, self.icon_failed) = (uses, failed);
    }

    /// Whether the form has `icon`, saved or not, and for which session (no id: a new one).
    pub(crate) fn has_icon(&self, icon: myxterm_sessions::icon::OwnIcon) -> Option<&str> {
        let has = self.icon.as_deref() == Some(&icon.id());
        has.then_some(&self.base.id)
    }

    /// Whether update checks run by themselves (gate R2, SHOULD 3).
    pub(crate) fn set_update_checks(&mut self, on: bool) {
        self.update_checks = on;
    }

    /// Issue #335: the network listeners already allowed on this computer.
    pub fn set_forward_consent(&mut self, consent: &crate::session_forwards::Consent) {
        self.forward_consent = consent.clone();
    }

    /// Settings → Logging, shown as the "App setting" values and used by the preview.
    pub fn set_app_log(&mut self, settings: crate::app_settings::LogSettings) {
        self.app_log = settings;
    }

    /// The Logging page's settings, validated (the template at Save, not at connect: R1 S4).
    fn build_terminal(&self, cx: &App) -> Result<TerminalOptions, String> {
        let number = |what: &str, input, max| match parse_num(what, &self.text(input, cx))? {
            Some(0) | None => Ok(None),
            Some(n) if n > max => Err(tr!("{what}: at most {max}", what = what, max = max)),
            n => Ok(n),
        };
        let (line, pause) = (
            tr!("Pause after each line (ms)"),
            tr!("Pause after them (ms)"),
        );
        Ok(TerminalOptions {
            bell: self.bell,
            paste_line_ms: number(line, &self.paste_line, PASTE_PAUSE_MAX)?,
            paste_block: number(
                tr!("Characters at once"),
                &self.paste_block,
                PASTE_BLOCK_MAX,
            )?,
            paste_block_ms: number(pause, &self.paste_pause, PASTE_PAUSE_MAX)?,
            paste_wait: self.paste_wait,
            picture: match self.picture_pick {
                PicturePick::Settings => None,
                PicturePick::Nothing => Some(Picture::default()),
                PicturePick::Own if self.picture.file.is_empty() => {
                    return Err(tr!(
                        "Choose the image file, or pick As in Settings for the background image."
                    )
                    .into());
                }
                PicturePick::Own => Some(self.picture.clone()),
            },
        })
    }

    /// A local shell on Windows: its output can't be read off for a log or a recording.
    fn no_tap(&self) -> bool {
        self.kind == Kind::Local && cfg!(windows)
    }

    fn build_log(&self, cx: &App) -> Result<LogOptions, String> {
        let folder = none_if_empty(self.text(&self.log_folder, cx).trim().to_string());
        if let Some(f) = &folder
            && f.chars().any(char::is_control)
        {
            return Err(tr!("log folder can't contain control characters").into());
        }
        let template = none_if_empty(self.text(&self.log_template, cx).trim().to_string());
        if let Some(t) = &template {
            myxterm_sessionlog::validate(t).map_err(|e| tr!("log file name: {e}", e = e))?;
        }
        let o = LogOptions {
            mode: self.log_mode,
            folder,
            template,
            if_exists: self.log_if_exists,
            format: self.log_format,
            timestamps: self.log_stamps,
            record: self.record && !self.no_tap(),
        };
        if o.folder_is_absolute() {
            let f = o.folder.as_deref().unwrap_or("");
            let full = f.starts_with("~/")
                || f.starts_with("~\\")
                || std::path::Path::new(f).is_absolute();
            if !full {
                return Err(tr!(
                    "log folder: use a full path, ~/…, or a folder inside the app log folder"
                )
                .into());
            }
        }
        Ok(o)
    }

    /// Where a log of this session would go now, as the real logger would name it (the preview, R1 Q9).
    fn log_preview(&self, cx: &App) -> Result<(std::path::PathBuf, bool), String> {
        let e = self.build(cx)?;
        let eff = crate::session_log::effective(&self.app_log, Some(&e.log), false);
        let identity = match e.kind {
            Kind::Local => crate::terminal_view::Identity::Local {
                shell: "local".into(),
            },
            Kind::Serial => crate::terminal_view::Identity::Serial {
                port: e.serial.port.clone(),
                settings: String::new(),
                break_len: std::time::Duration::ZERO,
            },
            Kind::Telnet => crate::terminal_view::Identity::Telnet {
                host: e.host.clone(),
                port: e.port.unwrap_or(myxterm_sessions::TELNET_PORT),
                via: None,
            },
            Kind::Rlogin => {
                // The way there isn't in the name of a log.
                let mut direct = e.clone();
                direct.desktop.tunnel_via = None;
                let plan = crate::rlogin::Plan::of(&direct, &[])?;
                crate::terminal_view::Identity::Rlogin(Box::new(plan))
            }
            Kind::Ssh | Kind::Mosh => crate::terminal_view::Identity::Ssh(connect::checked(&e)?),
            // No terminal, so no log (the Logging page isn't offered for these).
            Kind::Rdp | Kind::Vnc | Kind::Web | Kind::Ftp | Kind::S3 => {
                return Err(tr!("this session type has no terminal to log").into());
            }
        };
        let names = crate::session_log::names_for(&identity, Some(&e), &e.name);
        let path = crate::session_log::preview_path(&eff.settings, &names)?;
        let outside = e.log.folder_is_absolute();
        Ok((path, outside))
    }

    /// "Choose…" for the log folder: a folder inside the app log folder is kept relative.
    fn pick_log_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = crate::grants::pick(
            gpui::PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(tr!("Use folder").into()),
            },
            cx,
        );
        let base = self.app_log.base_root().ok();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let shown = match base.as_deref().and_then(|b| path.strip_prefix(b).ok()) {
                Some(rel) => rel.to_string_lossy().replace('\\', "/"),
                None => match (crate::platform::home_dir(), path.to_str()) {
                    (Some(h), Some(p)) => match p.strip_prefix(&*h.to_string_lossy()) {
                        Some(rest) if !rest.is_empty() => format!("~{rest}"),
                        _ => p.to_string(),
                    },
                    _ => path.to_string_lossy().into_owned(),
                },
            };
            let _ = this.update(cx, |this, cx| {
                this.log_folder.update(cx, |k, cx| k.set_text(&shown, cx))
            });
        })
        .detach();
    }

    /// Detects local shells off the UI thread (TERM-111: on demand, never at startup).
    fn scan_shells(&mut self, cx: &mut Context<Self>) {
        if self.shells.is_some() || self._shell_scan.is_some() {
            return;
        }
        self._shell_scan = Some(cx.spawn(async move |this, cx| {
            let Ok(saved) = this.read_with(cx, |this, _| this.shell.clone()) else {
                return;
            };
            let (found, gone) = cx
                .background_spawn(async move {
                    let gone = saved
                        .is_some_and(|s| !crate::platform::is_executable(std::path::Path::new(&s)));
                    (crate::shells::detect(), gone)
                })
                .await;
            let _ = this.update(cx, |this, cx| this.shells_found(found, gone, cx));
        }));
    }

    fn shells_found(
        &mut self,
        found: Vec<crate::shells::Profile>,
        gone: bool,
        cx: &mut Context<Self>,
    ) {
        // A saved shell the list doesn't have was typed (or is from another computer): its path is in the field.
        if let Some(s) = &self.shell
            && !self.shell_other
            && s != myxterm_unix_shell::SAVED_AS
            && !found.iter().any(|p| p.wsl_distro.is_none() && p.path == *s)
        {
            self.shell_other = true;
            self.shell_gone = gone;
        }
        self.shells = Some(found);
        if let Some((menu, _)) = &self.shell_menu {
            let items = self.shell_items();
            menu.update(cx, |m, cx| {
                m.set_items(items, cx);
                m.set_status(None, cx);
            });
        }
        cx.notify();
    }

    /// Lists serial ports off the UI thread (SER-001: on demand, never polled).
    fn scan_ports(&mut self, cx: &mut Context<Self>) {
        self.ports = None;
        self._scan = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async { myxterm_serial::list_ports() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.ports = Some(found);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The baud rate: the custom field if filled, else the selected chip (kept in `base`).
    fn baud_value(&self, cx: &App) -> Result<u32, String> {
        Ok(
            parse_num::<u32>(tr!("baud rate"), &self.text(&self.baud, cx))?
                .unwrap_or(self.base.serial.baud),
        )
    }

    #[cfg(test)]
    #[allow(dead_code)] // for the tests of the lists of machines
    pub(crate) fn built(&self, cx: &App) -> Result<Entry, String> {
        self.build(cx)
    }

    /// Treat the loaded entry as a template for a new session (e.g. copying a read-only `~/.ssh/config` host).
    pub fn mark_new(&mut self) {
        self.is_new = true;
        self.base.id = String::new();
    }

    fn text(&self, f: &Entity<TextInput>, cx: &App) -> String {
        f.read(cx).text()
    }

    /// The entry the form describes, validated. The error names the field.
    pub(crate) fn build(&self, cx: &App) -> Result<Entry, String> {
        let mut e = self.base.clone();
        if self.kind != Kind::S3 {
            // Nothing of another type may make the file need a newer version (`[session.s3]` does).
            e.s3 = Default::default();
        }
        if self.kind != Kind::Rlogin {
            e.rlogin = Default::default();
        }
        e.kind = self.kind;
        if self.env_custom
            && let Some(env) = &self.env
        {
            check_custom_env(env)?;
        }
        e.environment = self.env.clone();
        e.credential = self.credential.clone();
        e.favorite = self.favorite;
        // A type without the choice keeps nothing (a Windows local shell keeps what another computer set).
        e.term = if has_term_type(self.kind) {
            term_of_pick(self.term_pick, &self.text(&self.term_text, cx))?
        } else if self.kind == Kind::Local {
            e.term.take()
        } else {
            None
        };
        // Issue #330: only where the Terminal page shows the choice; elsewhere what is stored stays.
        if has_terminal_page(self.kind) {
            e.look.set_tint_off(self.tint == TintPick::Plain);
            let own = if self.tint == TintPick::Own {
                typed_colour(&self.text(&self.tint_text, cx))?
            } else {
                None
            };
            e.look.set_background(own);
            e.look
                .set_cursor(typed_colour(&self.text(&self.cursor_text, cx))?);
        }
        e.terminal = if has_terminal_page(self.kind) {
            self.build_terminal(cx)?
        } else {
            TerminalOptions::default()
        };
        e.look.set_icon(self.icon.as_deref());
        e.notes = none_if_empty(self.text(&self.notes, cx));
        if self.agent_notes_shown() {
            e.agent_notes = none_if_empty(self.text(&self.agent_notes, cx));
        }
        e.folder = self.folder_path(cx);
        // Only these two types take something from a folder.
        e.own.sign_in = self.from_folder.own_sign_in && matches!(self.kind, Kind::Ssh | Kind::Rdp);
        e.own.root = self.from_folder.own_root && self.kind == Kind::Ssh;
        e.log = if has_terminal_page(self.kind) {
            self.build_log(cx)?
        } else {
            LogOptions::default()
        };
        match self.kind {
            Kind::Local => {
                e.host = String::new();
                e.working_dir = none_if_empty(self.text(&self.workdir, cx));
                if let Some(d) = &e.working_dir
                    && d.chars().any(char::is_control)
                {
                    return Err(tr!("start directory can't contain control characters").into());
                }
                e.shell = if self.shell_other {
                    let typed = self.text(&self.shell_path, cx).trim().to_owned();
                    if typed.is_empty() {
                        return Err(tr!(
                            "Type the full path of the shell, or choose one from the list."
                        )
                        .into());
                    }
                    Some(typed)
                } else {
                    self.shell.clone()
                };
                e.wsl_distro = self.wsl_distro.clone();
                if let Some(d) = &e.wsl_distro
                    && !crate::shells::valid_wsl_distro(d)
                {
                    return Err(tr!("invalid WSL distribution name `{name}`", name = d));
                }
                if let Some(s) = &e.shell
                    && (self.shell_other || s != myxterm_unix_shell::SAVED_AS)
                    && !std::path::Path::new(s).is_absolute()
                {
                    return Err(tr!("shell `{path}` isn't an absolute path", path = s));
                }
                let default_name = match (&e.wsl_distro, &e.shell) {
                    (Some(d), _) => format!("WSL {d}"), // l10n: not-ui the name of a WSL distribution
                    (None, Some(s)) => crate::shells::display_name(s),
                    (None, None) => tr!("Local shell").into(),
                };
                e.name = none_if_empty(self.text(&self.name, cx)).unwrap_or(default_name);
            }
            Kind::Rdp | Kind::Vnc => {
                let rdp = self.kind == Kind::Rdp;
                e.host = self.text(&self.host, cx).trim().to_string();
                e.user = if rdp {
                    none_if_empty(self.text(&self.user, cx))
                } else {
                    None
                };
                let (field, default) = if rdp {
                    (&self.rdp_port, myxterm_sessions::RDP_PORT)
                } else {
                    (&self.vnc_port, myxterm_sessions::VNC_PORT)
                };
                e.port = parse_num::<u16>(
                    tr!(ctx = "field named in an error", "port"),
                    &self.text(field, cx),
                )?
                .filter(|p| *p != default);
                e.jump = None;
                e.identity_file = None;
                // RDP in a tab can sign in with a named credential (its password goes to NLA only).
                e.credential = if rdp { self.credential.clone() } else { None };
                e.ssh = Default::default();
                e.desktop = myxterm_sessions::DesktopOptions {
                    tunnel_via: self.tunnel_via.clone(),
                    fullscreen: rdp && self.fullscreen,
                    cert_tofu: rdp && self.cert_tofu,
                    embed: self.embed,
                    nla: if rdp && self.require_nla {
                        myxterm_sessions::RdpNla::Require
                    } else {
                        myxterm_sessions::RdpNla::Prefer
                    },
                    legacy_graphics: rdp && self.legacy_graphics,
                    play_sound: rdp && self.play_sound,
                    gateway: if rdp { self.build_gateway(cx)? } else { None },
                    shared_folders: if rdp { self.shares.saved() } else { Vec::new() },
                    blank_password: rdp && self.blank_password && self.credential.is_none(),
                    keep_alive_mins: self.keep_alive,
                    clipboard: self.vnc_clipboard.filter(|_| !rdp),
                    clipboard_on_click: self.vnc_clip_click && !rdp,
                    fast_picture: !rdp && self.fast_picture,
                    sharp_picture: self.sharp_picture.filter(|_| rdp),
                    keyboard: self.rdp_keyboard.filter(|_| rdp),
                    monitors: self.monitors.clone().filter(|_| rdp),
                    // The user's own tick only: a lock derived from PROD or the TLS record is never written here.
                    require_tls: !rdp && self.require_tls,
                };
                let t = crate::remote_desktop::checked(&e)?;
                e.name = none_if_empty(self.text(&self.name, cx))
                    .unwrap_or_else(|| format!("{} {}", kind_name(self.kind), t.host));
            }
            Kind::Rlogin => self.build_rlogin(&mut e, cx)?,
            Kind::Ftp => self.build_ftp(&mut e, cx)?,
            Kind::S3 => self.build_s3(&mut e, cx)?,
            Kind::Web => {
                let typed = self.text(&self.url, cx);
                let u = myxterm_sessions::web::parse_url(&typed).map_err(|why| {
                    tr!(
                        "address: {why}",
                        why = crate::web_session::url_error_text(&why)
                    )
                })?;
                // Review M7: the host is the parser's, the one shown and launched; the port lives in the address.
                e.host = u.host.clone();
                e.port = None;
                e.web = myxterm_sessions::web::WebOptions { url: typed };
                e.user = none_if_empty(self.text(&self.user, cx));
                if let Some(user) = &e.user
                    && !crate::web_session::valid_web_user(user)
                {
                    return Err(tr!(
                        "user: at most 256 characters, no control or invisible characters"
                    )
                    .into());
                }
                e.jump = None;
                e.identity_file = None;
                // No password in this step: a credential attached by hand stays (Copy user reads its name).
                e.ssh = Default::default();
                e.desktop = Default::default();
                e.name = none_if_empty(self.text(&self.name, cx)).unwrap_or_else(|| u.host.clone());
            }
            Kind::Mosh => {
                e.host = self.text(&self.host, cx).trim().to_string();
                e.user = none_if_empty(self.text(&self.user, cx));
                e.port = parse_num(
                    tr!(ctx = "field named in an error", "port"),
                    &self.text(&self.port, cx),
                )?;
                e.identity_file = none_if_empty(self.text(&self.key, cx));
                e.jump = None;
                e.ssh = Default::default();
                e.mosh = self.mosh_options(cx);
                check_mosh(&e)?;
                // The computer's own mosh starts an ssh that asks in the tab; the built-in client's card remembers.
                if !self.mosh_built_in() {
                    e.credential = None;
                }
                let t = connect::checked(&e)?;
                e.name = none_if_empty(self.text(&self.name, cx))
                    .unwrap_or_else(|| format!("mosh {}", t.label()));
            }
            Kind::Serial => {
                e.host = String::new();
                e.user = None;
                e.port = None;
                let port = self.text(&self.serial_port, cx).trim().to_string();
                if port.is_empty() {
                    return Err(tr!("serial port: pick a port or type its path").into());
                }
                if port.chars().any(char::is_control) {
                    return Err(tr!("serial port can't contain control characters").into());
                }
                // Windows: device names only (COM3, \\.\COM12), never a UNC or file path.
                myxterm_serial::check_port_name(&port)
                    .map_err(|e| tr!("serial port: {e}", e = e))?;
                let break_ms =
                    parse_num::<u32>(tr!("BREAK length"), &self.text(&self.break_ms, cx))?;
                if let Some(ms) = break_ms
                    && !(1..=5000).contains(&ms)
                {
                    return Err(tr!("BREAK length must be 1–5000 ms").into());
                }
                e.serial = SerialOptions {
                    port,
                    baud: self.baud_value(cx)?,
                    data_bits: self.data_bits,
                    parity: self.parity,
                    stop_bits: self.stop_bits,
                    flow: self.flow,
                    break_ms,
                    lines_off: self.lines_off,
                };
                crate::backends::line_settings(&e.serial).validate()?;
                let short = e
                    .serial
                    .port
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or("serial")
                    .to_string();
                e.name = none_if_empty(self.text(&self.name, cx))
                    .unwrap_or_else(|| tr!("{short} console", short = short));
            }
            Kind::Telnet => {
                let host = self.text(&self.host, cx).trim().to_string();
                if host.is_empty() {
                    return Err(tr!("telnet host is required").into());
                }
                if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err(tr!("host can't contain spaces or control characters").into());
                }
                e.host = host;
                e.user = None;
                e.port = parse_num::<u16>(
                    tr!(ctx = "field named in an error", "port"),
                    &self.text(&self.telnet_port, cx),
                )?
                .filter(|p| *p != myxterm_sessions::TELNET_PORT);
                e.desktop = myxterm_sessions::DesktopOptions {
                    tunnel_via: self.tunnel_via.clone(),
                    ..Default::default()
                };
                if e.port == Some(0) {
                    return Err(tr!("port must be 1–65535").into());
                }
                e.name = none_if_empty(self.text(&self.name, cx))
                    .unwrap_or_else(|| format!("telnet {}", e.host));
            }
            Kind::Ssh => {
                e.host = self.text(&self.host, cx).trim().to_string();
                e.user = none_if_empty(self.text(&self.user, cx));
                e.port = parse_num(
                    tr!(ctx = "field named in an error", "port"),
                    &self.text(&self.port, cx),
                )?;
                e.identity_file = none_if_empty(self.text(&self.key, cx));
                e.jump = none_if_empty(self.text(&self.jump, cx));
                e.ssh.compression = self.compression;
                e.ssh.x11 = self.x11;
                if self.own_x_offered {
                    e.ssh.x11_own = self.x11_own.filter(|_| self.x11 && self.own_x_fits());
                } else if !self.x11 {
                    e.ssh.x11_own = None;
                }
                // Kept while our own X server is on, which doesn't look at it: the session may be synced to a computer
                // that uses another X server with this answer.
                e.ssh.x11_trusted = self.x11 && self.x11_trusted;
                e.ssh.no_auto_reconnect = self.no_auto_reconnect;
                e.ssh.ask_sign_in = self.ask_sign_in;
                e.ssh.files_only = self.files_only;
                e.ssh.no_monitor = self.no_monitor;
                e.ssh.choose_engine(self.engine);
                let keys = self.text(&self.agent_keys, cx);
                self.agent.build(&mut e.ssh, self.engine, &keys)?;
                e.ssh.legacy = self.legacy;
                e.files_auto = self.files_auto;
                e.ssh.certificate_file = none_if_empty(self.text(&self.certificate, cx));
                e.ssh.remote_command = none_if_empty(self.text(&self.remote_cmd, cx));
                e.ssh.root_password = self.root_saved(cx)?;
                e.ssh.env = connect::split_args(&self.text(&self.send_env, cx))
                    .map_err(|_| tr!("environment variables: a quotation mark isn't closed"))?;
                e.ssh.forwards =
                    myxterm_sessions::parse_forward_lines(&self.text(&self.forwards, cx))
                        .and_then(|f| myxterm_sessions::validate_forwards(&f).map(|_| f))
                        .map_err(|e| tr!("forwards: {e}", e = e))?;
                e.ssh.keepalive_secs = parse_num(
                    tr!(ctx = "field named in an error", "keepalive"),
                    &self.text(&self.keepalive, cx),
                )?;
                e.ssh.connect_timeout_secs = parse_num(
                    tr!(ctx = "field named in an error", "connect timeout"),
                    &self.text(&self.timeout, cx),
                )?;
                self.build_proxy(&mut e, cx)?;
                let t = connect::checked(&e)?;
                if t.is_builtin()
                    && let Some(m) = connect::builtin_unsupported(&e.ssh)
                {
                    return Err(m);
                }
                e.name = none_if_empty(self.text(&self.name, cx)).unwrap_or_else(|| t.label());
            }
        }
        Ok(e)
    }

    /// The FTP form into `e`.
    fn build_ftp(&self, e: &mut Entry, cx: &App) -> Result<(), String> {
        use myxterm_sessions::ftp::{DEFAULT_PORT, FtpOptions, valid_folder};
        e.host = self.text(&self.host, cx).trim().to_string();
        // An anonymous login has a name of its own; what was typed before the tick isn't kept.
        e.user = none_if_empty(self.text(&self.user, cx).trim().to_string())
            .filter(|_| !self.ftp_anonymous);
        if e.user
            .as_deref()
            .is_some_and(|u| u.chars().any(char::is_control))
        {
            return Err(tr!("user can't contain control characters").into());
        }
        e.port = parse_num::<u16>(
            tr!(ctx = "field named in an error", "port"),
            &self.text(&self.ftp_port, cx),
        )?
        .filter(|p| *p != DEFAULT_PORT);
        if e.port == Some(0) {
            return Err(tr!("port must be 1–65535").into());
        }
        let folder = none_if_empty(self.text(&self.ftp_folder, cx).trim().to_string());
        if folder.as_deref().is_some_and(|f| !valid_folder(f)) {
            return Err(tr!("start folder: a full path that starts with /").into());
        }
        e.ftp = FtpOptions {
            mode: self.ftp_mode,
            anonymous: self.ftp_anonymous,
            folder,
        };
        if self.ftp_anonymous {
            e.credential = None;
        }
        e.jump = None;
        e.identity_file = None;
        e.ssh = Default::default();
        e.desktop = Default::default();
        let t = Target::of(e).map_err(problem_text)?;
        e.name = none_if_empty(self.text(&self.name, cx))
            .unwrap_or_else(|| format!("{} {}", e.ftp.mode.scheme(), t.host_port().0));
        Ok(())
    }

    /// The S3 form into `e`.
    fn build_s3(&self, e: &mut Entry, cx: &App) -> Result<(), String> {
        e.user = none_if_empty(self.text(&self.user, cx).trim().to_string());
        if e.user
            .as_deref()
            .is_some_and(|u| u.chars().any(char::is_control))
        {
            return Err(tr!("user can't contain control characters").into());
        }
        (e.host, e.port, e.s3) = self.s3_parts(cx).map_err(|(_, why)| why)?;
        e.jump = None;
        e.identity_file = None;
        e.ssh = Default::default();
        e.desktop = Default::default();
        e.ftp = Default::default();
        e.name = none_if_empty(self.text(&self.name, cx)).unwrap_or_else(|| e.label());
        Ok(())
    }

    /// Host, port and S3 settings as typed, or the control that is wrong and why.
    fn s3_parts(&self, cx: &App) -> Result<(String, Option<u16>, S3Options), (Stop, String)> {
        let f = &self.s3;
        let text = |t: &Entity<TextInput>| self.text(t, cx).trim().to_string();
        let aws = f.service == S3Service::Aws;
        let mut o = S3Options {
            service: f.service,
            region: text(&f.region),
            security: S3Security::default(),
            addressing: S3Addressing::default(),
            bucket: none_if_empty(text(&f.bucket)),
            folder: none_if_empty(text(&f.folder).trim_end_matches('/').to_string()),
        };
        let (mut host, mut port) = (String::new(), None);
        if !aws {
            o.security = f.security;
            o.addressing = f.addressing;
            if o.region.is_empty() {
                o.region = S3_USUAL_REGION.into();
            }
            let at = |why: &str| (Stop::from(Field::Host), why.to_string());
            let typed = typed_server(&self.text(&self.host, cx))
                .ok_or_else(|| at(s3_problem_text(S3Problem::Host)))?;
            // What a pasted address says never overrules the choice below it, and is never dropped without a word.
            if typed.security.is_some_and(|s| s != f.security) {
                return Err(at(tr!(
                    safety,
                    "the address and the choice of HTTPS or http below don't agree"
                )));
            }
            let own =
                parse_num::<u16>(tr!(ctx = "field named in an error", "port"), &text(&f.port))
                    .map_err(|why| (Stop::from(Field::S3Port), why))?;
            if own.is_some() && typed.port.is_some() && own != typed.port {
                return Err(at(tr!("the server's port is given twice")));
            }
            host = typed.host;
            port = own
                .or(typed.port)
                .filter(|p| *p != o.security.default_port());
        }
        let entry = Entry {
            kind: Kind::S3,
            host,
            port,
            s3: o,
            ..self.base.clone()
        };
        match Target::of(&entry) {
            Ok(_) => Ok((entry.host, entry.port, entry.s3)),
            Err(p) => {
                let place = match p {
                    Problem::S3(S3Problem::Region) => Stop::from(Field::S3Region),
                    Problem::S3(S3Problem::Port) => Field::S3Port.into(),
                    Problem::S3(S3Problem::Addressing) => Group::S3Addressing.into(),
                    Problem::S3(S3Problem::Bucket) => Field::S3Bucket.into(),
                    Problem::S3(S3Problem::Folder) => Field::S3Folder.into(),
                    Problem::S3(S3Problem::Host)
                    | Problem::Kind
                    | Problem::NoHost
                    | Problem::HostNotAscii
                    | Problem::HostCharacters => Field::Host.into(),
                };
                Err((place, problem_text(p).to_string()))
            }
        }
    }

    /// The proxy fields into `e.ssh` (validated again by `connect::from_entry`).
    fn build_proxy(&self, e: &mut Entry, cx: &App) -> Result<(), String> {
        e.ssh.proxy = None;
        e.ssh.proxy_command = Vec::new();
        let kind = match self.proxy_mode {
            ProxyMode::None => return Ok(()),
            ProxyMode::Command => {
                let argv = connect::split_args(&self.text(&self.proxy_cmd, cx))?;
                if argv.is_empty() {
                    return Err(tr!("proxy command: type the program and its arguments").into());
                }
                e.ssh.proxy_command = argv;
                return Ok(());
            }
            ProxyMode::Socks5 => ProxyKind::Socks5,
            ProxyMode::Http => ProxyKind::Http,
        };
        let host = self.text(&self.proxy_host, cx).trim().to_string();
        if host.is_empty() {
            return Err(tr!("proxy host is required").into());
        }
        let port = parse_num::<u16>(tr!("proxy port"), &self.text(&self.proxy_port, cx))?
            .unwrap_or(match kind {
                ProxyKind::Socks5 => 1080,
                ProxyKind::Http => 3128,
            });
        e.ssh.proxy = Some(Proxy {
            kind,
            host,
            port,
            username: none_if_empty(self.text(&self.proxy_user, cx).trim().to_string()),
            credential: self.proxy_credential.clone(),
        });
        Ok(())
    }

    /// The field of `detail` for the session's type.
    fn detail_field(&self, detail: Detail) -> &Entity<TextInput> {
        match detail {
            Detail::Name => &self.name,
            Detail::Host => &self.host,
            Detail::User => &self.user,
            Detail::Port => match self.kind {
                Kind::Telnet => &self.telnet_port,
                Kind::Rlogin => &self.rlogin.port,
                Kind::Rdp => &self.rdp_port,
                Kind::Vnc => &self.vnc_port,
                Kind::Ftp => &self.ftp_port,
                Kind::S3 => &self.s3.port,
                Kind::Ssh | Kind::Mosh | Kind::Web | Kind::Serial | Kind::Local => &self.port,
            },
            Detail::Notes => &self.notes,
        }
    }

    /// `entry` with one value changed, and nothing else, or why this window would not save it like that.
    pub fn with_detail(
        entry: &Entry,
        detail: Detail,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entry, String> {
        // Neither concerns anything else in the session, which may be something this version can't save as it is.
        let plain = none_if_empty(text.to_string());
        match (detail, plain) {
            (Detail::Name, Some(name)) => {
                return Ok(Entry {
                    name,
                    ..entry.clone()
                });
            }
            (Detail::Notes, notes) => {
                return Ok(Entry {
                    notes,
                    ..entry.clone()
                });
            }
            _ => {}
        }
        // A new form takes the keyboard; this one is never shown.
        let focused = window.focused(cx);
        let form = cx.new(|cx| {
            SessionEditor::new(Some(entry), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        match focused {
            Some(h) => window.focus(&h, cx),
            None => window.blur(cx),
        }
        let field = form.read(cx).detail_field(detail).clone();
        field.update(cx, |f, cx| f.set_text(text, cx));
        let built = form.read(cx).build(cx)?;
        let mut new = entry.clone();
        match detail {
            Detail::Name => new.name = built.name,
            Detail::Host => {
                new.host = built.host;
                // An S3 server is typed with its port, too.
                if new.kind == Kind::S3 {
                    new.port = built.port;
                }
            }
            Detail::User => new.user = built.user,
            Detail::Port => new.port = built.port,
            Detail::Notes => new.notes = built.notes,
        }
        Ok(new)
    }

    /// Fills in one value, with the keyboard in its field. Nothing is saved until the user presses Save.
    pub fn fill_in(
        &mut self,
        detail: Detail,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = self.detail_field(detail).clone();
        field.update(cx, |f, cx| f.set_text(text, cx));
        window.focus(&field.focus_handle(cx), cx);
        cx.notify();
    }

    /// The changes that wait for a second Save.
    #[cfg(test)]
    pub fn asks_to_confirm(&self) -> Vec<String> {
        self.confirm.clone().unwrap_or_default()
    }

    fn risky_changes(&self, new: &Entry) -> Vec<String> {
        let mut out = risky_changes(&self.base, new, self.is_new);
        out.extend(new_network_listeners(new, &self.forward_consent));
        out
    }

    /// `ops@web-1:2222` in the host field: the user name and the port move to their own fields. Not if one of these says
    /// something else already: then Save says what is wrong with the host. Whether anything moved.
    fn split_host(&mut self, cx: &mut Context<Self>) -> bool {
        // In VNC the number behind the colon can be a display, not a port.
        let (port, default) = match self.kind {
            Kind::Ssh | Kind::Mosh => (&self.port, 22),
            Kind::Telnet => (&self.telnet_port, myxterm_sessions::TELNET_PORT),
            Kind::Rlogin if self.rlogin.rsh => {
                (&self.rlogin.port, myxterm_sessions::rlogin::SHELL_PORT)
            }
            Kind::Rlogin => (&self.rlogin.port, myxterm_sessions::rlogin::LOGIN_PORT),
            Kind::Rdp => (&self.rdp_port, myxterm_sessions::RDP_PORT),
            Kind::Local | Kind::Serial | Kind::Vnc | Kind::Web | Kind::Ftp | Kind::S3 => {
                return false;
            }
        };
        let Some(typed) = typed_address(&self.text(&self.host, cx)) else {
            return false;
        };
        let (old_user, old_port) = (self.text(&self.user, cx), self.text(port, cx));
        let user_fits = typed.user.as_ref().is_none_or(|u| {
            self.kind != Kind::Telnet && (old_user.trim().is_empty() || old_user.trim() == u)
        });
        let port_fits = typed.port.is_none_or(|p| {
            let old = old_port.trim();
            old.is_empty() || old == p.to_string() || old == default.to_string()
        });
        if !user_fits || !port_fits {
            return false;
        }
        let parts = [
            (&self.host, Some(typed.host)),
            (&self.user, typed.user),
            (port, typed.port.map(|p| p.to_string())),
        ];
        for (field, text) in parts {
            if let Some(text) = text {
                field.update(cx, |f, cx| f.set_text(&text, cx));
            }
        }
        true
    }

    fn save(&mut self, connect: bool, cx: &mut Context<Self>) {
        if self.split_host(cx) {
            // Once the fields have told of their change: that takes away an error or a question that is shown.
            let this = cx.entity().downgrade();
            cx.defer(move |cx| {
                this.update(cx, |this, cx| this.save(connect, cx)).ok();
            });
            return;
        }
        match self.build(cx) {
            Ok(entry) => {
                let risky = self.risky_changes(&entry);
                if needs_confirm(&risky, self.confirm.as_deref()) {
                    // The first Save shows exactly what changes; only a second Save of the same changes goes through
                    // (UI_SPEC §5). The buttons then read "Confirm …" so the second step is visible (S13.02).
                    self.error = None;
                    self.confirm = Some(risky);
                    cx.notify();
                    return;
                }
                cx.emit(EditorEvent::Save {
                    entry: Box::new(entry),
                    connect,
                })
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        match k.key.as_str() {
            // The Change password fields take Enter and Escape while they are open.
            "escape" if self.code.setup.is_some() => self.close_code_setup(window, cx),
            "enter" if self.code.setup.is_some() && !k.modifiers.secondary(cx) => {
                self.save_code(window, cx)
            }
            "escape" if self.pw_change.is_some() => self.close_password_change(window, cx),
            "enter" if self.pw_change.is_some() && !k.modifiers.secondary(cx) => {
                self.save_password(window, cx)
            }
            "escape" => cx.emit(EditorEvent::Cancel),
            "enter" if k.modifiers.secondary(cx) => self.save(k.modifiers.shift, cx),
            "tab" => self.move_focus(!k.modifiers.shift, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// What [`tab_order`] needs to know about the form as it is now.
    fn shape(&self, cx: &App) -> Shape {
        let pw_listed = self
            .credential
            .as_ref()
            .is_some_and(|id| self.credentials.iter().any(|(i, _)| i == id));
        // `password_actions`: shown for a listed credential, or with a notice after Forget.
        let pw_shown = self.credential.is_some() && (pw_listed || self.pw_notice.is_some());
        let raw_log = match self.log_format {
            Some(f) => f == LogFormat::Raw,
            None => self.app_log.format == crate::app_settings::LogFormat::Raw,
        };
        Shape {
            kind: self.kind,
            page: self.page,
            ports_listed: matches!(&self.ports, Some(Ok(p)) if !p.is_empty()),
            via_search: !self
                .tunnel_via
                .as_deref()
                .is_some_and(|id| self.tunnel_hosts.iter().any(|h| h.id == *id)),
            pw_listed,
            use_folders: self.may_use_folders(cx),
            pw_fields: pw_shown && self.pw_change.is_some(),
            engine_hint: cfg!(windows)
                && self.kind == Kind::Ssh
                && pw_listed
                && self.engine == Engine::System,
            code: self.code_shape(cx),
            x11: self.x11,
            agent: self.agent.on,
            agent_keys: self.agent.chosen(),
            own_x: match self.x11_own {
                _ if !self.own_x_offered || !self.own_x_fits() => OwnXShape::NotOffered,
                None => OwnXShape::Off,
                Some(_) if self.x11_full_asked => OwnXShape::Asking,
                Some(_) => OwnXShape::On,
            },
            builtin: self.engine == Engine::Builtin,
            root: self.root_shape(cx),
            proxy: self.proxy_mode,
            folders: !self.folders.is_empty(),
            putty: myxterm_sessionlog::has_putty_codes(&self.text(&self.log_template, cx)),
            raw_log,
            copy_cmd: self.error.is_none() && self.confirm.is_none() && self.preview(cx).is_some(),
            env_custom: self.env_custom,
            shell_other: self.shell_other,
            vnc_tls: self.vnc_security_shown(),
            tls_forget: self.tls_forget_shown(cx),
            term_other: self.term_pick == TermPick::Other,
            tint_own: self.tint == TintPick::Own,
            picture_own: self.picture_pick == PicturePick::Own,
            agent_notes: self.agent_notes_shown(),
            anonymous: self.ftp_anonymous,
            s3_server: self.s3.service == S3Service::Custom,
            shares: myxterm_rdp_folders::SUPPORTED.then(|| self.shares.shape()),
            protocol: self.protocol_shown(),
            rlogin: (self.rlogin.rsh, self.rlogin_prod_shown()),
            gateway: (self.gateway.on, self.gateway.same_user),
            monitors: self.monitors_listed(cx),
            mosh: (crate::mosh_tab::CAN_START, self.mosh_built_in()),
            layouts: self.rdp_keyboard.is_some(),
        }
    }

    fn mosh_options(&self, cx: &App) -> MoshOptions {
        let text = |f: &Entity<TextInput>| none_if_empty(self.text(f, cx).trim().to_string());
        MoshOptions {
            client: self.mosh_client,
            server: text(&self.mosh_server),
            ports: text(&self.mosh_ports),
        }
    }

    /// The built-in Mosh client would open this session.
    fn mosh_built_in(&self) -> bool {
        let mut e = Entry::default();
        e.mosh.client = self.mosh_client;
        crate::mosh_tab::client(&e) == MoshClient::BuiltIn
    }

    /// Mosh: which client, the key, and what the built-in client needs to know of the host.
    fn mosh_page(&self, cx: &mut Context<Self>) -> gpui::Div {
        let hint = |text: &'static str| {
            div()
                .pl(px(162.0))
                .pt_1()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_TERTIARY))
                .child(text)
        };
        let built_in = self.mosh_built_in();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .when(crate::mosh_tab::CAN_START, |d| {
                let chips = self.chip_row(
                    Group::MoshClient,
                    &[
                        (None, tr!(ctx = "which Mosh client", "Automatic")),
                        (
                            Some(MoshClient::System),
                            tr!(ctx = "which Mosh client", "mosh on this computer"),
                        ),
                        (
                            Some(MoshClient::BuiltIn),
                            tr!(ctx = "which Mosh client", "Built in (preview)"),
                        ),
                    ],
                    self.mosh_client,
                    |this, v| this.mosh_client = v,
                    cx,
                );
                d.child(Self::row(
                    tr!("Mosh client"),
                    chips,
                    Some(tr!("Automatic: this computer's mosh if it is installed")),
                ))
            })
            .child(self.key_row(cx))
            .when(built_in, |d| {
                d.child(Self::row(
                    tr!("Path of mosh-server"),
                    self.input(Field::MoshServer),
                    Some(tr!("only if the host doesn't find it by itself")),
                ))
                .child(Self::row(
                    tr!("UDP ports"),
                    div().w(px(162.0)).child(self.input(Field::MoshPorts)),
                    Some(tr!("the host's firewall must let them in")),
                ))
                .child(hint(built_in_mosh()))
            })
            .when(!built_in, |d| {
                d.child(hint(tr!("Mosh signs in with ssh (keys, agent, or a password typed in the tab), then switches to UDP 60000–61000. The host needs mosh-server; jump hosts aren't supported.")))
            })
    }

    /// VNC: the security group shows where the tab can open the session (not "System app"), tunnelled or not
    /// (review VNC-TUNNEL-R1 §6). Only there: the system VNC app decides its own encryption (review VNC-VIEW-R1
    /// round 2, E1).
    fn vnc_security_shown(&self) -> bool {
        self.kind == Kind::Vnc && self.vnc_tab_possible && self.embed != Some(false)
    }

    /// A tunnel in an RDP or VNC tab or of a Telnet session: what the via picker says about a session (review VNC-TUNNEL-R1 §6, VNC-TUNNEL-R2
    /// S4), or nothing.
    fn via_mark(&self, h: &TunnelHost) -> Option<&'static str> {
        if matches!(self.kind, Kind::Telnet | Kind::Rlogin) && !h.proxied {
            return Self::telnet_jump_refused(h)
                .then(|| tr!("uses a jump host: not possible here yet"));
        }
        let in_tab = self.desktop_in_tab();
        if !in_tab && !matches!(self.kind, Kind::Vnc | Kind::Telnet | Kind::Rlogin) {
            return None;
        }
        if h.proxied && (!in_tab || Self::by_system(h)) {
            Some(tr!("uses a proxy"))
        } else if in_tab && Self::by_system(h) && Self::telnet_jump_refused(h) {
            Some(tr!("uses a jump host: needs the built-in SSH engine"))
        } else if h.prod && !self.editor_prod() {
            // The tab and the system-app launcher both open it as PROD (review VNC-TUNNEL-R1 M8).
            Some(tr!(safety, "opens as PROD: its tunnel session is PROD"))
        } else {
            None
        }
    }

    /// The note under the host field for a tunnel in the VNC tab (review VNC-TUNNEL-R1 §6.3).
    fn vnc_host_note(&self, cx: &App) -> Option<String> {
        use myxterm_vnc::policy::Path;
        if !self.vnc_security_shown() || self.tunnel_via.is_none() {
            return None;
        }
        match self.vnc_path(cx) {
            Path::Direct | Path::TunnelLoopback => None,
            Path::TunnelSameHost => Some(tr!("Reached by name from the SSH server.").into()),
            Path::TunnelOnward => Some(tr!(
                "From \u{201c}{via}\u{201d} to this host the connection is not encrypted unless the server offers TLS.",
                via = self
                    .via_session()
                    .map_or(tr!("the SSH server"), |h| h.name.as_str())
            )),
        }
    }

    fn editor_prod(&self) -> bool {
        self.env
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env)
    }

    /// The chosen tunnel session, when it still exists.
    fn via_session(&self) -> Option<&TunnelHost> {
        let id = self.tunnel_via.as_deref()?;
        self.tunnel_hosts.iter().find(|h| h.id == id)
    }

    /// The via of the identity the fields name: `Some(None)` on a direct route, `Some(Some(host:port))` through
    /// the chosen SSH session; `None` when that session no longer exists or its host can't be part of a key
    /// (nothing is looked up or forgotten then).
    fn vnc_via(&self) -> Option<Option<String>> {
        if self.tunnel_via.is_none() {
            return Some(None);
        }
        let via = &self.via_session()?.via;
        myxterm_vnc::records::pin_scope(Some(via))?;
        Some(Some(via.clone()))
    }

    /// The via, host and port the VNC fields name now, as the record and the pin key them.
    fn vnc_identity(&self, cx: &App) -> Option<VncIdentity> {
        let host = self.text(&self.host, cx).trim().to_string();
        if host.is_empty() {
            return None;
        }
        let port = self
            .text(&self.vnc_port, cx)
            .trim()
            .parse::<u16>()
            .unwrap_or(myxterm_sessions::VNC_PORT);
        Some((self.vnc_via()?, host, port))
    }

    /// What is recorded for the identity the fields name (read when the editor opened, when the tunnel hosts
    /// arrived or after Forget; another via, host or port counts as nothing recorded).
    fn vnc_known(&self, cx: &App) -> crate::vnc_view::TlsKnown {
        use myxterm_vnc::records::pin_scope;
        match (&self.vnc_tls_known, self.vnc_identity(cx)) {
            (Some(((v, h, p), k)), Some((via, host, port)))
                if pin_scope(v.as_deref()) == pin_scope(via.as_deref())
                    && h.eq_ignore_ascii_case(&host)
                    && *p == port =>
            {
                *k
            }
            _ => Default::default(),
        }
    }

    /// How the session reaches the VNC server (review VNC-TUNNEL-R1 B1). A tunnel whose session no longer exists
    /// is compared with no host: only a loopback target counts as on the SSH server.
    fn vnc_path(&self, cx: &App) -> myxterm_vnc::policy::Path {
        let target = self.text(&self.host, cx);
        let via_host = self.tunnel_via.as_ref().map(|_| {
            self.via_session()
                .map_or("", |h| myxterm_vnc::records::via_host(&h.via))
        });
        myxterm_vnc::policy::path_for(via_host, &target)
    }

    /// Why Require TLS is on whatever the tick says (VNC-UI-R4 B2, review VNC-TUNNEL-R1 B1): PROD, unless the
    /// tunnel ends on the VNC server's own machine, or the identity used TLS or has a trusted certificate. Shown
    /// ticked and locked; the session's own tick is kept as it was.
    fn require_tls_lock(&self, cx: &App) -> Option<&'static str> {
        use myxterm_vnc::policy::{Path, prod_needs_tls};
        let path = self.vnc_path(cx);
        if prod_needs_tls(self.editor_prod() || self.saved_prod, path) {
            return Some(if path == Path::Direct {
                tr!(safety, "always on for PROD on a direct connection")
            } else {
                tr!(
                    safety,
                    "always on for PROD unless the host is 127.0.0.1, ::1 or localhost on the SSH server"
                )
            });
        }
        let k = self.vnc_known(cx);
        if k.unreadable {
            Some(tr!(
                "on: MyXterm can't read its TLS record or trusted certificates (see below)"
            ))
        } else if k.tls {
            Some(tr!(
                "on: this host and port used TLS before (Forget TLS record\u{2026} to change that)"
            ))
        } else if k.pinned {
            Some(tr!(
                "on: a certificate is trusted for this host and port (Forget TLS record\u{2026} to change that)"
            ))
        } else {
            None
        }
    }

    fn tls_forget_shown(&self, cx: &App) -> bool {
        self.kind == Kind::Vnc
            && !self.editor_prod()
            && !self.saved_prod
            && self.vnc_known(cx).any()
    }

    /// "Forget TLS record…": the first press arms it (no default), the second removes the record and the pin.
    fn forget_tls(&mut self, cx: &mut Context<Self>) {
        if !self.tls_forget_armed {
            self.tls_forget_armed = true;
            self.tls_note = None;
            cx.notify();
            return;
        }
        self.tls_forget_armed = false;
        let Some((via, host, port)) = self.vnc_identity(cx) else {
            return;
        };
        if self.editor_prod() || self.saved_prod {
            return;
        }
        self.tls_note = Some(
            match crate::vnc_view::forget_tls(via.as_deref(), &host, port) {
                Ok(()) => (
                    match &via {
                        None => tr!(
                            "Forgotten: {host}:{port} will be treated as never seen (a connection without TLS asks first).",
                            host = host,
                            port = port
                        ),
                        Some(v) => tr!(
                            "Forgotten: {host}:{port} through {via} will be treated as never seen (other tunnels to it keep theirs).",
                            host = host,
                            port = port,
                            via = v
                        ),
                    },
                    false,
                ),
                Err(e) => (tr!("Couldn't forget: {e}", e = e), true),
            },
        );
        let k = crate::vnc_view::tls_known(via.as_deref(), &host, port);
        self.vnc_tls_known = Some(((via, host, port), k));
        cx.notify();
    }

    fn entity(&self, f: Field) -> Option<&Entity<TextInput>> {
        Some(match f {
            Field::Url => &self.url,
            Field::Host => &self.host,
            Field::User => &self.user,
            Field::Port => &self.port,
            Field::TelnetPort => &self.telnet_port,
            Field::RloginPort => &self.rlogin.port,
            Field::RloginLocalUser => &self.rlogin.local_user,
            Field::RloginCommand => &self.rlogin.command,
            Field::RdpPort => &self.rdp_port,
            Field::GatewayHost => &self.gateway.host,
            Field::GatewayPort => &self.gateway.port,
            Field::GatewayUser => &self.gateway.user,
            Field::VncPort => &self.vnc_port,
            Field::FtpPort => &self.ftp_port,
            Field::FtpFolder => &self.ftp_folder,
            Field::S3Port => &self.s3.port,
            Field::S3Region => &self.s3.region,
            Field::S3Bucket => &self.s3.bucket,
            Field::S3Folder => &self.s3.folder,
            Field::Workdir => &self.workdir,
            Field::ShellPath => &self.shell_path,
            Field::SerialPort => &self.serial_port,
            Field::Baud => &self.baud,
            Field::ViaQuery => &self.via_query,
            // Secret fields are not text inputs: see `secret_entity`.
            Field::PwSecret | Field::PwAgain | Field::CodeKey => return None,
            Field::Name => &self.name,
            Field::EnvCustom => &self.env_text,
            Field::Key => &self.key,
            Field::Certificate => &self.certificate,
            Field::AgentKeys => &self.agent_keys,
            Field::MoshServer => &self.mosh_server,
            Field::MoshPorts => &self.mosh_ports,
            Field::RemoteCmd => &self.remote_cmd,
            Field::SendEnv => &self.send_env,
            Field::Keepalive => &self.keepalive,
            Field::Forwards => &self.forwards,
            Field::Jump => &self.jump,
            Field::Timeout => &self.timeout,
            Field::ProxyCmd => &self.proxy_cmd,
            Field::ProxyHost => &self.proxy_host,
            Field::ProxyPort => &self.proxy_port,
            Field::ProxyUser => &self.proxy_user,
            Field::BreakMs => &self.break_ms,
            Field::PasteLine => &self.paste_line,
            Field::PasteBlock => &self.paste_block,
            Field::PastePause => &self.paste_pause,
            Field::TermOther => &self.term_text,
            Field::TintColour => &self.tint_text,
            Field::CursorColour => &self.cursor_text,
            Field::LogFolder => &self.log_folder,
            Field::LogTemplate => &self.log_template,
            Field::Folder => &self.folder,
            Field::Notes => &self.notes,
            Field::AgentNotes => &self.agent_notes,
        })
    }

    /// The two Change password fields.
    fn secret_entity(&self, f: Field) -> Option<&Entity<SecureInput>> {
        if f == Field::CodeKey {
            return self.code.setup.as_ref().map(|s| &s.key);
        }
        let p = self.pw_change.as_ref()?;
        match f {
            Field::PwSecret => Some(&p.secret),
            Field::PwAgain => Some(&p.again),
            _ => None,
        }
    }

    /// The focus handle of a stop: a text field's own, or one the editor keeps for the control.
    fn stop_handle(&self, stop: Stop, cx: &App) -> Option<FocusHandle> {
        match stop {
            Stop::Field(f) => self
                .entity(f)
                .map(|e| e.read(cx).focus_handle(cx))
                .or_else(|| self.secret_entity(f).map(|e| e.read(cx).focus_handle(cx))),
            _ => Some(
                self.handles
                    .borrow_mut()
                    .entry(stop)
                    .or_insert_with(|| cx.focus_handle().tab_stop(true))
                    .clone(),
            ),
        }
    }

    /// Makes `e` the control of `stop`: its focus handle, the standard ring (DES-007 §5), and its painted bounds
    /// recorded so Tab can scroll it into view.
    fn stop<E>(&self, stop: Stop, e: E, cx: &App) -> E
    where
        E: InteractiveElement + Styled + ParentElement,
    {
        self.rendered.borrow_mut().push(stop);
        let bounds = self.stop_bounds.clone();
        let mut e = match self.stop_handle(stop, cx) {
            Some(h) => e.track_focus(&h),
            None => e,
        };
        // A group's chips and tabs have fills of their own, painted over a ring that is part of the row: its ring is
        // drawn last instead, on top of them (BUG-212: it showed only between and after the chips).
        let on_top = match stop {
            Stop::Group(_) if e.style().background.is_none() => self.stop_handle(stop, cx),
            _ => {
                let ring = theme::focus_ring_for(&mut e);
                e = e.focus_visible(|s| s.shadow(ring));
                None
            }
        };
        e.relative().child(
            gpui::canvas(
                move |b, _, _| {
                    bounds.borrow_mut().insert(stop, b);
                },
                move |b, _, window, _| {
                    if on_top
                        .is_some_and(|h| h.is_focused(window) && window.last_input_was_keyboard())
                    {
                        window.paint_quad(theme::focus_outline(b));
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }

    /// A text field, recorded as drawn (its stop is reachable with Tab).
    fn input(&self, f: Field) -> gpui::AnyElement {
        let e = match (self.entity(f), self.secret_entity(f)) {
            (Some(e), _) => e.clone().into_any_element(),
            (None, Some(e)) => e.clone().into_any_element(),
            (None, None) => return div().into_any_element(),
        };
        self.rendered.borrow_mut().push(Stop::Field(f));
        e
    }

    /// Tab / Shift+Tab (S14.01): the next stop of [`tab_order`] that the last frame drew, wrapping within the sheet,
    /// then scrolled into view.
    fn move_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let order: Vec<Stop> = {
            let drawn = self.rendered.borrow();
            tab_order(&self.shape(cx))
                .into_iter()
                .filter(|s| drawn.contains(s))
                .collect()
        };
        let at = order.iter().position(|s| {
            self.stop_handle(*s, cx)
                .is_some_and(|h| h.is_focused(window))
        });
        let Some(next) = step(order.len(), at, forward).map(|i| order[i]) else {
            return;
        };
        if let Some(h) = self.stop_handle(next, cx) {
            window.focus(&h, cx);
        }
        self.reveal(next, cx);
    }

    /// Scrolls the body so `stop` is fully visible (Tab into a control below the fold or under the footer). Controls
    /// keep their bounds from the last frame, which is where they still are.
    fn reveal(&mut self, stop: Stop, cx: &mut Context<Self>) {
        // The header's Close and the footer sit outside the scrolling body.
        if matches!(
            stop,
            Stop::Button(
                Button::Close | Button::CopyCmd | Button::Cancel | Button::Save | Button::Connect
            )
        ) {
            return;
        }
        let bounds = match stop {
            Stop::Field(f) => match self.entity(f) {
                Some(e) => e.read(cx).painted_bounds(),
                None => self
                    .secret_entity(f)
                    .and_then(|e| e.read(cx).painted_bounds()),
            },
            _ => self.stop_bounds.borrow().get(&stop).copied(),
        };
        let Some(field) = bounds else {
            return;
        };
        let view = self.body_scroll.handle.bounds();
        let offset = self.body_scroll.handle.offset();
        let max = self.body_scroll.handle.max_offset().y;
        let y = crate::reveal::offset_for(
            f32::from(offset.y),
            f32::from(max),
            (f32::from(view.top()), f32::from(view.bottom())),
            (f32::from(field.top()), f32::from(field.bottom())),
        );
        if y != f32::from(offset.y) {
            self.body_scroll
                .handle
                .set_offset(gpui::point(offset.x, px(y)));
            cx.notify();
        }
    }

    /// Field label (DES-007 §5.6): 12/500 secondary; "required" spelled out instead of an asterisk.
    fn label(text: &'static str) -> gpui::Div {
        let (name, required) = match text.strip_suffix(" *") {
            Some(n) => (n, true),
            None => (text, false),
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(size::UI_SECONDARY))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(color::TEXT_SECONDARY))
            .child(name)
            .when(required, |d| {
                d.child(
                    div()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!("required")),
                )
            })
    }

    fn field(&self, label: &'static str, f: Field) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .min_w_0()
            .child(Self::label(label))
            .child(self.input(f))
    }

    /// A labelled row on a settings page: label column 150 px, control, optional dim hint.
    fn row(
        label: &'static str,
        control: impl IntoElement,
        hint: Option<&'static str>,
    ) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(32.0))
            .child(
                div()
                    .w(px(150.0))
                    .flex_none()
                    .text_size(px(size::UI_TEXT))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(label),
            )
            // DES-007 §5.9: the hint sits under its control, not in a far-right third column.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .py_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(control)
                    .when_some(hint, |d, h| {
                        d.child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(h),
                        )
                    }),
            )
    }

    /// SFTP-110: what opening the session shows. For accounts that may only fetch files.
    fn open_as_choices(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut items = Vec::new();
        for (key, label, files) in [
            (
                "open-as-terminal",
                tr!(ctx = "session editor", "Terminal"),
                false,
            ),
            (
                "open-as-files",
                tr!(ctx = "session editor", "Files only"),
                true,
            ),
        ] {
            let on = self.files_only == files;
            items.push((
                Self::chip(key.into(), label.to_string(), on, cx),
                on,
                pick(move |this, _, _| this.files_only = files),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!(ctx = "session editor", "Open as")))
            .child(self.choices(Group::OpenAs, div().flex().flex_wrap().gap_1(), items, cx))
            .when(self.files_only, |d| {
                d.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!("Its files open in the Commander, without a terminal: for accounts that may only transfer files. The startup command and forwarded ports aren't used.")),
                )
            })
    }

    /// Issue #348: whether this session's Files panel opens by itself. "As in Settings" writes nothing.
    fn files_auto_choices(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut items = Vec::new();
        for (key, label, value) in [
            ("files-auto-app", tr!("As in Settings"), None),
            (
                "files-auto-on",
                tr!(ctx = "setting value", "On"),
                Some(true),
            ),
            (
                "files-auto-off",
                tr!(ctx = "session editor", "Off"),
                Some(false),
            ),
        ] {
            let on = self.files_auto == value;
            items.push((
                Self::chip(key.into(), label.to_string(), on, cx),
                on,
                pick(move |this, _, _| this.files_auto = value),
            ));
        }
        Self::row(
            tr!("Open Files automatically"),
            self.choices(Group::FilesAuto, div().flex().gap_1(), items, cx),
            Some(tr!("Off for a switch or router without SFTP")),
        )
        .into_any_element()
    }

    /// #346: "Legacy algorithms" on the Advanced SSH page. Separate switches (a device that needs only `hmac-sha1` gets
    /// only that), off by default; the text names the risk of each.
    fn legacy_group(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let l = self.legacy;
        div()
            .debug_selector(|| "legacy-algorithms".into())
            .pl(px(162.0))
            .pt_3()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(px(size::UI_TEXT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(tr!("Legacy algorithms (old network equipment)")),
            )
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(legacy_hint()),
            )
            .child(self.checkbox(
                Check::LegacyKex,
                l.sha1_kex,
                tr!("SHA-1 key exchange (group14-sha1, group-exchange-sha1)"),
                Some(tr!("SHA-1 is broken for signatures; use only for equipment that offers nothing newer")),
                |t| t.legacy.sha1_kex = !t.legacy.sha1_kex,
                cx,
            ))
            .child(self.checkbox(
                Check::LegacyGroup1,
                l.group1_kex,
                tr!("Key exchange group1-sha1 (1024-bit)"),
                Some(tr!("a 1024-bit group: within reach of a well-funded attacker")),
                |t| t.legacy.group1_kex = !t.legacy.group1_kex,
                cx,
            ))
            .child(self.checkbox(
                Check::LegacyHostKey,
                l.ssh_rsa_host_key,
                tr!("ssh-rsa host keys (SHA-1)"),
                Some(tr!("the server proves its identity with a SHA-1 signature")),
                |t| t.legacy.ssh_rsa_host_key = !t.legacy.ssh_rsa_host_key,
                cx,
            ))
            .child(self.checkbox(
                Check::LegacyCbc,
                l.cbc_ciphers,
                tr!("AES-CBC ciphers"),
                Some(tr!("with an EtM MAC and no strict key exchange, open to the Terrapin attack")),
                |t| t.legacy.cbc_ciphers = !t.legacy.cbc_ciphers,
                cx,
            ))
            .child(self.checkbox(
                Check::LegacyMac,
                l.hmac_sha1,
                tr!("hmac-sha1 MACs"),
                None,
                |t| t.legacy.hmac_sha1 = !t.legacy.hmac_sha1,
                cx,
            ))
            .child(self.checkbox(
                Check::LegacyRsaSig,
                l.rsa_sha1_signatures,
                tr!("SHA-1 signatures with my RSA key (ssh-rsa)"),
                Some(tr!("your key signs with SHA-1 for servers that accept nothing else")),
                |t| t.legacy.rsa_sha1_signatures = !t.legacy.rsa_sha1_signatures,
                cx,
            ))
            .into_any_element()
    }

    fn checkbox(
        &self,
        check: Check,
        on: bool,
        text: &'static str,
        warn: Option<&'static str>,
        toggle: impl Fn(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // DES-007 §5.7: a Tab stop with the standard ring; on = accent fill + white check, off = inset + 3:1 border.
        self.stop(check.into(), div().id(check.id()), cx)
            .flex()
            .items_center()
            .gap_2()
            // A long text wraps instead of running out of the form (Russian and German in a small window).
            .max_w_full()
            .min_h(px(28.0))
            .px_1()
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                toggle(this);
                this.copied = false;
                cx.notify();
            }))
            .child(
                div()
                    .size(px(16.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(size::R_SM))
                    .when(!on, |d| {
                        d.bg(c(color::APP))
                            .border_1()
                            .border_color(c(color::CONTROL_BORDER))
                    })
                    .when(on, |d| {
                        d.bg(c(color::ACCENT_FILL))
                            .child(icon("check", 12.0, color::ON_ACCENT))
                    }),
            )
            .child(
                // Side by side while both fit, else the remark under the text.
                div()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .child(
                        div()
                            .max_w_full()
                            .text_size(px(size::UI_TEXT))
                            .text_color(c(color::TEXT))
                            .child(text),
                    )
                    .when_some(warn.filter(|_| on), |d, w| {
                        d.child(
                            div()
                                .max_w_full()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::WARN))
                                .child(w),
                        )
                    }),
            )
            .into_any_element()
    }

    /// `compact` (a small window, [`editor_fit`]): only the selected type keeps its name; the others are icons with
    /// the name as a tooltip, so all stay on screen.
    fn type_tile(
        &self,
        kind: Kind,
        compact: bool,
        _cx: &mut Context<Self>,
    ) -> (gpui::Stateful<gpui::Div>, bool, Pick) {
        let (id, text, sub) = match kind {
            // The third part is never shown (`sub` below), so it stays plain text.
            Kind::Ssh => ("kind-ssh", "SSH", "terminal + files"), // l10n: not-ui unused
            Kind::Local => (
                "kind-local",
                tr!(ctx = "session type", "Local"),
                crate::platform::local_label(),
            ),
            Kind::Serial => (
                "kind-serial",
                tr!(ctx = "session type", "Serial"),
                "console port", // l10n: not-ui unused
            ),
            // rlogin and rsh are choices under it.
            Kind::Telnet | Kind::Rlogin => ("kind-telnet", "Telnet", "unencrypted"), // l10n: not-ui protocol name
            Kind::Mosh => ("kind-mosh", "Mosh", "roaming SSH"), // l10n: not-ui protocol name
            Kind::Rdp => ("kind-rdp", "RDP", "system client"),  // l10n: not-ui unused
            Kind::Vnc => ("kind-vnc", "VNC", "system viewer"),  // l10n: not-ui unused
            Kind::Web => (
                "kind-web",
                tr!(ctx = "session type", "Web"),
                "in a tab", // l10n: not-ui unused
            ),
            Kind::Ftp => ("kind-ftp", "FTP", "files only"), // l10n: not-ui protocol name
            Kind::S3 => ("kind-s3", "S3", "files only"),    // l10n: not-ui protocol name
        };
        let icon_name = crate::workspace::kind_icon(kind);
        let on = self.kind == kind || (kind == Kind::Telnet && self.kind == Kind::Rlogin);
        let _ = sub; // shown once, under the control, for the selected type
        let named = on || !compact;
        // DES-007 §5.9: one segmented control (icon + name) instead of seven outlined two-line tiles.
        let tile = div()
            .id(id)
            .when(named, |d| d.flex_auto().min_w_0())
            .when(!named, |d| {
                d.flex_none().tooltip(crate::files_panel::tip(text, &[]))
            })
            .h(px(28.0))
            .px(px(TYPE_PAD))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(TYPE_PAD))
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
            .when(!on, |d| d.hover(|s| s.text_color(c(color::TEXT))))
            .child(icon(
                icon_name,
                14.0,
                if on {
                    color::ACCENT
                } else {
                    color::TEXT_TERTIARY
                },
            ))
            .when(named, |d| {
                d.child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(text),
                )
            });
        (tile, on, pick(move |this, _, cx| this.set_kind(kind, cx)))
    }

    /// Switches the session type and the settings page that goes with it.
    fn set_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if self.kind == kind {
            return;
        }
        self.usual_term(self.kind, kind);
        self.kind = kind;
        self.error = None;
        self.start_login(cx);
        // Switching type while on the Logging page stays there when the new type logs too.
        let keep = self.page == Page::Logging && has_terminal_page(kind);
        match kind {
            Kind::Local => {
                if !keep {
                    self.page = Page::Bookmark;
                }
                self.scan_shells(cx);
            }
            Kind::Serial => {
                if !keep {
                    self.page = Page::Serial;
                }
                self.scan_ports(cx);
            }
            Kind::Telnet
            | Kind::Rlogin
            | Kind::Rdp
            | Kind::Vnc
            | Kind::Web
            | Kind::Ftp
            | Kind::S3 => {
                if !keep {
                    self.page = Page::Bookmark;
                }
            }
            Kind::Ssh => {
                if matches!(self.page, Page::Serial | Page::Bookmark) {
                    self.page = Page::Advanced;
                }
            }
            Kind::Mosh => {
                if matches!(self.page, Page::Serial | Page::Network) {
                    self.page = Page::Advanced;
                }
            }
        }
        // The Terminal page stays only for types that have it.
        if self.page == Page::Terminal && !has_terminal_page(kind) {
            self.page = Page::Bookmark;
        }
    }

    /// A click on a type tile goes on to that type's first field (the arrow keys stay on the type row).
    fn focus_first_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        let f = match self.kind {
            Kind::Local => &self.workdir,
            Kind::Serial => &self.serial_port,
            Kind::Web => &self.url,
            Kind::S3 if self.s3.service == S3Service::Aws => &self.s3.region,
            Kind::Ssh
            | Kind::Telnet
            | Kind::Rlogin
            | Kind::Rdp
            | Kind::Vnc
            | Kind::Mosh
            | Kind::Ftp
            | Kind::S3 => &self.host,
        };
        window.focus(&f.focus_handle(cx), cx);
    }

    fn page_tab(
        &self,
        page: Page,
        text: &'static str,
        _cx: &mut Context<Self>,
    ) -> (gpui::Stateful<gpui::Div>, bool, Pick) {
        let on = self.page == page;
        let tab = div()
            .id(text)
            .h(px(32.0))
            .px_3()
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(px(size::UI_TEXT))
            .text_color(c(if on {
                color::TEXT
            } else {
                color::TEXT_SECONDARY
            }))
            .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
            .border_b_2()
            .border_color(c(if on { color::ACCENT } else { color::SURFACE }))
            .hover(|s| s.text_color(c(color::TEXT)))
            .child(text);
        (tab, on, pick(move |this, _, _| this.page = page))
    }

    /// Chooses a file for `field` (the key or the certificate).
    fn pick_file(
        &mut self,
        field: Entity<TextInput>,
        prompt: std::borrow::Cow<'static, str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rx = crate::grants::pick(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(prompt.into()),
            },
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let shown = match (crate::platform::home_dir(), path.to_str()) {
                (Some(h), Some(p)) => match p.strip_prefix(&*h.to_string_lossy()) {
                    Some(rest) => format!("~{rest}"),
                    None => p.to_string(),
                },
                _ => path.to_string_lossy().into_owned(),
            };
            let _ = this.update(cx, |_, cx| {
                field.update(cx, |k, cx| k.set_text(&shown, cx));
            });
        })
        .detach();
    }

    /// Issue #292: "Become root" fills the remote command with `su -` or `sudo -i`. The prompt that follows is the
    /// real one from su or sudo, answered in the tab; a saved password goes there only with a press on its button.
    fn become_choices(&self, cx: &mut Context<Self>) -> gpui::Div {
        let current = self.remote_cmd.read(cx).text();
        let current = current.trim();
        let mut items = Vec::new();
        let folder = self.root_chip(cx);
        let from_folder = folder.as_ref().is_some_and(|(_, on)| *on);
        let folder_has = folder.is_some();
        if let Some((label, on)) = folder {
            items.push((
                Self::chip("become-folder".into(), label, on, cx),
                on,
                pick(move |this, _, cx| {
                    this.from_folder.own_root = false;
                    this.remote_cmd.update(cx, |t, cx| t.set_text("", cx));
                }),
            ));
        }
        for (key, label, cmd) in [
            ("become-none", tr!(ctx = "no remote command", "No"), ""),
            ("become-su", "su -", BECOME_SU),
            ("become-sudo", "sudo -i", BECOME_SUDO),
        ] {
            let on = if cmd.is_empty() {
                current != BECOME_SU && current != BECOME_SUDO && !from_folder
            } else {
                current == cmd
            };
            items.push((
                Self::chip(key.into(), label.to_string(), on, cx),
                on,
                pick(move |this, _, cx| {
                    this.from_folder.own_root = cmd.is_empty() && folder_has;
                    let now = this.remote_cmd.read(cx).text();
                    // "No" clears only a command it set; a custom one stays.
                    if !cmd.is_empty() || matches!(now.trim(), BECOME_SU | BECOME_SUDO) {
                        this.remote_cmd.update(cx, |t, cx| t.set_text(cmd, cx));
                    }
                }),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .pl(px(162.0))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(tr!("Become root after sign-in")),
                    )
                    .child(self.choices(Group::Become, div().flex().gap_1(), items, cx)),
            )
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(become_note()),
            )
    }

    /// "Private key": SSH has it beside "Sign in with" (usability review 2026-12-25, finding 9), Mosh on its page.
    fn key_row(&self, cx: &mut Context<Self>) -> gpui::Div {
        let choose = Workspace::button(
            "pick-key",
            "key",
            tr!(ctx = "session editor", "Choose…"),
            false,
        );
        Self::row(
            tr!("Private key"),
            div()
                .flex()
                .gap_2()
                .child(div().flex_1().min_w_0().child(self.input(Field::Key)))
                .child(
                    self.stop(Button::PickKey.into(), choose, cx)
                        .h(px(28.0))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.pick_file(this.key.clone(), tr!("Use key").into(), window, cx)
                        })),
                ),
            None,
        )
    }

    /// "Certificate file": OpenSSH's `CertificateFile` (SSH-006).
    fn certificate_row(&self, cx: &mut Context<Self>) -> gpui::Div {
        let choose = Workspace::button(
            "pick-certificate",
            "key",
            tr!(ctx = "session editor", "Choose…"),
            false,
        );
        Self::row(
            tr!("Certificate file"),
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.input(Field::Certificate)),
                )
                .child(
                    self.stop(Button::PickCertificate.into(), choose, cx)
                        .h(px(28.0))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.pick_file(
                                this.certificate.clone(),
                                tr!("Use certificate").into(),
                                window,
                                cx,
                            )
                        })),
                ),
            None,
        )
    }

    fn page_body(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let body = div().flex().flex_col().gap_1().pt_3();
        match self.page {
            Page::Advanced => body
                .when(self.kind == Kind::Mosh, |d| d.child(self.mosh_page(cx)))
                .when(self.kind == Kind::Ssh, |d| d
                .child(self.certificate_row(cx))
                .child(Self::row(tr!("Remote command"), self.input(Field::RemoteCmd), None))
                .child(self.become_choices(cx))
                .children(self.root_choice(cx))
                .child(Self::row(tr!("Environment variables"), self.input(Field::SendEnv), Some(tr!("for the server, which takes the names it allows (AcceptEnv); saved as plain text"))))
                .child(Self::row(tr!("Keepalive (s)"), div().w(px(96.0)).child(self.input(Field::Keepalive)), Some(tr!("sends a probe when idle"))))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_x_6()
                        .pl(px(162.0))
                        .child(self.checkbox(Check::Compress, self.compression, tr!("Compression"), None, |t| t.compression = !t.compression, cx))
                        // In the App Store edition both can only be turned off (an imported session has them on).
                        .when(!crate::edition::STORE || self.x11, |d| {
                            d.child(self.checkbox(Check::X11, self.x11, tr!("X11 forwarding"), None, |t| t.x11 = !t.x11, cx))
                        })
                        .when(!crate::edition::STORE || self.agent.on, |d| {
                            d.child(self.agent_switch(cx))
                        })
                        .child(self.checkbox(
                            Check::NoAutoReconnect,
                            self.no_auto_reconnect,
                            tr!("Never reconnect automatically"),
                            Some(tr!("waits for R even when Settings reconnects lost sessions")),
                            |t| t.no_auto_reconnect = !t.no_auto_reconnect,
                            cx,
                        )),
                )
                .when(self.x11, |d| d.child(self.x11_group(cx)))
                .when(self.agent.on && !crate::edition::STORE, |d| {
                    d.child(self.agent_group(cx))
                })
                .when(!crate::edition::STORE, |d| d.child(
                    div()
                        .pl(px(162.0))
                        .pt_2()
                        .flex()
                        .flex_col()
                        .child(self.checkbox(
                            Check::Engine,
                            self.engine == Engine::Builtin,
                            tr!("Use MyXterm's SSH engine (instead of system ssh)"),
                            None,
                            |t| {
                                t.engine = match t.engine {
                                    Engine::Builtin => Engine::System,
                                    Engine::System => Engine::Builtin,
                                }
                            },
                            cx,
                        ))
                        .child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(engine_hint(self.engine)),
                        ),
                ))
                .child(self.files_auto_choices(cx))
                .child(Self::row(tr!("Forwards"), self.input(Field::Forwards), Some(forwards_hint())))
                .child(self.legacy_group(cx)))
                .into_any_element(),
            Page::Network => body
                .child(Self::row(tr!("Jump hosts"), self.input(Field::Jump), Some(tr!("ProxyJump: every host of the chain, nearest first, with commas between them"))))
                .child(Self::row(tr!("Connect timeout (s)"), div().w(px(96.0)).child(self.input(Field::Timeout)), None))
                .child(self.proxy_group(cx))
                .into_any_element(),
            Page::Serial => {
                let mut presets = Vec::new();
                for (i, p) in myxterm_serial::PRESETS.iter().enumerate() {
                    let settings = p.settings;
                    let on = crate::backends::line_settings(&SerialOptions {
                        baud: self.base.serial.baud,
                        data_bits: self.data_bits,
                        parity: self.parity,
                        stop_bits: self.stop_bits,
                        flow: self.flow,
                        ..SerialOptions::default()
                    }) == settings
                        && self.text(&self.baud, cx).trim().is_empty();
                    presets.push((
                        Self::chip(
                            SharedString::from(format!("preset-{i}")),
                            format!("{} · {}", p.name, settings.summary()),
                            on,
                            cx,
                        ),
                        on,
                        pick(move |this, _, cx| {
                            let o = crate::backends::from_line_settings(String::new(), &settings);
                            this.base.serial.baud = o.baud;
                            this.data_bits = o.data_bits;
                            this.parity = o.parity;
                            this.stop_bits = o.stop_bits;
                            this.flow = o.flow;
                            this.baud.update(cx, |b, cx| b.set_text("", cx));
                            this.error = None;
                        }),
                    ));
                }
                let presets =
                    self.choices(Group::Presets, div().flex().flex_wrap().gap_2(), presets, cx);
                body.child(Self::row(tr!("Presets"), presets, None))
                    .child(Self::row(
                        tr!("BREAK length (ms)"),
                        div().w(px(96.0)).child(self.input(Field::BreakMs)),
                        Some(tr!("Send BREAK in the tab; 250 ms default")),
                    ))
                    .child(div().pl(px(162.0)).pt_2().child(self.checkbox(
                        Check::LinesOff,
                        self.lines_off,
                        tr!("Keep DTR and RTS off (for boards that restart when a port is opened)"),
                        None,
                        |t| t.lines_off = !t.lines_off,
                        cx,
                    )))
                    .child(
                        div()
                            .pl(px(162.0))
                            .pt_1()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(if cfg!(target_os = "linux") {
                                tr!("Vendor values follow each vendor's console documentation. On Linux, serial devices need the dialout group (uucp on Arch).")
                            } else {
                                tr!("Vendor values follow each vendor's console documentation.")
                            }),
                    )
                    .into_any_element()
            }
            Page::Terminal => {
                let mut values: Vec<(TermPick, &'static str)> = myxterm_sessions::TERM_CHOICES
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (TermPick::Preset(i), *t))
                    .collect();
                values.push((TermPick::Other, tr!("Other\u{2026}")));
                let chips = self.chip_row(
                    Group::TermType,
                    &values,
                    self.term_pick,
                    |this, v| this.term_pick = v,
                    cx,
                );
                let bells: Vec<_> = std::iter::once((None, tr!("As in Settings")))
                    .chain(
                        (BellMode::ALL.into_iter().map(Some)).zip(crate::workspace::settings_page::bell_labels()),
                    )
                    .collect();
                let other = self.term_pick == TermPick::Other;
                let typed = self.text(&self.term_text, cx);
                let bad = other
                    && !typed.trim().is_empty()
                    && !myxterm_sessions::valid_term(typed.trim());
                let hint = match self.kind {
                    Kind::Telnet => tr!(
                        "Sent when the server asks for the terminal type. Choose vt100 for old network gear that prints stray characters. MyXterm still behaves as xterm. Applies the next time the session opens."
                    ),
                    Kind::Rlogin => tr!(
                        "Sent to the server at the start; rsh sends none. xterm is the usual one here, as old systems know it; choose vt100 if the screen looks wrong. MyXterm still behaves as xterm. Applies the next time the session opens."
                    ),
                    Kind::Local => tr!(
                        "Set as TERM for the shell. Choose vt100 for old network gear that prints stray characters. MyXterm still behaves as xterm. Applies the next time the session opens."
                    ),
                    // The Terminal page is only offered for these and the two above (`has_terminal_page`).
                    Kind::Ssh
                    | Kind::Mosh
                    | Kind::Serial
                    | Kind::Rdp
                    | Kind::Vnc
                    | Kind::Web
                    | Kind::Ftp
                    | Kind::S3 => tr!(
                        "Sent to the server when the session opens. Choose vt100 for old network gear that prints stray characters. MyXterm still behaves as xterm. Applies the next time the session opens."
                    ),
                };
                body.when(has_term_type(self.kind), |d| {
                    d.child(Self::row(tr!(ctx = "session editor", "Terminal type"), chips, None))
                        .when(other, |d| {
                            d.child(Self::row(
                                tr!("Type name"),
                                div().w(px(220.0)).child(self.input(Field::TermOther)),
                                None,
                            ))
                        })
                        .when(bad, |d| {
                            d.child(
                                Self::hint_line(
                                    tr!("Letters, digits and . _ + - only, up to 64 characters, starting with a letter or digit."),
                                )
                                .text_color(c(color::ERROR)),
                            )
                        })
                        .child(Self::hint_line(hint))
                })
                    .child(Self::row(
                        tr!("Background tint"),
                        self.chip_row(
                            Group::Tint,
                            &[
                                (TintPick::Environment, tr!("Follow environment")),
                                (TintPick::Plain, tr!(ctx = "background tint", "None")),
                                (TintPick::Own, tr!(ctx = "background tint", "Own colour")),
                            ],
                            self.tint,
                            |this, v| this.tint = v,
                            cx,
                        ),
                        None,
                    ))
                    .child(Self::hint_line(tr!(
                        "When Settings \u{2192} Terminal tints backgrounds by environment, this session's follows its environment's colour. None keeps it plain. The environment plate and band stay either way."
                    )))
                    .when(self.tint == TintPick::Own, |d| {
                        d.child(self.colour_row(tr!("Tint colour"), Field::TintColour, cx))
                            .child(Self::hint_line(tr!(
                                "A faint wash of this colour. It isn't used where it would make text hard to read (most light schemes), where it would look like production, or in high contrast."
                            )))
                    })
                    .child(self.colour_row(tr!("Cursor colour"), Field::CursorColour, cx))
                    .child(Self::hint_line(tr!(
                        "Empty: the colour scheme's. Made lighter or darker where it couldn't be seen; not used in high contrast."
                    )))
                    .child(self.picture_rows(cx))
                    .child(Self::row(
                        tr!(ctx = "setting name", "Bell"),
                        self.chip_row(Group::Bell, &bells, self.bell, |this, v| this.bell = v, cx),
                        None,
                    ))
                    .child(Self::hint_line(tr!(
                        "What happens when a program rings the bell, at most once a second."
                    )))
                    .child(Self::row(
                        tr!("Pause after each line (ms)"),
                        div().w(px(96.0)).child(self.input(Field::PasteLine)),
                        Some(tr!("Slow paste, for consoles that lose pasted text")),
                    ))
                    .child(Self::row(
                        tr!("Characters at once"),
                        div().w(px(96.0)).child(self.input(Field::PasteBlock)),
                        None,
                    ))
                    .child(Self::row(
                        tr!("Pause after them (ms)"),
                        div().w(px(96.0)).child(self.input(Field::PastePause)),
                        None,
                    ))
                    .child(Self::row(
                        tr!("Next line waits for"),
                        self.chip_row(
                            Group::PasteWait,
                            &[
                                (PasteWait::Nothing, tr!(ctx = "slow paste", "Nothing")),
                                (PasteWait::Echo, tr!(ctx = "slow paste", "The echo")),
                                (PasteWait::Prompt, tr!(ctx = "slow paste", "The prompt")),
                            ],
                            self.paste_wait,
                            |this, v| this.paste_wait = v,
                            cx,
                        ),
                        None,
                    ))
                    .child(Self::hint_line(tr!(
                        "The echo: the device shows the line before Enter is sent. The prompt: it also asks for the next command. If that doesn't come in 10 seconds, the paste stops and waits for you."
                    )))
                    .into_any_element()
            }
            Page::Logging => self.logging_page(cx),
            Page::Bookmark => {
                self.notes_drawn.set(true);
                body.child(Self::row(tr!(ctx = "session editor", "Icon"), self.icon_button(cx), None))
                    .child(Self::row(tr!("Notes"), self.input(Field::Notes), None))
                    .children(self.team_notes.as_ref().map(|(text, changed)| {
                        div()
                            .debug_selector(|| "editor-team-notes".into())
                            .pl(px(162.0))
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(if *changed {
                                color::WARN
                            } else {
                                color::TEXT_TERTIARY
                            }))
                            .child(text.clone())
                    }))
                    .when(self.agent_notes_shown(), |d| {
                        d.child(Self::row(
                            tr!("Notes for AI agents"),
                            self.input(Field::AgentNotes),
                            Some(tr!("A grant keeps the copy it took; editing here does not change a grant already made. Up to 500 characters.")),
                        ))
                    })
                    .child(div().pl(px(162.0)).child(self.checkbox(
                        Check::Favorite,
                        self.favorite,
                        tr!("Favorite (pinned at the top of Hosts)"),
                        None,
                        |t| t.favorite = !t.favorite,
                        cx,
                    )))
                    .into_any_element()
            }
        }
    }

    /// The Bookmark page's icon button (issue #343): the glyph and name in use; Enter, Space, a click or Down opens
    /// the picker under it. Picking only changes the form; Save writes it.
    fn icon_button(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        use crate::session_icons::Glyph;
        use myxterm_sessions::icon::{OwnIcon, SessionIcon};
        let known = self.icon.as_deref().and_then(SessionIcon::parse);
        let own = self.icon.as_deref().and_then(OwnIcon::parse);
        let kind_glyph = Glyph::from(crate::workspace::kind_icon(self.kind));
        let (glyph, label): (Glyph, SharedString) = match (known, own, self.icon.as_deref()) {
            (Some(i), _, _) => (
                crate::session_icons::session_asset(i).into(),
                crate::session_icons::session_name(i).into(),
            ),
            (None, Some(own), _) => match crate::own_icons::name(own) {
                Some(name) => (own.into(), name),
                None => (kind_glyph, tr!("Own icon that isn't here (kept)").into()),
            },
            (None, None, Some(_)) => (
                kind_glyph,
                tr!(ctx = "session icon", "From a newer MyXterm (kept)").into(),
            ),
            (None, None, None) => (
                kind_glyph,
                tr!(ctx = "session icon", "Connection type (default)").into(),
            ),
        };
        self.drop_down(
            Button::Icon,
            "se-icon",
            Some(glyph),
            label,
            self.icon_picker.as_ref(),
            Self::toggle_icon_picker,
            cx,
        )
    }

    /// A button with the value in use that opens a list under it (Enter, Space, a click or Down).
    #[allow(clippy::too_many_arguments)]
    fn drop_down(
        &self,
        stop: Button,
        id: &'static str,
        glyph: Option<crate::session_icons::Glyph>,
        label: SharedString,
        open: Option<&(Entity<crate::list_picker::ListPicker>, Subscription)>,
        toggle: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let open = open.map(|(p, _)| p.clone());
        let is_open = open.is_some();
        let button = self
            .stop(
                stop.into(),
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .h(px(28.0))
                    .w(px(crate::list_picker::WIDTH - 40.0))
                    .max_w_full()
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(size::R_MD))
                    .bg(c(color::RAISED))
                    .border_1()
                    .border_color(c(color::CONTROL_BORDER))
                    .text_color(c(color::TEXT))
                    .cursor_pointer(),
                cx,
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, _| this.press_closes = is_open),
            )
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                if !this.only_closed(ev) {
                    toggle(this, window, cx)
                }
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "down" && !is_open {
                    toggle(this, window, cx);
                    cx.stop_propagation();
                }
            }))
            .children(glyph.map(|g| g.draw(16.0, color::TEXT_SECONDARY)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(label),
            )
            .child(icon("chevron-down", 14.0, color::TEXT_SECONDARY));
        div()
            .relative()
            .child(button)
            .when_some(open, |d, picker| {
                d.child(
                    div().absolute().top_full().left_0().child(
                        gpui::deferred(
                            gpui::anchored()
                                .snap_to_window_with_margin(px(8.0))
                                .child(div().pt(px(4.0)).child(picker)),
                        )
                        .with_priority(2),
                    ),
                )
            })
            .into_any_element()
    }

    /// "Folder": where the session is kept in the tree. An existing folder is chosen from the list, a new one is typed.
    fn folder_field(&self, cx: &mut Context<Self>) -> gpui::Div {
        let open = self.folder_list.as_ref().map(|(p, _)| p.clone());
        let is_open = open.is_some();
        let button = (!self.folders.is_empty()).then(|| {
            self.stop(
                Button::Folders.into(),
                div()
                    .id("se-folders")
                    .debug_selector(|| "se-folders".into())
                    .role(gpui::Role::Button)
                    .aria_label(tr!("Choose a folder"))
                    .size(px(30.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(size::R_MD))
                    .bg(c(color::RAISED))
                    .border_1()
                    .border_color(c(color::CONTROL_BORDER))
                    .hover(|s| s.bg(c(color::HOVER)))
                    .cursor_pointer(),
                cx,
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, _| this.press_closes = is_open),
            )
            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| {
                if !this.only_closed(ev) {
                    this.toggle_folder_list(window, cx)
                }
            }))
            .child(icon("chevron-down", 14.0, color::TEXT_SECONDARY))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!(ctx = "session editor", "Folder")))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap_2()
                    // Down opens the list, from the field and from the button.
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        let plain = !ev.keystroke.modifiers.modified();
                        if ev.keystroke.key == "down" && plain && this.folder_list.is_none() {
                            this.toggle_folder_list(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(div().flex_1().min_w_0().child(self.input(Field::Folder)))
                    .children(button)
                    .when_some(open, |d, list| {
                        d.child(
                            div().absolute().top_full().left_0().child(
                                gpui::deferred(
                                    gpui::anchored()
                                        .snap_to_window_with_margin(px(8.0))
                                        .child(div().pt(px(4.0)).child(list)),
                                )
                                .with_priority(2),
                            ),
                        )
                    }),
            )
    }

    /// Whether this click on a list's button is the press that has just closed the list.
    fn only_closed(&mut self, ev: &gpui::ClickEvent) -> bool {
        std::mem::take(&mut self.press_closes) && !matches!(ev, gpui::ClickEvent::Keyboard(_))
    }

    /// Opens the list of folders under its field, or closes it.
    fn toggle_folder_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.folder_list.is_some() {
            return self.close_folder_list(window, cx);
        }
        if self.folders.is_empty() {
            return;
        }
        let row = |id: &str, label: &str| crate::list_picker::PickItem {
            id: id.to_string().into(),
            label: label.to_string().into(),
            detail: None,
            swatch: None,
            font: None,
            icon: Some("folder".into()),
            words: None,
        };
        let mut items = vec![row("", tr!("No folder"))];
        items.extend(self.folders.iter().map(|f| row(f, f)));
        let now = self.text(&self.folder, cx).trim().to_string();
        let name = tr!(ctx = "list name", "Folder");
        let list = cx.new(|cx| {
            // As wide as the field: a path is long.
            crate::list_picker::ListPicker::new(name, items, now.into(), true, cx).wide(600.0)
        });
        let sub = cx.subscribe_in(
            &list,
            window,
            |this, _, ev: &crate::list_picker::PickerEvent, window, cx| {
                if let crate::list_picker::PickerEvent::Picked(folder) = ev {
                    this.folder.update(cx, |t, cx| t.set_text(folder, cx));
                }
                this.close_folder_list(window, cx);
            },
        );
        window.focus(&list.read(cx).focus_handle(cx), cx);
        self.folder_list = Some((list, sub));
        cx.notify();
    }

    /// Closes it. The keyboard goes back to its button, unless a click has put it somewhere else by now.
    fn close_folder_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((list, _)) = self.folder_list.take() {
            if list.read(cx).has_focus(window, cx)
                && let Some(h) = self.stop_handle(Button::Folders.into(), cx)
            {
                window.focus(&h, cx);
            }
            cx.notify();
        }
    }

    /// Opens the icon picker under its button, or closes it.
    fn toggle_icon_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.icon_picker.is_some() {
            self.close_icon_picker(window, cx);
            return;
        }
        let items = crate::session_icons::session_items(self.kind);
        let current = self.icon.clone().unwrap_or_default();
        let uses = self.icon_uses.clone();
        let picker = crate::own_icons::picker(items, current, uses, cx);
        let sub = cx.subscribe_in(
            &picker,
            window,
            |this, picker, ev: &crate::list_picker::PickerEvent, window, cx| {
                use crate::list_picker::PickerEvent;
                match ev {
                    // A form that has it keeps its number, as the saved sessions do.
                    PickerEvent::Remove(id) => {
                        let failed = this.icon_failed.clone();
                        return crate::own_icons::remove_from(picker, id, failed, cx);
                    }
                    PickerEvent::Picked(id) if id == crate::own_icons::ADD_ID => {
                        this.add_own_icon(cx);
                    }
                    PickerEvent::Picked(id) => {
                        this.icon = (!id.is_empty()).then(|| id.to_string());
                    }
                    PickerEvent::Dismissed => {}
                }
                this.close_icon_picker(window, cx);
            },
        );
        window.focus(&picker.read(cx).focus_handle(cx), cx);
        self.icon_picker = Some((picker, sub));
        cx.notify();
    }

    /// "Add your own…": the system's file dialog, then the picture is in the form; Save writes it.
    fn add_own_icon(&mut self, cx: &mut Context<Self>) {
        let chosen = crate::own_icons::choose(cx);
        cx.spawn(async move |this, cx| {
            let Some(added) = chosen.await else { return };
            let _ = this.update(cx, |this, cx| {
                match added {
                    Ok(icon) => {
                        this.icon = Some(icon.id());
                        this.error = None;
                    }
                    Err(why) => this.error = Some(why),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Closes the icon picker; the keyboard goes back to its button.
    fn close_icon_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.icon_picker.take().is_some() {
            if let Some(h) = self.stop_handle(Button::Icon.into(), cx) {
                window.focus(&h, cx);
            }
            cx.notify();
        }
    }

    /// Environment chips. They live in Basic settings (DES-005): the environment is part of what the host is.
    /// Environment as a segmented control (DES-007 §5.7): the chosen environment takes its own tint, so picking
    /// PROD visibly turns the control red.
    fn env_chips(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        // Built-ins first, then the custom labels (Settings > Hosts > Environment labels), then "Custom…": any other
        // name, typed in the field it reveals (a tag this session already has that is neither opens there, kept).
        let mut choices: Vec<Option<String>> =
            ENVIRONMENTS.iter().map(|e| e.map(str::to_string)).collect();
        let labels = myxterm_sessions::env_labels::installed();
        choices.extend(labels.labels().iter().map(|l| Some(l.name.clone())));
        let envs = div()
            .flex()
            .flex_wrap()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(size::R_LG))
            .bg(c(if theme::theme() == theme::Theme::Light {
                color::HOVER
            } else {
                color::APP
            }));
        let mut items = Vec::new();
        let custom_at = choices.len();
        // One chip lit: the first that matches (a label named "Live" is also the PROD chip's word).
        let mut lit = self.env_custom;
        for (i, env) in choices.into_iter().enumerate() {
            let on = !lit
                && match (self.env.as_deref(), env.as_deref()) {
                    (None, None) => true,
                    (Some(a), Some(b)) => same_env(a, b),
                    _ => false,
                };
            lit |= on;
            let col = env
                .as_deref()
                .and_then(|e| crate::workspace::env_style(Some(e)))
                .map(|(col, _)| col);
            let text_col = match col {
                Some(color::PROD) => color::PROD_TEXT,
                Some(cl) => cl,
                None => color::TEXT,
            };
            let label = env.as_deref().map_or_else(
                || tr!(ctx = "session editor", "None").to_string(),
                crate::workspace::env_label,
            );
            let chip = div()
                .id(("env-chip", i))
                .h(px(24.0))
                .px(px(10.0))
                .flex()
                .items_center()
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .text_size(px(size::UI_SECONDARY))
                .font_weight(FontWeight::MEDIUM)
                .map(|d| match (on, col) {
                    (true, Some(cl)) => d.bg(theme::tint(cl)).text_color(c(text_col)),
                    (true, None) => d
                        .bg(c(color::RAISED))
                        .border_1()
                        .border_color(c(color::BORDER))
                        .text_color(c(color::TEXT)),
                    (false, _) => d
                        .text_color(c(color::TEXT_SECONDARY))
                        .hover(|s| s.text_color(c(color::TEXT))),
                })
                .child(label);
            items.push((
                chip,
                on,
                pick(move |this, _, _| {
                    this.env = env.clone();
                    this.env_custom = false;
                    // Like a typed edit: a pending "Save again to confirm" was about the old choice.
                    this.confirm = None;
                }),
            ));
        }
        // "Custom…" takes the tint of what its field holds: PROD red for "live", neutral for "QA".
        let custom_col = self
            .env
            .as_deref()
            .filter(|_| self.env_custom)
            .and_then(|e| crate::workspace::env_style(Some(e)))
            .map(|(col, _)| col);
        let on = self.env_custom;
        let chip = div()
            .id(("env-chip", custom_at))
            .h(px(24.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .text_size(px(size::UI_SECONDARY))
            .font_weight(FontWeight::MEDIUM)
            .map(|d| match (on, custom_col) {
                (true, Some(color::PROD)) => d
                    .bg(theme::tint(color::PROD))
                    .text_color(c(color::PROD_TEXT)),
                (true, _) => d
                    .bg(c(color::RAISED))
                    .border_1()
                    .border_color(c(color::BORDER))
                    .text_color(c(color::TEXT)),
                (false, _) => d
                    .text_color(c(color::TEXT_SECONDARY))
                    .hover(|s| s.text_color(c(color::TEXT))),
            })
            .child(tr!("Custom\u{2026}"));
        items.push((
            chip,
            on,
            pick(|this, window, cx| {
                if !this.env_custom {
                    this.env_custom = true;
                    this.env = custom_env(&this.env_text.read(cx).text());
                    this.confirm = None;
                }
                // Straight to the name; arrow keys put focus back on the chips (`choices`).
                window.focus(&this.env_text.focus_handle(cx), cx);
            }),
        ));
        self.choices(Group::Env, envs, items, cx)
    }

    /// Under the environment chips while "Custom…" is picked and its name is one of the production words: that name
    /// is PROD everywhere (red plate, every PROD guard), so the editor says so.
    fn env_custom_note(&self) -> Option<gpui::Div> {
        let env = self.env.as_deref().filter(|_| self.env_custom)?;
        myxterm_sessions::is_prod_env(env).then(|| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::PROD_TEXT))
                .child(tr!("Counts as PROD"))
        })
    }

    /// The chosen credential's index row (no keychain access): id, label, a password (not a key passphrase), held by a
    /// password manager.
    fn chosen_credential(&self) -> Option<(String, String, bool, bool)> {
        let id = self.credential.clone()?;
        let store = crate::credentials_view::open_store().ok()?;
        let row = store.get(&id)?;
        Some((
            id,
            row.label.clone(),
            row.kind == myxterm_vault::Kind::Password,
            row.provider.is_some(),
        ))
    }

    /// Why the saved password can't be changed here now: it is written at once, and the saved session still leads to the
    /// old address until Save. The new machine's password would go to the old one (GHSA-46cm-f6wh-mw2h).
    fn password_waits_for_save(&self, cx: &App) -> Option<String> {
        if self.is_new {
            return None;
        }
        match self.build(cx) {
            Ok(e) if crate::place::of(&e) == crate::place::of(&self.base) => None,
            Ok(_) => Some(
                tr!("Save the session first: its address or route was changed here, and the password is saved at once.")
                    .into(),
            ),
            Err(why) => Some(why),
        }
    }

    fn open_password_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = self.password_waits_for_save(cx) {
            self.pw_notice = Some((why, true));
            cx.notify();
            return;
        }
        self.close_code_setup(window, cx);
        let change = PasswordChange::new(cx);
        window.focus(&change.secret.focus_handle(cx), cx);
        self.pw_change = Some(change);
        self.pw_forget_armed = false;
        self.pw_notice = None;
        cx.notify();
    }

    /// Closes the Change password fields and wipes what was typed.
    fn close_password_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.pw_change.take() {
            p.clear(cx);
            // Back to Change password (it shows again), else the sign-in choice: never to the sheet itself, where
            // the next Tab would start over at the top (S14.01).
            let back: Stop = if self.shape(cx).pw_listed {
                Button::PwChange.into()
            } else {
                Button::SignIn.into()
            };
            if let Some(h) = self.stop_handle(back, cx) {
                window.focus(&h, cx);
            }
        }
        cx.notify();
    }

    /// Saves the typed password as the chosen credential's new secret, on the vault thread (BUG-019). The fields are
    /// wiped at once, whatever happens. A secret marked rejected may be sent again afterwards.
    fn save_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pw_busy.is_some() {
            return;
        }
        if let Some(why) = self.password_waits_for_save(cx) {
            self.pw_notice = Some((why, true));
            cx.notify();
            return;
        }
        let Some(p) = &self.pw_change else { return };
        // "Type it again" is compared inside the fields; the value leaves only as the vault's zeroizing secret.
        let secret = match p.take(cx) {
            Ok(s) => s,
            Err(why) => {
                self.pw_notice = Some((why.into(), true));
                window.focus(&p.secret.focus_handle(cx), cx);
                cx.notify();
                return;
            }
        };
        let Some((id, label, _, external)) = self.chosen_credential() else {
            self.pw_notice = Some((tr!("This credential no longer exists.").into(), true));
            cx.notify();
            return;
        };
        if external {
            self.pw_notice = Some((
                tr!("This password lives in a password manager: change it there.").into(),
                true,
            ));
            cx.notify();
            return;
        }
        let store = crate::credentials_view::store_name();
        self.run_password_job(
            tr!(
                "Saving the new password of \u{201c}{label}\u{201d} in the {store}\u{2026}",
                label = label,
                store = store
            ),
            move || crate::password_change::rotate_blocking(&id, &secret),
            move |this, r, window, cx| match r {
                Ok(()) => {
                    this.close_password_change(window, cx);
                    this.pw_notice =
                        Some((crate::password_change::saved_text(&label, store), false));
                }
                Err(e) => this.pw_notice = Some((crate::password_change::not_saved_text(&e), true)),
            },
            window,
            cx,
        );
    }

    /// "Forget password": the first press arms it, the second deletes the credential from the OS store (on the vault
    /// thread) and clears it from this session (Save the session to keep that).
    fn forget_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pw_busy.is_some() {
            return;
        }
        if !self.pw_forget_armed {
            self.pw_forget_armed = true;
            self.pw_notice = None;
            cx.notify();
            return;
        }
        self.pw_forget_armed = false;
        let Some((id, label, _, _)) = self.chosen_credential() else {
            self.pw_notice = Some((tr!("This credential no longer exists.").into(), true));
            cx.notify();
            return;
        };
        let store = crate::credentials_view::store_name();
        let job_id = id.clone();
        self.run_password_job(
            tr!(
                "Removing \u{201c}{label}\u{201d} from the {store}\u{2026}",
                label = label,
                store = store
            ),
            move || {
                let _one_at_a_time = crate::vault_io::write_lock();
                let mut s = crate::credentials_view::open_store()?;
                let gone = s.delete(&job_id).map_err(|e| e.to_string());
                crate::vault_io::forget_details(&job_id);
                gone.map(|_| ())
            },
            move |this, r, window, cx| match r {
                Ok(()) => {
                    this.close_password_change(window, cx);
                    this.credentials.retain(|(i, _)| *i != id);
                    if this.credential.as_deref() == Some(id.as_str()) {
                        this.credential = None;
                    }
                    this.pw_notice = Some((
                        tr!(
                            "Forgot \u{201c}{label}\u{201d}: it was removed from the {store}, for every session that used it. Save this session to keep it without a stored password.",
                            label = label,
                            store = store
                        ),
                        false,
                    ));
                }
                Err(e) => {
                    this.pw_notice = Some((tr!("Not forgotten: {e}.", e = e), true))
                }
            },
            window,
            cx,
        );
    }

    /// Runs a Change / Forget job on the vault thread; says after [`crate::vault_io::STORE_TIMEOUT`] that the store
    /// hasn't answered and keeps waiting; `done` runs on the UI thread.
    fn run_password_job(
        &mut self,
        busy: String,
        job: impl FnOnce() -> Result<(), String> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<(), String>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pw_busy = Some(busy);
        self.pw_notice = None;
        self._pw_task = Some(crate::password_change::run_job(
            window,
            cx,
            job,
            |v: &mut Self, cx| {
                v.pw_busy = Some(crate::vault_io::slow_text(
                    crate::credentials_view::store_name(),
                ));
                cx.notify();
            },
            move |v, result, window, cx| {
                v.pw_busy = None;
                v._pw_task = None;
                done(v, result, window, cx);
                cx.emit(EditorEvent::CredentialsChanged);
                cx.notify();
            },
        ));
        cx.notify();
    }

    /// Change password / Forget password for the chosen stored credential (GitHub Discussion #87), and their state.
    fn password_actions(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let id = self.credential.as_ref()?;
        if !self.credentials.iter().any(|(i, _)| i == id) && self.pw_notice.is_none() {
            return None;
        }
        let busy = self.pw_busy.is_some();
        let mut col = div().flex().flex_col().gap(px(6.0));
        if self.credentials.iter().any(|(i, _)| i == id) {
            let mut row = div().flex().flex_wrap().items_center().gap_2();
            if self.pw_change.is_none() {
                row = row.child(
                    self.stop(
                        Button::PwChange.into(),
                        Workspace::button(
                            "pw-change",
                            "refresh",
                            tr!("Change password\u{2026}"),
                            false,
                        ),
                        cx,
                    )
                    .h(px(26.0))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_password_change(window, cx)),
                    ),
                );
            }
            row = row.child(
                self.stop(
                    Button::PwForget.into(),
                    Workspace::button(
                        "pw-forget",
                        "close",
                        if self.pw_forget_armed {
                            tr!("Forget it everywhere? Click again")
                        } else {
                            tr!("Forget password")
                        },
                        false,
                    ),
                    cx,
                )
                .h(px(26.0))
                .when(self.pw_forget_armed, |d| d.text_color(c(color::ERROR)))
                .on_click(cx.listener(|this, _, window, cx| this.forget_password(window, cx))),
            );
            col = col.child(row);
            if self.pw_forget_armed {
                col = col.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .child(tr!(
                            "This removes the stored password from the {store} for every session that uses it; they ask for it again.",
                            store = crate::credentials_view::store_name()
                        )),
                );
            }
        }
        if self.pw_change.is_some() {
            col =
                col.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(200.0)).child(self.input(Field::PwSecret)))
                        .child(div().w(px(200.0)).child(self.input(Field::PwAgain)))
                        .child(
                            self.stop(
                                Button::PwSave.into(),
                                Workspace::button(
                                    "pw-save",
                                    "lock",
                                    if busy {
                                        tr!(button, ctx = "password sheet", "Saving\u{2026}")
                                    } else {
                                        tr!(button, ctx = "password sheet", "Save new password")
                                    },
                                    true,
                                ),
                                cx,
                            )
                            .h(px(26.0))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_password(window, cx)),
                            ),
                        )
                        .child(
                            self.stop(
                                Button::PwCancel.into(),
                                Workspace::button(
                                    "pw-cancel",
                                    "close",
                                    tr!(button, ctx = "session editor question", "Cancel"),
                                    false,
                                ),
                                cx,
                            )
                            .h(px(26.0))
                            .on_click(cx.listener(
                                |this, _, window, cx| this.close_password_change(window, cx),
                            )),
                        ),
                );
        }
        if let Some(b) = &self.pw_busy {
            col = col.child(
                div()
                    .id("pw-busy")
                    .role(gpui::Role::Status)
                    .aria_label(b.clone())
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(b.clone()),
            );
        } else if let Some((n, failed)) = &self.pw_notice {
            col = col.child(
                div()
                    .id("pw-notice")
                    .role(if *failed {
                        gpui::Role::Alert
                    } else {
                        gpui::Role::Status
                    })
                    .aria_label(n.clone())
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if *failed { color::WARN } else { color::OK }))
                    .child(crate::select_text::select_text(
                        "password-notice",
                        0,
                        n.clone(),
                    )),
            );
        }
        Some(col.into_any_element())
    }

    /// The first choice of the list `which` opens: no saved login.
    fn no_login(&self, which: Button) -> &'static str {
        if matches!(which, Button::ProxyCred | Button::RootCred) {
            return tr!("No password");
        }
        match self.kind {
            Kind::Ssh => tr!("SSH keys / agent"),
            Kind::S3 => tr!("Type the secret key"),
            Kind::Rdp | Kind::Ftp => tr!("Type the password"),
            Kind::Telnet
            | Kind::Rlogin
            | Kind::Serial
            | Kind::Local
            | Kind::Vnc
            | Kind::Mosh
            | Kind::Web => {
                tr!("None (type it)")
            }
        }
    }

    /// The login chosen with `which`.
    fn chosen_login(&self, which: Button) -> Option<&String> {
        match which {
            Button::ProxyCred => self.proxy_credential.as_ref(),
            Button::RootCred => {
                (self.root.asked.as_ref()).or(self.root.chosen.as_ref().map(|r| &r.credential))
            }
            _ => self.credential.as_ref(),
        }
    }

    fn login_label(&self, which: Button, cx: &App) -> String {
        let folder = (which == Button::SignIn && !self.own_sign_in(cx))
            .then(|| self.folder_label(cx))
            .flatten();
        match self.chosen_login(which) {
            None => folder.unwrap_or_else(|| self.no_login(which).to_string()),
            Some(id) => {
                let known = self.credentials.iter().find(|(i, _)| i == id);
                known.map_or_else(|| tr!("(not a saved login)").to_string(), |l| l.1.clone())
            }
        }
    }

    /// The button that shows the chosen login and opens the list of all saved ones.
    fn login_button(&self, which: Button, cx: &mut Context<Self>) -> gpui::AnyElement {
        let label = self.login_label(which, cx);
        let open = self.login_list.as_ref().filter(|(w, _)| *w == which);
        let (id, toggle): (_, fn(&mut Self, &mut Window, &mut Context<Self>)) = match which {
            Button::ProxyCred => ("se-proxy-login", |this, window, cx| {
                this.toggle_logins(Button::ProxyCred, window, cx)
            }),
            Button::RootCred => ("se-root-login", |this, window, cx| {
                this.toggle_logins(Button::RootCred, window, cx)
            }),
            _ => ("se-login", |this, window, cx| {
                this.toggle_logins(Button::SignIn, window, cx)
            }),
        };
        self.drop_down(
            which,
            id,
            Some("key".into()),
            label.into(),
            open.map(|(_, list)| list),
            toggle,
            cx,
        )
    }

    /// Opens the list of saved logins under its button, or closes it.
    fn toggle_logins(&mut self, which: Button, window: &mut Window, cx: &mut Context<Self>) {
        if self.login_list.is_some() {
            return self.close_logins(window, cx);
        }
        let row = |id: &str, label: &str, icon| crate::list_picker::PickItem {
            id: id.to_string().into(),
            label: label.to_string().into(),
            detail: None,
            swatch: None,
            font: None,
            icon,
            words: None,
        };
        let mut logins: Vec<_> = self.credentials.iter().collect();
        logins.sort_by_key(|(_, label)| label.to_lowercase());
        let folder = (which == Button::SignIn)
            .then(|| self.folder_label(cx))
            .flatten();
        let from_folder = folder.is_some() && !self.own_sign_in(cx);
        let mut items: Vec<_> = (folder.iter())
            .map(|l| row(from_folder::ROW, l, Some("folder".into())))
            .collect();
        items.push(row("", self.no_login(which), None));
        items.extend(logins.iter().map(|(id, l)| row(id, l, Some("key".into()))));
        let now = match self.chosen_login(which) {
            None if from_folder => from_folder::ROW.to_owned(),
            login => login.cloned().unwrap_or_default(),
        };
        let name = tr!(ctx = "list name", "Login");
        let list =
            cx.new(|cx| crate::list_picker::ListPicker::new(name, items, now.into(), true, cx));
        let sub = cx.subscribe_in(
            &list,
            window,
            move |this, _, ev: &crate::list_picker::PickerEvent, window, cx| {
                this.close_logins(window, cx);
                if let crate::list_picker::PickerEvent::Picked(id) = ev {
                    if id == from_folder::ROW {
                        return this.use_folders(window, cx);
                    }
                    let id = (!id.is_empty()).then(|| id.to_string());
                    this.pick_login(which, id, window, cx);
                }
            },
        );
        window.focus(&list.read(cx).focus_handle(cx), cx);
        self.login_list = Some((which, (list, sub)));
        cx.notify();
    }

    /// Closes it. The keyboard goes back to its button, unless a click has put it somewhere else by now.
    fn close_logins(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((which, (list, _))) = self.login_list.take() {
            if list.read(cx).has_focus(window, cx)
                && let Some(h) = self.stop_handle(which.into(), cx)
            {
                window.focus(&h, cx);
            }
            cx.notify();
        }
    }

    fn pick_login(
        &mut self,
        which: Button,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm = None;
        if which == Button::ProxyCred {
            self.proxy_credential = id;
            self.error = None;
        } else if which == Button::RootCred {
            self.pick_root(id);
        } else {
            if self.credential != id {
                self.close_password_change(window, cx);
                self.pw_forget_armed = false;
                self.pw_notice = None;
            }
            // A saved password and "no password" exclude each other.
            self.blank_password &= id.is_none();
            // "SSH keys / agent" is an answer only where the folder has another one.
            self.from_folder.own_sign_in = id.is_none() && self.folder_with(cx).is_some();
            self.from_folder.touched = true;
            self.credential = id;
            self.read_key_name(cx);
        }
        cx.notify();
    }

    /// "Sign in with": SSH keys/agent (default) or a named credential from the Credentials tab.
    fn credential_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let ssh = self.kind == Kind::Ssh;
        let rdp = self.kind == Kind::Rdp;
        let row = self.login_button(Button::SignIn, cx);
        let missing = self
            .credential
            .as_ref()
            .is_some_and(|id| !self.credentials.iter().any(|(i, _)| i == id));
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!("Sign in with")))
            .child(
                div()
                    .when(ssh && self.ask_sign_in, |d| d.opacity(0.5))
                    .child(row),
            )
            .children(self.folder_line(cx))
            .when(ssh, |d| {
                d.child(self.key_row(cx)).child(self.checkbox(
                    Check::AskSignIn,
                    self.ask_sign_in,
                    tr!("Ask for credentials on connect"),
                    None,
                    |t| t.ask_sign_in = !t.ask_sign_in,
                    cx,
                ))
                .child(self.checkbox(
                    Check::Monitor,
                    !self.no_monitor,
                    tr!("Show the host's load (CPU, memory, disks, network)"),
                    Some(tr!("in the status bar and the Monitor panel; off: no command runs on the host for it")),
                    |t| t.no_monitor = !t.no_monitor,
                    cx,
                ))
            })
            .when(rdp, |d| {
                d.child(self.checkbox(
                    Check::Blank,
                    self.blank_password,
                    tr!("This account has no password"),
                    Some(tr!("RDP in a tab signs in with a blank password; an empty password field alone never does. Windows must allow it for network sign-ins")),
                    |t| {
                        t.blank_password = !t.blank_password;
                        if t.blank_password {
                            t.credential = None;
                            // As when another choice is picked: a new password typed for that credential is wiped.
                            t.pw_change = None;
                            t.pw_forget_armed = false;
                            t.pw_notice = None;
                        }
                    },
                    cx,
                ))
            })
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if missing { color::WARN } else { color::TEXT_TERTIARY }))
                    .child(if missing {
                        if self.is_key_passphrase(self.credential.as_deref()) {
                            tr!("This session names the passphrase of a key, which is not a login. Pick another or use keys.")
                        } else {
                            tr!("This session's credential no longer exists. Pick another or use keys.")
                        }
                    } else if rdp {
                        tr!("RDP in a tab only: the credential's password is sent for you inside Network Level Authentication, after the server's certificate is verified. The system client always asks itself.")
                    } else if self.kind == Kind::S3 {
                        tr!("A credential's password is the secret access key. It signs requests and is never sent. Without a credential the key is asked for when you connect, and MyXterm can remember it.")
                    } else if self.kind == Kind::Ftp {
                        tr!(
                            safety,
                            "The credential's password is sent after the server's certificate is verified; over plain FTP only when it is marked \u{201c}May be sent unencrypted\u{201d} in Credentials, and never on PROD. Without a credential the password is asked for when you connect."
                        )
                    } else if !ssh {
                        telnet_saved_hint()
                    } else if self.ask_sign_in {
                        tr!("The user name is asked each time, before anything connects; keys and the agent are tried first, then the server's own questions. The credential chosen above stays stored but isn't used here, and no password is remembered. Tunnels, agents and commands on several hosts can't use this session. With the system's OpenSSH, a second tab with the same name may use the connection that is already open.")
                    } else if self.credentials.is_empty() && self.engine == Engine::Builtin {
                        tr!("No key? Leave this as it is: the password is asked for when you connect, and MyXterm can remember it. Named logins are in Tools > Credentials.")
                    } else if self.credentials.is_empty() {
                        tr!("No key? Leave this as it is: the password is asked for when you connect. Named logins are in Tools > Credentials.")
                    } else if self.engine == Engine::Builtin {
                        tr!("Built-in SSH engine: the credential's login name is used when Username is empty, and its password is sent for you once, at this host's own password prompt (a jump host uses its own saved session's credential, never this one). Without a credential, the sign-in card offers \u{201c}Remember this password\u{201d}.")
                    } else if cfg!(unix) {
                        tr!("System OpenSSH: the credential's login name is used when Username is empty. With OpenSSH 8.4 or newer its password is sent for you once, at ssh's own password prompt for this host, when the host key was already in known_hosts, and that prompt's card offers \u{201c}Remember this password\u{201d}. Jump hosts and keyboard-interactive questions are asked in the terminal, never stored.")
                    } else {
                        tr!("System OpenSSH on Windows: the credential's login name is used when Username is empty; ssh asks for the password in the terminal, and stored or remembered passwords aren't used. The built-in SSH engine (Advanced) uses them.")
                    }),
            )
            .children(self.password_actions(cx))
            .when(cfg!(windows) && ssh && self.credential.is_some() && !missing && self.engine == Engine::System, |d| {
                d.child(
                    self.stop(Button::EngineHint.into(), div().id("engine-hint"), cx)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page = Page::Advanced;
                            cx.notify();
                        }))
                        .child(tr!("On Windows, stored passwords need the built-in SSH engine: turn it on in Advanced SSH.")),
                )
            })
            .children(self.code_row(cx))
    }

    /// Under "X11 forwarding": which X server and how much the remote programs may do (SSH-018).
    fn x11_group(&self, cx: &mut Context<Self>) -> gpui::Div {
        use myxterm_sessions::OwnXServer;
        let line = |text: &'static str, warn: bool| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(if warn {
                    color::WARN
                } else {
                    color::TEXT_TERTIARY
                }))
                .child(text)
        };
        let g = div().pl(px(162.0)).flex().flex_col();
        let own = self
            .x11_own
            .filter(|_| self.own_x_offered && self.own_x_fits());
        let g = if !self.own_x_offered {
            g
        } else if self.own_x_fits() {
            g.child(self.checkbox(
                Check::X11Own,
                own.is_some(),
                tr!("MyXterm's own X server (experimental)"),
                None,
                |t| {
                    t.x11_full_asked = false;
                    t.x11_own = match t.x11_own {
                        None => Some(OwnXServer::Limited),
                        Some(_) => None,
                    }
                },
                cx,
            ))
        } else {
            g.child(line(
                tr!("MyXterm's own X server isn't offered with system ssh: that ssh would need a port open to every program on this computer. It works with MyXterm's SSH engine."),
                false,
            ))
        };
        let Some(mode) = own else {
            return g
                .child(self.checkbox(
                    Check::X11Trusted,
                    self.x11_trusted,
                    tr!("Trusted X11"),
                    Some(tr!("remote X programs get full access to your display: other windows, keystrokes, screen")),
                    |t| t.x11_trusted = !t.x11_trusted,
                    cx,
                ))
                .child(line(x11_hint(), false));
        };
        let g = g
            .child(line(crate::own_x::warning(), true))
            .children((!self.update_checks).then(|| {
                line(
                    tr!("This MyXterm doesn't look for updates by itself, so it isn't told when a flaw is found in its X server and won't switch it off."),
                    true,
                )
            }))
            .child(self.checkbox(
                Check::X11Full,
                mode == OwnXServer::Full,
                tr!("Full mode"),
                None,
                |t| match t.x11_own {
                    Some(OwnXServer::Full) => t.x11_own = Some(OwnXServer::Limited),
                    _ => t.x11_full_asked = !t.x11_full_asked,
                },
                cx,
            ))
            .child(line(
                tr!("Off = Limited: the remote programs get only the basic functions of the X server, so there is less to attack, and new windows can open for 20 minutes after connecting. Some programs need Full mode. In both modes the programs of a connection can see each other's windows and what is typed there."),
                false,
            ));
        if !self.x11_full_asked {
            return g;
        }
        g.child(line(
            tr!(safety, "In Full mode the remote programs can use every function of the X server, so a hostile one has more ways to attack it and, through it, this computer. Use Full mode?"),
            true,
        ))
        .child(
            div()
                .flex()
                .gap_2()
                .pt_1()
                .child(
                    self.stop(
                        Button::X11FullYes.into(),
                        Workspace::button("x11-full-yes", "check", tr!(button, "Use Full mode"), false),
                        cx,
                    )
                    .h(px(26.0))
                    .on_click(cx.listener(|t, _, _, cx| {
                        t.x11_own = Some(OwnXServer::Full);
                        t.x11_full_asked = false;
                        cx.notify();
                    })),
                )
                .child(
                    self.stop(
                        Button::X11FullNo.into(),
                        Workspace::button("x11-full-no", "close", tr!(button, "Stay with Limited"), false),
                        cx,
                    )
                    .h(px(26.0))
                    .on_click(cx.listener(|t, _, _, cx| {
                        t.x11_full_asked = false;
                        cx.notify();
                    })),
                ),
        )
    }

    /// "Proxy" (SSH-010): None / SOCKS5 / HTTP / Command, then the fields that apply. In front of the first hop.
    fn proxy_group(&self, cx: &mut Context<Self>) -> gpui::Div {
        let hint = |text: &'static str, warn: bool| {
            div()
                .pl(px(162.0))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(if warn {
                    color::WARN
                } else {
                    color::TEXT_TERTIARY
                }))
                .child(text)
        };
        let mode = div().pl(px(162.0)).pt_2().child(self.chip_group(
            Group::ProxyMode,
            tr!("Proxy"),
            &[
                (ProxyMode::None, tr!(ctx = "session editor", "None")),
                (ProxyMode::Socks5, "SOCKS5"),
                (ProxyMode::Http, "HTTP CONNECT"),
                (ProxyMode::Command, tr!("Command")),
            ][..if crate::edition::STORE { 3 } else { 4 }],
            self.proxy_mode,
            |t, m| t.proxy_mode = m,
            cx,
        ));
        let mut g = div().flex().flex_col().gap_1().child(mode);
        match self.proxy_mode {
            ProxyMode::None => {}
            ProxyMode::Command => {
                g = g
                    .child(Self::row(tr!("Proxy command"), self.input(Field::ProxyCmd), Some(tr!("program and arguments; quote words with spaces; %h %p %r = host, port, user"))))
                    .child(hint(
                        if self.engine == Engine::Builtin {
                            tr!("Run directly, never through a shell: each word reaches the program as written. It is stopped when the session closes.")
                        } else {
                            tr!("System ssh hands it to MyXterm's helper, which starts it directly: your shell never sees the words. Jump hosts need the built-in engine.")
                        },
                        false,
                    ));
            }
            ProxyMode::Socks5 | ProxyMode::Http => {
                g = g
                    .child(Self::row(
                        tr!("Proxy host"),
                        self.input(Field::ProxyHost),
                        None,
                    ))
                    .child(Self::row(
                        tr!("Proxy port"),
                        div().w(px(96.0)).child(self.input(Field::ProxyPort)),
                        Some(if self.proxy_mode == ProxyMode::Socks5 {
                            tr!("empty = 1080")
                        } else {
                            tr!("empty = 3128")
                        }),
                    ))
                    .child(Self::row(
                        tr!("Proxy user"),
                        self.input(Field::ProxyUser),
                        None,
                    ));
                if self.engine == Engine::Builtin {
                    g = g.child(
                        div()
                            .pl(px(162.0))
                            .pt_1()
                            .child(self.proxy_credential_picker(cx)),
                    );
                    g = g.child(hint(
                        tr!("Proxy sign-in isn't encrypted: the credential must list the proxy host exactly and be marked \"May be sent unencrypted\" in Credentials. Never used for PROD sessions."),
                        false,
                    ));
                } else {
                    g = g.child(hint(
                        tr!("Proxy sign-in (user and password) needs the built-in SSH engine: turn it on in Advanced SSH."),
                        !self.text(&self.proxy_user, cx).trim().is_empty() || self.proxy_credential.is_some(),
                    ));
                }
                g = g.child(hint(
                    if self.proxy_mode == ProxyMode::Socks5 {
                        tr!("Host names are resolved by the proxy (no local DNS lookup). With jump hosts (built-in engine only), the proxy carries the first one.")
                    } else {
                        tr!("With jump hosts (built-in engine only), the proxy carries the first one.")
                    },
                    false,
                ));
            }
        }
        g
    }

    /// The proxy password: none, or a named credential (its secret is read only while connecting).
    fn proxy_credential_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let row = self.login_button(Button::ProxyCred, cx);
        let missing = self
            .proxy_credential
            .as_ref()
            .is_some_and(|id| !self.credentials.iter().any(|(i, _)| i == id));
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!("Proxy password")))
            .child(row)
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if missing { color::WARN } else { color::TEXT_TERTIARY }))
                    .child(if missing {
                        if self.is_key_passphrase(self.proxy_credential.as_deref()) {
                            tr!("The proxy names the passphrase of a key, which is not a login. Pick another.")
                        } else {
                            tr!("This proxy credential no longer exists. Pick another.")
                        }
                    } else {
                        tr!("Sent only to the proxy, never to an SSH server, and not encrypted. The credential's host list must include the proxy host; its login is used when Proxy user is empty.")
                    }),
            )
    }

    /// A small toggle chip (serial line settings, ports, presets).
    fn chip(
        id: SharedString,
        label: String,
        on: bool,
        _cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .h(px(24.0))
            .px_2()
            .flex()
            .items_center()
            .flex_none()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .bg(c(if on { color::SELECTED } else { color::HOVER }))
            .hover(|s| s.bg(c(color::HOVER)))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
            .child(label)
    }

    /// Chips without a label (for a settings-page row), one per value, setting a field when picked. One Tab stop.
    fn chip_row<T: Copy + PartialEq + 'static>(
        &self,
        group: Group,
        values: &[(T, &'static str)],
        current: T,
        set: fn(&mut Self, T),
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let items = self.value_chips(group, values, current, set, cx);
        self.choices(group, div().flex().flex_wrap().gap_1(), items, cx)
    }

    /// One chip per value; picking it sets the field.
    fn value_chips<T: Copy + PartialEq + 'static>(
        &self,
        group: Group,
        values: &[(T, &'static str)],
        current: T,
        set: fn(&mut Self, T),
        cx: &mut Context<Self>,
    ) -> Vec<(gpui::Stateful<gpui::Div>, bool, Pick)> {
        values
            .iter()
            .enumerate()
            .map(|(i, &(v, text))| {
                (
                    Self::chip(
                        SharedString::from(format!("{}-{i}", group.id())),
                        text.to_string(),
                        v == current,
                        cx,
                    ),
                    v == current,
                    pick(move |this, _, _| {
                        set(this, v);
                        this.error = None;
                        this.confirm = None;
                    }),
                )
            })
            .collect()
    }

    /// A segmented control or chip group as ONE Tab stop (S14.01, the WAI-ARIA radio-group pattern): Tab enters and
    /// leaves it, the arrow keys (and Home / End) pick inside it, a click picks the chip under the pointer. The chips
    /// themselves are not Tab stops, so Tab never walks through a group chip by chip.
    fn choices(
        &self,
        group: Group,
        row: gpui::Div,
        items: Vec<(gpui::Stateful<gpui::Div>, bool, Pick)>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let at = items.iter().position(|(_, on, _)| *on);
        let picks: Rc<[Pick]> = items.iter().map(|(_, _, p)| p.clone()).collect();
        let mut row = self
            .stop(group.into(), row.id(group.id()), cx)
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                let Some(own) = this.stop_handle(group.into(), cx) else {
                    return;
                };
                // Only the group itself: a field inside it (the tunnel search) keeps its own keys.
                if !own.is_focused(window) || k.modifiers.modified() {
                    return;
                }
                let Some(i) = arrow_target(k.key.as_str(), at, picks.len()) else {
                    return;
                };
                picks[i](this, window, cx);
                window.focus(&own, cx);
                cx.notify();
                cx.stop_propagation();
            }));
        for (chip, _, pick) in items {
            row = row.child(chip.on_click(cx.listener(move |this, _, window, cx| {
                pick(this, window, cx);
                if group == Group::Kind {
                    this.focus_first_field(window, cx);
                }
                cx.notify();
            })));
        }
        row
    }

    fn hint_line(text: impl Into<SharedString>) -> gpui::Div {
        div()
            .pl(px(162.0))
            .pt_1()
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_TERTIARY))
            .child(text.into())
    }

    /// A `#RRGGBB` field with a sample of the typed colour, and what is wrong with it.
    /// The session's own background image (APP-123).
    fn picture_rows(&self, cx: &mut Context<Self>) -> gpui::Div {
        use myxterm_sessions::terminal::{PictureFit, PictureStrength};
        let picks = [
            (PicturePick::Settings, tr!("As in Settings")),
            (PicturePick::Nothing, tr!(ctx = "background image", "None")),
            (PicturePick::Own, tr!(ctx = "background image", "Own image")),
        ];
        let choice = self.chip_row(
            Group::Picture,
            &picks,
            self.picture_pick,
            |this, v| this.picture_pick = v,
            cx,
        );
        let rows = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Self::row(
                tr!(ctx = "session editor", "Background image"),
                choice,
                None,
            ))
            .child(Self::hint_line(tr!(
                "Behind this session's text, in every tab and pane. Never for production sessions, on a tinted background or in high contrast."
            )));
        if self.picture_pick != PicturePick::Own {
            return rows;
        }
        let name = std::path::Path::new(&self.picture.file)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| tr!("No file chosen").to_string());
        let pick = Workspace::button(
            "pick-picture",
            "folder",
            tr!(ctx = "session editor", "Choose\u{2026}"),
            false,
        );
        let pick = self
            .stop(Button::PickPicture.into(), pick, cx)
            .h(px(28.0))
            .on_click(cx.listener(|this, _, _, cx| this.choose_picture(cx)));
        let ready = crate::term_picture::own(&self.picture, cx);
        let problem = crate::term_picture::own_problem(&self.picture, cx);
        let fits: Vec<_> = (PictureFit::ALL.into_iter())
            .zip(crate::workspace::picture_fit_labels())
            .collect();
        let strengths: Vec<_> = (PictureStrength::ALL.into_iter())
            .zip(crate::workspace::picture_strength_labels())
            .collect();
        let fit = self.chip_row(
            Group::PictureFit,
            &fits,
            self.picture.fit,
            |this, v| this.picture.fit = v,
            cx,
        );
        let strength = self.chip_row(
            Group::PictureStrength,
            &strengths,
            self.picture.strength,
            |this, v| this.picture.strength = v,
            cx,
        );
        rows.child(Self::row(
            tr!(ctx = "background image", "Image file"),
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().max_w(px(260.0)).truncate().child(name))
                .child(pick),
            None,
        ))
        .children(problem.map(|p| {
            Self::hint_line(crate::term_picture::problem_text(p)).text_color(c(color::ERROR))
        }))
        .child(Self::row(tr!(ctx = "background image", "Size"), fit, None))
        .child(Self::row(
            tr!(ctx = "background image", "Strength"),
            strength,
            None,
        ))
        // As it will look: the picture is already mixed into the scheme's background.
        .children(ready.map(|r| {
            Self::row(
                "",
                gpui::canvas(
                    |_, _, _| (),
                    move |b, (), window, _| crate::term_picture::paint(&r, b, window),
                )
                .w(px(240.0))
                .h(px(135.0)),
                None,
            )
        }))
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn show_picture_for_test(
        &mut self,
        file: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.page = Page::Terminal;
        self.picture_pick = PicturePick::Own;
        self.picture.file = file.display().to_string();
        cx.notify();
    }

    /// As on Windows, with MyXterm's own X server on.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn show_x11_for_picture(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Advanced;
        self.engine = Engine::Builtin;
        self.x11 = true;
        self.no_auto_reconnect = true;
        self.own_x_offered = true;
        self.x11_own = Some(myxterm_sessions::OwnXServer::Limited);
        cx.notify();
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn show_logging_for_picture(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Logging;
        self.record = true;
        self.body_scroll.handle.scroll_to_bottom();
        cx.notify();
    }

    fn choose_picture(&mut self, cx: &mut Context<Self>) {
        let rx = crate::grants::pick(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(tr!(ctx = "file dialog", "Use this image").into()),
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.picture.file = path.display().to_string();
                crate::term_picture::retry(&this.picture, cx);
                this.error = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn colour_row(&self, label: &'static str, f: Field, cx: &Context<Self>) -> gpui::Div {
        let typed = typed_colour(&self.entity(f).map(|i| self.text(i, cx)).unwrap_or_default());
        let bad = typed.as_ref().err().cloned();
        let sample = typed.ok().flatten();
        div()
            .child(Self::row(
                label,
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(120.0)).child(self.input(f)))
                    .children(sample.map(crate::workspace::colour_sample)),
                None,
            ))
            .children(bad.map(|b| Self::hint_line(b).text_color(c(color::ERROR))))
    }

    /// The Logging page (TERM-014): PuTTY's Session › Logging and SecureCRT's Log File page, per session. Every
    /// control has an "App setting" state; the preview is the real file name the next connection would get.
    fn logging_page(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let app = &self.app_log;
        let app_fmt_raw = app.format == crate::app_settings::LogFormat::Raw;
        let raw = match self.log_format {
            Some(f) => f == LogFormat::Raw,
            None => app_fmt_raw,
        };
        let mode = self.chip_row(
            Group::LogMode,
            &[
                (
                    LogMode::Follow,
                    if app.enabled {
                        tr!("App setting (on)")
                    } else {
                        tr!("App setting (off)")
                    },
                ),
                (LogMode::Always, tr!("Always")),
                (LogMode::Never, tr!(ctx = "session editor", "Never")),
            ],
            self.log_mode,
            |t, v| t.log_mode = v,
            cx,
        );
        let if_exists = self.chip_row(
            Group::LogExists,
            &[
                (
                    None,
                    match app.if_exists {
                        LogIfExists::New => tr!("App setting (new file)"),
                        LogIfExists::Append => tr!("App setting (append)"),
                    },
                ),
                (Some(LogIfExists::New), tr!("New file with a number")),
                (
                    Some(LogIfExists::Append),
                    tr!(ctx = "session editor", "Append"),
                ),
            ],
            self.log_if_exists,
            |t, v| t.log_if_exists = v,
            cx,
        );
        let format = self.chip_row(
            Group::LogFormat,
            &[
                (
                    None,
                    if app_fmt_raw {
                        tr!("App setting (raw)")
                    } else {
                        tr!("App setting (plain)")
                    },
                ),
                (Some(LogFormat::Plain), tr!("Plain text (printable output)")),
                (Some(LogFormat::Raw), tr!("Raw bytes (everything received)")),
            ],
            self.log_format,
            |t, v| t.log_format = v,
            cx,
        );
        let stamps = self.chip_row(
            Group::LogStamps,
            &[
                (None, tr!("App setting")),
                (Some(LogStamps::Off), tr!(ctx = "session editor", "None")),
                (Some(LogStamps::Local), tr!("Local time")),
                (Some(LogStamps::Utc), "UTC"),
            ],
            self.log_stamps,
            |t, v| t.log_stamps = v,
            cx,
        );
        let template_text = self.text(&self.log_template, cx);
        let putty = myxterm_sessionlog::has_putty_codes(&template_text);
        let (preview, preview_bad) = match self.log_preview(cx) {
            Ok((p, outside)) => {
                let path = p.display();
                let text = match (self.log_if_exists.unwrap_or(app.if_exists), outside) {
                    (LogIfExists::New, false) => {
                        tr!("→ {path} (a number is added if it exists)", path = path)
                    }
                    (LogIfExists::New, true) => tr!(
                        "→ {path} (a number is added if it exists) · outside the app log folder",
                        path = path
                    ),
                    (LogIfExists::Append, false) => {
                        tr!("→ {path} (appended to if it exists)", path = path)
                    }
                    (LogIfExists::Append, true) => tr!(
                        "→ {path} (appended to if it exists) · outside the app log folder",
                        path = path
                    ),
                };
                (text, false)
            }
            Err(e) => (tr!("→ can't log: {e}", e = e), true),
        };
        let local_note = self.no_tap().then_some(tr!(
            "Local shells can't be logged on Windows yet: their output isn't tapped."
        ));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_3()
            .child(Self::row(tr!("Log automatically"), mode, None))
            .child(Self::hint_line(
                tr!("Never only stops the automatic start: Pane › Start or stop logging still works and uses the settings below."),
            ))
            .when_some(local_note, |d, n| d.child(Self::hint_line(n)))
            .child(Self::row(
                tr!(ctx = "session editor", "Folder"),
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.input(Field::LogFolder)))
                    .child(
                        self.stop(Button::PickLogFolder.into(), Workspace::button("pick-log-folder", "folder", tr!(ctx = "session editor", "Choose…"), false), cx)
                            .h(px(28.0))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_log_folder(window, cx)),
                            ),
                    ),
                None,
            ))
            .child(Self::row(
                tr!("File name"),
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.input(Field::LogTemplate)))
                    .when(putty, |d| {
                        d.child(
                            self.stop(Button::LogPutty.into(), Workspace::button("log-putty", "refresh", tr!("Convert PuTTY codes"), false), cx)
                                .h(px(28.0))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let t = myxterm_sessionlog::from_putty(
                                        &this.log_template.read(cx).text(),
                                    );
                                    this.log_template.update(cx, |i, cx| i.set_text(&t, cx));
                                })),
                        )
                    }),
                None,
            ))
            .child(
                div()
                    .pl(px(162.0))
                    .text_size(px(size::UI_SECONDARY))
                    .font_family(theme::MONO_FONT)
                    .text_color(c(if preview_bad {
                        color::WARN
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .child(preview),
            )
            .child(Self::hint_line(tr!(
                "Placeholders: {tokens}. PuTTY: {putty}. Names always end in .log or .txt.",
                tokens = LOG_NAME_TOKENS,
                putty = myxterm_sessionlog::PUTTY_CODES
                    .iter()
                    .map(|(a, b)| format!("{a} = {b}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )))
            .child(Self::row(tr!("If the file exists"), if_exists, None))
            .when(self.log_if_exists.unwrap_or(app.if_exists) == LogIfExists::Append, |d| {
                d.child(Self::hint_line(
                    tr!("Appended logs get a header line per connection and are never split by size. Only your own private files are appended to."),
                ))
            })
            .child(Self::row(tr!("Format"), format, None))
            .child(Self::row(
                tr!("Timestamps"),
                if raw {
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!("Raw logs have no timestamps: they keep the bytes exactly as received."))
                        .into_any_element()
                } else {
                    stamps.into_any_element()
                },
                None,
            ))
            .child(Self::hint_line(
                tr!("Only received output is logged, never what you type, so passwords never reach a log. Writes are flushed continuously. Applies to the next connection."),
            ))
            .when(!self.no_tap(), |d| {
                d.child(
                    div().pt_2().child(self.checkbox(
                        Check::Record,
                        self.record,
                        tr!("Record every connection"),
                        None,
                        |t| t.record = !t.record,
                        cx,
                    )),
                )
                .child(Self::hint_line(tr!(
                    "Each connection becomes a recording that can be played: what the programs show, never your keys. A password that a program shows on the screen is in it. The tab says REC all the time. Applies to the next connection; the command box has Recordings."
                )))
            })
            .into_any_element()
    }

    /// A labelled group of chips, one per value, that sets a field when picked. One Tab stop.
    fn chip_group<T: Copy + PartialEq + 'static>(
        &self,
        group: Group,
        label: &'static str,
        values: &[(T, &'static str)],
        current: T,
        set: fn(&mut Self, T),
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let items = self.value_chips(group, values, current, set, cx);
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(label))
            .child(self.choices(group, div().flex().gap_1(), items, cx))
    }

    fn serial_basic(&self, cx: &mut Context<Self>) -> gpui::Div {
        let current = self.text(&self.serial_port, cx);
        let mut found = Vec::new();
        let status: Option<(String, u32)> = match &self.ports {
            None => Some((
                tr!("Looking for serial ports…").into(),
                color::TEXT_TERTIARY,
            )),
            Some(Err(e)) => Some((tr!("Couldn't list ports: {e}", e = e), color::WARN)),
            Some(Ok(ports)) if ports.is_empty() => Some((
                tr!("No serial ports found. Plug in the console cable, then Refresh.").into(),
                color::TEXT_TERTIARY,
            )),
            Some(Ok(ports)) => {
                for (i, p) in ports.iter().take(16).enumerate() {
                    let path = p.path.clone();
                    let short = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_string();
                    let on = current.trim() == path;
                    found.push((
                        Self::chip(
                            SharedString::from(format!("port-{i}")),
                            format!("{short} · {}", p.friendly()),
                            on,
                            cx,
                        ),
                        on,
                        pick(move |this, _, cx| {
                            this.serial_port.update(cx, |t, cx| t.set_text(&path, cx));
                            this.error = None;
                        }),
                    ));
                }
                None
            }
        };
        let found = (!found.is_empty()).then(|| {
            self.choices(
                Group::SerialPorts,
                div().flex().flex_wrap().gap_1(),
                found,
                cx,
            )
        });
        let custom = !self.text(&self.baud, cx).trim().is_empty();
        let mut bauds = Vec::new();
        for b in myxterm_serial::BAUD_PRESETS {
            let on = !custom && self.base.serial.baud == b;
            bauds.push((
                Self::chip(
                    SharedString::from(format!("baud-{b}")),
                    b.to_string(),
                    on,
                    cx,
                ),
                on,
                pick(move |this, _, cx| {
                    this.base.serial.baud = b;
                    this.baud.update(cx, |t, cx| t.set_text("", cx));
                    this.error = None;
                }),
            ));
        }
        // The presets are one stop; the custom speed field after them is the next.
        let bauds = div()
            .flex()
            .gap_1()
            .items_center()
            .child(self.choices(Group::Baud, div().flex().gap_1().items_center(), bauds, cx))
            .child(div().w(px(84.0)).child(self.input(Field::Baud)));
        // SER-101: what else can be typed there, and that the speed means nothing then.
        let machine = if myxterm_serial::is_virtual(&current) {
            tr!("This is the serial port of a virtual machine: speed, bits and flow control don't matter.")
                .to_owned()
        } else if cfg!(windows) {
            tr!(
                "For a virtual machine type the name of its pipe, for example {example}",
                example = r"\\.\pipe\vm1"
            )
        } else {
            tr!(
                "For a virtual machine type the path of its socket or terminal, for example {example}",
                example = "/run/vm1.sock"
            )
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .items_end()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.field(tr!("Serial port *"), Field::SerialPort)),
                    )
                    .child(
                        self.stop(
                            Button::PortsRefresh.into(),
                            Workspace::button("ports-refresh", "refresh", tr!("Refresh"), false),
                            cx,
                        )
                        .h(px(28.0))
                        .on_click(cx.listener(|this, _, _, cx| this.scan_ports(cx))),
                    ),
            )
            .children(found)
            .children(status.map(|(t, col)| {
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(col))
                    .child(t)
            }))
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(machine),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(Self::label(tr!("Speed (baud)")))
                    .child(bauds),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_5()
                    .gap_y_2()
                    .child(self.chip_group(
                        Group::DataBits,
                        tr!("Data bits"),
                        &[(5u8, "5"), (6, "6"), (7, "7"), (8, "8")],
                        self.data_bits,
                        |t, v| t.data_bits = v,
                        cx,
                    ))
                    .child(self.chip_group(
                        Group::Parity,
                        tr!("Parity"),
                        &[
                            (Parity::None, tr!(ctx = "session editor", "None")),
                            (Parity::Odd, tr!("Odd")),
                            (Parity::Even, tr!("Even")),
                        ],
                        self.parity,
                        |t, v| t.parity = v,
                        cx,
                    ))
                    .child(self.chip_group(
                        Group::StopBits,
                        tr!("Stop bits"),
                        &[(1u8, "1"), (2, "2")],
                        self.stop_bits,
                        |t, v| t.stop_bits = v,
                        cx,
                    ))
                    .child(self.chip_group(
                        Group::Flow,
                        tr!("Flow control"),
                        &[
                            (Flow::None, tr!(ctx = "session editor", "None")),
                            (Flow::RtsCts, "RTS/CTS"),
                            (Flow::XonXoff, "XON/XOFF"),
                        ],
                        self.flow,
                        |t, v| t.flow = v,
                        cx,
                    )),
            )
    }

    /// Whether SSH session `h` can't carry this session: shown with the reason, never picked.
    fn via_refused(&self, h: &TunnelHost) -> bool {
        match self.kind {
            Kind::Vnc | Kind::Rdp if self.desktop_in_tab() => h.proxied && Self::by_system(h),
            Kind::Vnc => h.proxied,
            Kind::Telnet | Kind::Rlogin => h.proxied || Self::telnet_jump_refused(h),
            Kind::Ssh
            | Kind::Mosh
            | Kind::Serial
            | Kind::Local
            | Kind::Rdp
            | Kind::Web
            | Kind::Ftp
            | Kind::S3 => false,
        }
    }

    /// An RDP or VNC session that may open in a MyXterm tab.
    fn desktop_in_tab(&self) -> bool {
        self.vnc_security_shown() || self.kind == Kind::Rdp && self.embed != Some(false)
    }

    /// Only the system's ssh carries a desktop through `h` (PROTO-113); else MyXterm's own engine can.
    fn by_system(h: &TunnelHost) -> bool {
        h.system && !crate::edition::STORE
    }

    /// Telnet through a session with a jump host of its own: the same limit as the VNC tab ([`crate::telnet_via`]).
    fn telnet_jump_refused(h: &TunnelHost) -> bool {
        let portable = myxterm_paths::is_portable();
        myxterm_vnc::policy::jump_refused(cfg!(windows), portable, h.jump).is_some()
    }

    /// "Connect": directly, or through a saved SSH session (SESS-111; Telnet: TUN-101).
    fn via_row(&self, cx: &mut Context<Self>) -> gpui::Div {
        let chip = |id: Option<String>, label: String, on: bool, cx: &mut Context<Self>| {
            // A session with a proxy can't carry the tab's tunnel: shown, never picked (review VNC-TUNNEL-R1 M9).
            let refused = id.as_deref().is_some_and(|id| {
                self.tunnel_hosts
                    .iter()
                    .any(|h| h.id == id && self.via_refused(h))
            });
            (
                Self::chip(
                    SharedString::from(format!("via-{}", id.as_deref().unwrap_or("-"))),
                    label,
                    on,
                    cx,
                ),
                on,
                pick(move |this, _, _| {
                    if refused {
                        return;
                    }
                    this.tunnel_via = id.clone();
                    this.error = None;
                    this.confirm = None;
                }),
            )
        };
        let via_label = |h: &TunnelHost| match self.via_mark(h) {
            Some(m) => tr!("via {name} ({mark})", name = h.name, mark = m),
            None => tr!("via {name}", name = h.name),
        };
        let mut items = vec![chip(
            None,
            tr!("Direct").into(),
            self.tunnel_via.is_none(),
            cx,
        )];
        let mut search = None;
        match self
            .tunnel_via
            .as_deref()
            .and_then(|id| self.tunnel_hosts.iter().find(|h| h.id == id))
        {
            Some(h) => {
                items.push(chip(Some(h.id.clone()), via_label(h), true, cx));
            }
            None => {
                // Search instead of one chip per host: scales to thousands of sessions, never preselects. The field
                // comes first (S14.01): type, then Tab to the matches and pick one with the arrow keys.
                let q = self.via_query.read(cx).text();
                search = Some(div().w(px(260.0)).child(self.input(Field::ViaQuery)));
                if !q.trim().is_empty() {
                    let mut ranked: Vec<(i32, &TunnelHost)> = self
                        .tunnel_hosts
                        .iter()
                        .filter_map(|h| crate::palette::fuzzy_score(&q, &h.name).map(|s| (s, h)))
                        .collect();
                    ranked.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
                    for (_, h) in ranked.into_iter().take(5) {
                        items.push(chip(Some(h.id.clone()), via_label(h), false, cx));
                    }
                }
            }
        }
        let vias = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .children(search)
            .child(self.choices(
                Group::Via,
                div().flex().flex_wrap().items_center().gap_1(),
                items,
                cx,
            ));
        let missing = self
            .tunnel_via
            .as_ref()
            .is_some_and(|id| !self.tunnel_hosts.iter().any(|h| h.id == *id));
        let via_hint = if missing {
            tr!("This session's tunnel host no longer exists. Pick another or Direct.")
        } else if self.tunnel_hosts.is_empty() {
            tr!("Save an SSH session first to tunnel through it.")
        } else if self.desktop_in_tab() {
            tr!(
                "The tab signs in to that SSH session by itself, with its password, key or one-time code, and opens no port on this computer. The system app uses a local forward instead, with keys or the agent only."
            )
        } else if matches!(self.kind, Kind::Telnet | Kind::Rlogin) {
            // These sessions run `ssh -W` themselves (review VNC-TUNNEL-R1 §6.4).
            tr!(
                "The tunnel signs in with SSH keys or the agent and needs that session's host key to be saved already (open it once)."
            )
        } else {
            tr!(
                "Through SSH: a local forward to this host's port, then the client connects to 127.0.0.1. Keys or agent only."
            )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!("Connect")))
            .child(vias)
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if missing {
                        color::WARN
                    } else {
                        color::TEXT_TERTIARY
                    }))
                    .child(via_hint),
            )
    }

    /// RDP / VNC basic settings: host, user (RDP), port, display options and the optional SSH tunnel (SESS-111).
    fn desktop_basic(&self, cx: &mut Context<Self>) -> gpui::Div {
        let rdp = self.kind == Kind::Rdp;
        let mut fields = div().flex().gap_3().child(
            div()
                .flex_1()
                .min_w_0()
                .child(self.field(tr!("Remote host *"), Field::Host)),
        );
        if rdp {
            fields = fields.child(
                div()
                    .w(px(180.0))
                    .flex_none()
                    .child(self.field(tr!(ctx = "session editor", "Username"), Field::User)),
            );
        }
        fields = fields.child(div().w(px(76.0)).flex_none().child(self.field(
            tr!(ctx = "session editor", "Port"),
            if rdp { Field::RdpPort } else { Field::VncPort },
        )));

        let host_note = self.vnc_host_note(cx);

        let mut checks = div().flex().flex_wrap().gap_x_6();
        if rdp {
            checks = checks
                .child(self.checkbox(
                    Check::Fullscreen,
                    self.fullscreen,
                    tr!("Full screen"),
                    None,
                    |t| t.fullscreen = !t.fullscreen,
                    cx,
                ))
                .child(self.checkbox(
                    Check::Tofu,
                    self.cert_tofu,
                    tr!("FreeRDP: trust the certificate on first use"),
                    Some(tr!("only the first certificate is trusted")),
                    |t| t.cert_tofu = !t.cert_tofu,
                    cx,
                ));
        }
        // PROTO-003/004: where this session opens. "As in Settings" follows Settings > RDP client or VNC client.
        let open_in = {
            let chip = |key: &'static str,
                        label: &'static str,
                        value: Option<bool>,
                        cx: &mut Context<Self>| {
                let on = self.embed == value;
                (
                    Self::chip(SharedString::from(key), label.to_string(), on, cx),
                    on,
                    pick(move |this, _, _| this.embed = value),
                )
            };
            let items = vec![
                chip("embed-auto", tr!("As in Settings"), None, cx),
                chip("embed-tab", tr!("MyXterm tab (built-in)"), Some(true), cx),
                chip(
                    "embed-system",
                    tr!(ctx = "session editor", "System app"),
                    Some(false),
                    cx,
                ),
            ];
            let open = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(Self::label(tr!("Open in")))
                .child(self.choices(Group::OpenIn, div().flex().flex_wrap().gap_1(), items, cx));
            if rdp {
                open.child(self.checkbox(
                    Check::RequireNla,
                    self.require_nla,
                    myxterm_rdp::REQUIRE_NLA_SETTING,
                    Some(tr!("servers without NLA (xrdp, for example) are refused; off, MyXterm asks once per host before TLS without NLA")),
                    |t| t.require_nla = !t.require_nla,
                    cx,
                ))
                .child(self.checkbox(
                    Check::LegacyGraphics,
                    self.legacy_graphics,
                    myxterm_rdp::LEGACY_GRAPHICS_SETTING,
                    Some(tr!("uses less memory and CPU in the RDP engine but more network traffic (on xrdp: 4-6x less memory, a third less CPU, 1.5x the bytes for scrolling text); GNOME Remote Desktop has no other graphics and refuses the connection")),
                    |t| t.legacy_graphics = !t.legacy_graphics,
                    cx,
                ))
                .child(self.checkbox(
                    Check::Sound,
                    self.play_sound,
                    tr!("Play sound from the remote computer"),
                    Some(tr!("in a MyXterm tab, from the next connection, also while another tab is in front; the tab has a Mute button. Your microphone is never used")),
                    |t| t.play_sound = !t.play_sound,
                    cx,
                ))
                .child(self.monitor_choices(cx))
                .child(self.sharp_choices(cx))
                .child(self.keyboard_choices(cx))
                .child(self.keep_alive_choices(cx))
                .when(myxterm_rdp_folders::SUPPORTED, |d| {
                    d.child(self.shared_folders(cx))
                })
            } else {
                self.vnc_security(open, cx)
            }
        };
        let vnc_engine = myxterm_vnc::engine_path().is_some();
        let client = match (crate::remote_desktop::Os::current(), rdp) {
            (crate::remote_desktop::Os::Mac, true) => {
                tr!(
                    "Opens in a MyXterm tab unless \u{201c}Open in\u{201d} or Settings > RDP client says the system app: Microsoft's Windows App (or FreeRDP from Homebrew), which asks for the password itself. With no such app installed, the tab opens."
                )
            }
            (crate::remote_desktop::Os::Mac, false) if vnc_engine => {
                tr!(
                    "Opens in a MyXterm tab unless \u{201c}Open in\u{201d} or Settings > VNC client says the system app: Screen Sharing, which asks for the password itself."
                )
            }
            (crate::remote_desktop::Os::Mac, false) => {
                tr!(
                    "Opens in Screen Sharing unless \u{201c}Open in\u{201d} or Settings > VNC client says the MyXterm tab. Screen Sharing asks for the password; MyXterm never stores or passes one."
                )
            }
            (crate::remote_desktop::Os::Windows, true) => {
                tr!(
                    "Opens in a MyXterm tab unless \u{201c}Open in\u{201d} or Settings > RDP client says the system app: Remote Desktop Connection (mstsc), which asks for the password itself."
                )
            }
            (crate::remote_desktop::Os::Windows, false) if vnc_engine => {
                tr!(
                    "Opens in a MyXterm tab unless \u{201c}Open in\u{201d} or Settings > VNC client says the system app: TigerVNC, RealVNC, TightVNC, UltraVNC or TurboVNC if installed, which asks for the password itself."
                )
            }
            (crate::remote_desktop::Os::Windows, false) => {
                tr!(
                    "Opens in TigerVNC, RealVNC, TightVNC, UltraVNC or TurboVNC if installed, unless \u{201c}Open in\u{201d} or Settings > VNC client says the MyXterm tab. The viewer asks for the password."
                )
            }
            (crate::remote_desktop::Os::Linux, true) => {
                tr!(
                    "Opens in a MyXterm tab unless \u{201c}Open in\u{201d} or Settings > RDP client says the system app: Remmina or FreeRDP, which asks for the password itself. With neither installed, the tab opens."
                )
            }
            (crate::remote_desktop::Os::Linux, false) if vnc_engine => {
                tr!(
                    "Opens in a MyXterm tab unless \u{201c}Open in\u{201d} or Settings > VNC client says the system app: vncviewer (TigerVNC) or Remmina if installed, which asks for the password itself."
                )
            }
            (crate::remote_desktop::Os::Linux, false) => {
                tr!(
                    "Opens in vncviewer (TigerVNC) or Remmina if installed, unless \u{201c}Open in\u{201d} or Settings > VNC client says the MyXterm tab. The viewer asks for the password."
                )
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(fields)
            .when_some(host_note, |d, n| {
                d.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(n),
                )
            })
            .child(self.via_row(cx))
            .when(rdp, |d| d.child(self.gateway_group(cx)).child(checks))
            .child(open_in)
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(client),
            )
            // VAULT_R1 §5: no embedded VNC yet, and the system viewer takes a password only through its URL or
            // command line (visible to other processes), so no "Remember this password" is offered for VNC.
            // The remember-password note is about the system viewer: hidden when the tab opens the session.
            .when(!rdp && !self.vnc_opens_in_tab(), |d| {
                d.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(vnc_remember_note()),
                )
            })
    }

    /// Whether this VNC session, as edited, opens in the MyXterm tab (Settings and the engine allow it, and Open in
    /// doesn't say the system app; tunnelled sessions open in the tab too).
    /// Web sessions (PROTO-008): the address, its check shown under it as it is typed, and the login name. The error is inline (review M7: refused, never repaired); a query string gets the plain-text note.
    /// The FTP form (PROTO-006): where, how (FTPS unless the user picks plain FTP), who, and the first folder.
    fn ftp_basic(&self, cx: &mut Context<Self>) -> gpui::Div {
        use myxterm_sessions::ftp::FtpMode;
        let plain = self.ftp_mode == FtpMode::Plain;
        let mode = self.chip_row(
            Group::FtpMode,
            &[
                (FtpMode::ExplicitTls, tr!("FTPS (encrypted)")),
                (FtpMode::Plain, tr!(safety, "FTP (unencrypted)")),
            ],
            self.ftp_mode,
            |t, v| {
                t.ftp_mode = v;
                t.confirm = None;
            },
            cx,
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.field(tr!("Remote host *"), Field::Host)),
                    )
                    .when(!self.ftp_anonymous, |d| {
                        d.child(
                            div().w(px(180.0)).flex_none().child(
                                self.field(tr!(ctx = "session editor", "Username"), Field::User),
                            ),
                        )
                    })
                    .child(
                        div()
                            .w(px(76.0))
                            .flex_none()
                            .child(self.field(tr!(ctx = "session editor", "Port"), Field::FtpPort)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_3()
                    .child(mode)
                    .child(self.checkbox(
                        Check::Anonymous,
                        self.ftp_anonymous,
                        tr!("Anonymous (no account)"),
                        None,
                        |t| {
                            t.ftp_anonymous = !t.ftp_anonymous;
                            t.confirm = None;
                        },
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_1()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if plain { color::WARN } else { color::TEXT_TERTIARY }))
                    .when(plain, |d| {
                        d.child(div().flex_none().pt(px(2.0)).child(icon("lock", 12.0, color::WARN)))
                    })
                    .child(div().flex_1().min_w_0().child(if plain {
                        tr!(
                            safety,
                            "FTP is unencrypted: the password and every file cross the network in clear text. Use FTPS or SFTP where the server supports it."
                        )
                    } else {
                        tr!(
                            "Explicit TLS on the usual FTP port. If the server doesn't offer it, MyXterm stops: it never goes on without encryption."
                        )
                    })),
            )
            .child(self.field(tr!("Start folder"), Field::FtpFolder))
    }

    /// The S3 form (PROTO-007): whose service, where, how, and which bucket. What is wrong is said under its control
    /// once Save was refused, and goes when it is put right.
    /// The access key ID of the chosen credential, when it isn't the one in the field: the credential's wins.
    fn key_of_credential(&self, cx: &App) -> Option<String> {
        let name = crate::vault_io::cached(self.credential.as_deref()?)?.username?;
        (name != self.text(&self.user, cx).trim()).then_some(name)
    }

    /// The user picked a credential for an S3 session: its access key ID is read (off the UI thread), for the note
    /// under the field.
    fn read_key_name(&self, cx: &mut Context<Self>) {
        let Some(id) = (self.credential.clone())
            .filter(|id| self.kind == Kind::S3 && !crate::vault_io::is_cached(id))
        else {
            return;
        };
        let read = crate::vault_io::spawn(move || crate::vault_io::read_details_blocking(&[id]));
        cx.spawn(async move |this, cx| {
            // Without it there is no note; connecting says why it can't be read.
            let _ = read.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn s3_basic(&self, cx: &mut Context<Self>) -> gpui::Div {
        let aws = self.s3.service == S3Service::Aws;
        let plain = !aws && self.s3.security == S3Security::Plain;
        let wrong = self.error.as_ref().and_then(|_| self.s3_parts(cx).err());
        let why = |at: Stop| {
            let (_, text) = wrong.as_ref().filter(|(stop, _)| *stop == at)?;
            Some(
                div()
                    .id("s3-field-error")
                    .debug_selector(|| "s3-field-error".into())
                    .role(gpui::Role::Alert)
                    .aria_label(text.clone())
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::ERROR))
                    .child(text.clone()),
            )
        };
        let field = |label: &'static str, f: Field| self.field(label, f).children(why(f.into()));
        let line = |text: &'static str, warn: bool| {
            div()
                .flex()
                .items_start()
                .gap_1()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(if warn {
                    color::WARN
                } else {
                    color::TEXT_TERTIARY
                }))
                .when(warn, |d| {
                    let sign = icon("warning", 12.0, color::WARN);
                    d.child(div().flex_none().pt(px(2.0)).child(sign))
                })
                .child(div().flex_1().min_w_0().child(text))
        };
        let row = || div().flex().gap_3();
        let half = || div().flex_1().min_w_0();
        let mut form = div().flex().flex_col().gap_2().child(self.chip_row(
            Group::S3Service,
            &[
                (S3Service::Custom, tr!("S3-compatible server")),
                (S3Service::Aws, tr!("Amazon S3 (not verified)")),
            ],
            self.s3.service,
            |t, v| t.s3.service = v,
            cx,
        ));
        if aws {
            form = form.child(line(
                tr!(
                    "MyXterm hasn't been tested against Amazon S3 yet, only against servers that speak its protocol. Try it on a bucket you can afford to lose first."
                ),
                true,
            ));
        } else {
            let port = field(tr!(ctx = "session editor", "Port"), Field::S3Port);
            form = form
                .child(
                    row()
                        .child(half().child(field(tr!("Server *"), Field::Host)))
                        .child(div().w(px(120.0)).flex_none().child(port)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(self.chip_row(
                            Group::S3Security,
                            &[
                                (S3Security::Https, tr!("HTTPS (encrypted)")),
                                (S3Security::Plain, tr!(safety, "http (unencrypted)")),
                            ],
                            self.s3.security,
                            |t, v| t.s3.security = v,
                            cx,
                        ))
                        .child(self.chip_row(
                            Group::S3Addressing,
                            &[
                                (S3Addressing::Path, tr!("Bucket in the path")),
                                (S3Addressing::VirtualHost, tr!("Bucket in the host name")),
                            ],
                            self.s3.addressing,
                            |t, v| t.s3.addressing = v,
                            cx,
                        )),
                )
                .children(why(Group::S3Addressing.into()))
                .child(line(
                    if plain {
                        tr!(
                            safety,
                            "http is unencrypted: every file, its name, the access key ID and a session token cross the network in clear text. The secret key itself is never sent."
                        )
                    } else if self.s3.addressing == S3Addressing::VirtualHost {
                        tr!(
                            "Most servers take the bucket in the path. In the host name, the server needs a certificate this computer trusts already."
                        )
                    } else {
                        tr!(
                            "The certificate is checked before the key is used. One this computer doesn't know is shown to you first."
                        )
                    },
                    plain,
                ));
        }
        let region = if aws { tr!("Region *") } else { tr!("Region") };
        form.child(
            row()
                .child(half().child(field(region, Field::S3Region)))
                .child(half().child(self.field(tr!("Access key ID"), Field::User))),
        )
        .children(self.key_of_credential(cx).map(|name| {
            div()
                .debug_selector(|| "s3-other-key".into())
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::WARN))
                .child(tr!(
                    "The saved credential below signs in as {name}, and that is the key used.",
                    name = crate::file_list::display_name(&name)
                ))
        }))
        .child(
            row()
                .child(half().child(field(tr!("Bucket"), Field::S3Bucket)))
                .child(half().child(field(tr!("Start folder in the bucket"), Field::S3Folder))),
        )
    }

    fn web_basic(&self, cx: &mut Context<Self>) -> gpui::Div {
        use myxterm_sessions::web::parse_url;
        let typed = self.text(&self.url, cx);
        let (line, tone) = if typed.is_empty() {
            (
                tr!(
                    "http:// or https:// only. The host shown in the tree is the one the tab opens."
                )
                .to_string(),
                color::TEXT_TERTIARY,
            )
        } else {
            match parse_url(&typed) {
                Ok(u) => {
                    let mut t = tr!(
                        "Opens {url} · {scheme} {host}",
                        url = u.shown,
                        scheme = u.scheme_label(),
                        host = u.host_label()
                    );
                    if u.has_query {
                        t.push(' ');
                        t.push_str(tr!(
                            "The address has a query string: it is stored in plain text in sessions.toml, so keep tokens and passwords out of it."
                        ));
                    }
                    let tone = if u.has_query || !u.https {
                        color::WARN
                    } else {
                        color::TEXT_TERTIARY
                    };
                    if !u.https {
                        t.push(' ');
                        t.push_str(&tr!(
                            "{host} uses HTTP: the login travels unencrypted.",
                            host = u.host_label()
                        ));
                    }
                    (t, tone)
                }
                Err(why) => (crate::web_session::url_error_text(&why), color::ERROR),
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(self.field(tr!("Address *"), Field::Url))
                    .child(
                        div()
                            .id("web-url-check")
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(tone))
                            .child(line),
                    ),
            )
            .child(
                div()
                    .w(px(260.0))
                    .child(self.field(tr!(ctx = "session editor", "Username"), Field::User)),
            )
    }

    fn vnc_opens_in_tab(&self) -> bool {
        self.embed != Some(false) && self.vnc_tab_possible
    }

    /// Whether this session's desktop gets the display's own pixels and scale (issue #354): the app setting, or its own
    /// answer, for the one old server whose text comes out too small. Applies from the next connection.
    fn sharp_choices(&self, cx: &mut Context<Self>) -> gpui::Div {
        let items = [
            ("sharp-default", tr!("As in Settings"), None),
            (
                "sharp-always",
                tr!(ctx = "sharp rdp picture", "Always"),
                Some(true),
            ),
            (
                "sharp-never",
                tr!(ctx = "sharp rdp picture", "Never"),
                Some(false),
            ),
        ]
        .into_iter()
        .map(|(id, label, value)| {
            let on = self.sharp_picture == value;
            (
                Self::chip(id.into(), label.to_string(), on, cx),
                on,
                pick(move |this, _, _| this.sharp_picture = value),
            )
        })
        .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!("Sharp picture on scaled displays")))
            .child(self.choices(
                Group::Sharp,
                div().flex().flex_wrap().gap_1(),
                items,
                cx,
            ))
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!(
                        "Choose Never if text on this computer is too small. Used from the next connection. MyXterm tab only."
                    )),
            )
    }

    /// RDP keep-alive (issue #288): off, or one of a few intervals just under the usual idle locks (5, 10, 15
    /// and 30 minutes). Applies to the MyXterm tab only; the system app has its own settings.
    fn keep_alive_choices(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut items = vec![{
            let on = self.keep_alive.is_none();
            (
                Self::chip(
                    "keep-alive-off".into(),
                    tr!(ctx = "session editor", "Off").to_string(),
                    on,
                    cx,
                ),
                on,
                pick(|this, _, _| this.keep_alive = None),
            )
        }];
        for m in myxterm_sessions::KEEP_ALIVE_MINS {
            let on = self.keep_alive == Some(m);
            items.push((
                Self::chip(
                    format!("keep-alive-{m}").into(),
                    tr!("{m} min", m = m),
                    on,
                    cx,
                ),
                on,
                pick(move |this, _, _| this.keep_alive = Some(m)),
            ));
        }
        let note = if self.editor_prod() && self.keep_alive.is_some() {
            (
                color::WARN,
                tr!(
                    safety,
                    "PROD: the remote stays signed in while you are away. Lock your own computer when you leave it."
                ),
            )
        } else {
            (
                color::TEXT_TERTIARY,
                tr!(
                    "While the tab is idle, moves the remote pointer one pixel and back at this interval so the remote doesn't lock or sign you out. No keys are sent. MyXterm tab only."
                ),
            )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!("Keep alive")))
            .child(self.choices(
                Group::KeepAlive,
                div().flex().flex_wrap().gap_1(),
                items,
                cx,
            ))
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(note.0))
                    .child(note.1),
            )
    }

    /// VNC in a tab: Require TLS (ticked and locked when PROD or a record decides it) and "Forget TLS record…".
    fn vnc_security(&self, mut col: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        // A PROD session sent to the system app is a stated decision: MyXterm can't check its encryption there
        // (VNC-DEFAULT B1).
        if self.editor_prod() && (self.embed == Some(false) || !self.vnc_tab_possible) {
            col = col.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::WARN))
                    .child(prod_system_vnc_note()),
            );
        }
        if self.embed == Some(true) && !self.vnc_tab_possible {
            col = col.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::WARN))
                    .child(if myxterm_vnc::engine_path().is_some() {
                        tr!("Opens in the system VNC app until Settings > Remote desktop > VNC client is set to Built-in.")
                    } else {
                        tr!("Opens in the system VNC app: the built-in VNC tab is not included in this build.")
                    }),
            );
        } else if self.embed != Some(false) && !self.vnc_tab_possible && self.tunnel_via.is_none() {
            col = col.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!("Require TLS applies in the MyXterm tab only; the system VNC app decides its own encryption.")),
            );
        }
        if self.vnc_security_shown() {
            let lock = self.require_tls_lock(cx);
            col = col.child(self.checkbox(
                Check::RequireTls,
                self.require_tls || lock.is_some(),
                tr!("Require TLS (VeNCrypt with a certificate)"),
                lock.or(Some(tr!("servers without TLS are refused; off, MyXterm asks once per host and port before a connection without encryption"))),
                move |t| {
                    if lock.is_none() {
                        t.require_tls = !t.require_tls;
                    }
                },
                cx,
            ));
        }
        let k = self.vnc_known(cx);
        if k.unreadable {
            col = col.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::WARN))
                    .child(tr!("MyXterm can't read its VNC TLS record or trusted certificates, so the tab won't connect until the file is repaired or removed.")),
            );
        }
        if self.tls_forget_shown(cx) {
            col = col.child(
                self.stop(
                    Button::TlsForget.into(),
                    Workspace::button(
                        "tls-forget",
                        "close",
                        if self.tls_forget_armed {
                            tr!("Forget it? Click again")
                        } else {
                            tr!("Forget TLS record\u{2026}")
                        },
                        false,
                    ),
                    cx,
                )
                .h(px(26.0))
                .when(self.tls_forget_armed, |d| d.text_color(c(color::ERROR)))
                .on_click(cx.listener(|this, _, _, cx| this.forget_tls(cx))),
            );
            if self.tls_forget_armed {
                col = col.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .child(tr!("MyXterm will forget that this host and port used TLS and its trusted certificate: a server that now offers no TLS is no longer stopped as a downgrade. Only do this if the server was really reconfigured.")),
                );
            }
        }
        if let Some((t, err)) = &self.tls_note {
            col = col.child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if *err {
                        color::ERROR
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .child(t.clone()),
            );
        }
        col.when(self.vnc_security_shown(), |d| d.child(self.vnc_choices(cx)))
    }

    /// Local shell picker (TERM-111, issue #456): a list of the platform default, every detected shell, WSL
    /// distributions on Windows, and "Another shell…" with a field for its path.
    fn shell_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let detected = |same: &dyn Fn(&crate::shells::Profile) -> bool| {
            self.shells.iter().flatten().find(|p| same(p))
        };
        let missing_distro = self.wsl_distro.as_deref().filter(|d| {
            self.shells.is_some() && detected(&|p| p.wsl_distro.as_deref() == Some(*d)).is_none()
        });
        let unix = self.shell.as_deref() == Some(myxterm_unix_shell::SAVED_AS)
            && !self.shell_other
            && self.wsl_distro.is_none();
        let no_unix = unix
            && self.shells.is_some()
            && detected(&|p| p.path == myxterm_unix_shell::SAVED_AS).is_none();
        let label: SharedString = if self.shell_other {
            tr!(ctx = "shell list", "Another shell").into()
        } else if let Some(d) = missing_distro {
            tr!("WSL \u{b7} {distro} (not found)", distro = d).into()
        } else if let Some(d) = &self.wsl_distro {
            format!("WSL \u{b7} {d}").into() // l10n: not-ui the name of a WSL distribution
        } else if let Some(s) = &self.shell {
            detected(&|p| p.wsl_distro.is_none() && p.path == *s)
                .map_or_else(|| crate::shells::display_name(s), |p| p.name.clone())
                .into()
        } else {
            Self::default_shell_label().into()
        };
        let gone = missing_distro.is_some() || no_unix || (self.shell_other && self.shell_gone);
        let hint = if gone {
            tr!("The saved shell isn't on this machine; the default shell opens instead.")
        } else if self.shell_other {
            tr!(
                "The full path of the program. If it isn't there when the session opens, the default shell opens and MyXterm says so."
            )
        } else if unix {
            tr!(
                "Beta. bash's language with ls, grep, sed, awk, find and more than 80 other commands, part of MyXterm. It works with your Windows files; nothing is installed."
            )
        } else if cfg!(windows) {
            tr!(
                "WSL distributions open with wsl.exe -d <name>; their start directory is ~ or an absolute Linux path."
            )
        } else {
            tr!("Shells from /etc/shells and PATH; they start as login shells.")
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!("Shell")))
            .child(self.drop_down(
                Button::Shell,
                "se-shell",
                None,
                label,
                self.shell_menu.as_ref(),
                Self::toggle_shell_menu,
                cx,
            ))
            .when(self.shell_other, |d| d.child(self.input(Field::ShellPath)))
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if gone {
                        color::WARN
                    } else {
                        color::TEXT_TERTIARY
                    }))
                    .child(hint),
            )
    }

    fn default_shell_label() -> String {
        tr!(
            "Default \u{b7} {shell}",
            shell = crate::platform::local_shell().2
        )
    }

    /// The rows of the shell list. Ids: "" the default, a path, `wsl:<name>`, `other` (a path is always absolute, so
    /// none of them can be mistaken for another).
    fn shell_items(&self) -> Vec<crate::list_picker::PickItem> {
        let item =
            |id: String, label: String, detail: Option<String>| crate::list_picker::PickItem {
                id: id.into(),
                label: label.into(),
                detail: detail.map(Into::into),
                swatch: None,
                font: None,
                icon: None,
                words: None,
            };
        let mut v = vec![item(String::new(), Self::default_shell_label(), None)];
        for p in self.shells.iter().flatten() {
            v.push(match &p.wsl_distro {
                Some(d) => item(format!("wsl:{d}"), p.name.clone(), None),
                // Twins have their path for a name already.
                None if p.path == myxterm_unix_shell::SAVED_AS => {
                    item(p.path.clone(), p.name.clone(), None)
                }
                None => item(
                    p.path.clone(),
                    p.name.clone(),
                    (p.name != p.path).then(|| p.path.clone()),
                ),
            });
        }
        v.push(item(
            "other".into(),
            tr!(ctx = "shell list", "Another shell\u{2026}").into(),
            None,
        ));
        v
    }

    /// Opens the list of shells under its button, or closes it.
    fn toggle_shell_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shell_menu.is_some() {
            self.close_shell_menu(Button::Shell.into(), window, cx);
            return;
        }
        let items = self.shell_items();
        let current = match (self.shell_other, &self.wsl_distro, &self.shell) {
            (true, ..) => "other".to_owned(),
            (_, Some(d), _) => format!("wsl:{d}"),
            (_, None, s) => s.clone().unwrap_or_default(),
        };
        let looking = self.shells.is_none();
        let menu = cx.new(|cx| {
            let mut m = crate::list_picker::ListPicker::new(
                tr!(ctx = "list name", "Shell"),
                items,
                current.into(),
                true,
                cx,
            );
            if looking {
                m.set_status(Some(tr!("Looking for shells\u{2026}").into()), cx);
            }
            m
        });
        let sub = cx.subscribe_in(
            &menu,
            window,
            |this, _, ev: &crate::list_picker::PickerEvent, window, cx| {
                let mut then = Stop::from(Button::Shell);
                if let crate::list_picker::PickerEvent::Picked(id) = ev {
                    this.pick_shell(id, cx);
                    if this.shell_other {
                        then = Field::ShellPath.into();
                    }
                }
                this.close_shell_menu(then, window, cx);
            },
        );
        window.focus(&menu.read(cx).focus_handle(cx), cx);
        self.shell_menu = Some((menu, sub));
        cx.notify();
    }

    fn pick_shell(&mut self, id: &str, cx: &mut Context<Self>) {
        self.error = None;
        self.confirm = None;
        self.shell_gone = false;
        self.shell_other = id == "other";
        if self.shell_other {
            // The path of the shell chosen before is a good start.
            let own = myxterm_unix_shell::SAVED_AS;
            if let Some(s) = self.shell.clone().filter(|s| s != own) {
                self.shell_path.update(cx, |i, cx| i.set_text(&s, cx));
            }
            self.wsl_distro = None;
            return;
        }
        self.wsl_distro = id.strip_prefix("wsl:").map(str::to_owned);
        self.shell = (!id.is_empty() && self.wsl_distro.is_none()).then(|| id.to_owned());
    }

    /// Closes the list of shells; the keyboard goes to `then`.
    fn close_shell_menu(&mut self, then: Stop, window: &mut Window, cx: &mut Context<Self>) {
        if self.shell_menu.take().is_some() {
            if let Some(h) = self.stop_handle(then, cx) {
                window.focus(&h, cx);
            }
            cx.notify();
        }
    }

    fn preview(&self, cx: &App) -> Option<String> {
        match self.build(cx) {
            Ok(e) if e.kind == Kind::Ssh => connect::checked(&e)
                .ok()
                .map(|t| connect::display_command(&t)),
            Ok(e) if e.kind == Kind::Mosh && self.mosh_built_in() => None,
            Ok(e) if e.kind == Kind::Mosh => connect::mosh_command(
                &e,
                std::path::Path::new("mosh"),
                "ssh",
                None,
                &[("LANG", Some("C.UTF-8"))],
            )
            .ok()
            .map(|c| connect::display_mosh(&c)),
            _ => None,
        }
    }
}

#[cfg(test)]
impl SessionEditor {
    pub(crate) fn save_new_for_test(&mut self, host: &str, cx: &mut Context<Self>) {
        self.host.update(cx, |t, cx| t.set_text(host, cx));
        self.save(false, cx);
    }

    pub(crate) fn choose_icon_for_test(&mut self, icon: myxterm_sessions::icon::OwnIcon) {
        self.icon = Some(icon.id());
    }

    pub(crate) fn folder_for_test(&self, cx: &App) -> String {
        self.text(&self.folder, cx).to_string()
    }
}

impl Render for SessionEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.rendered.get_mut().clear();
        let fit = editor_fit(f32::from(window.viewport_size().width));
        // While a change to a PROD session waits for its second press, all three buttons are one question.
        let cancel = if self.confirm.is_some() {
            tr!(button, ctx = "session editor question", "Cancel")
        } else {
            tr!(ctx = "session editor", "Cancel")
        };
        let title = if self.is_new {
            tr!("New session").to_string()
        } else {
            tr!("Edit session · {name}", name = self.base.name)
        };
        let preview = self.preview(cx);
        let basic = match self.kind {
            Kind::Rdp | Kind::Vnc => self.desktop_basic(cx),
            Kind::Web => self.web_basic(cx),
            Kind::Ftp => self.ftp_basic(cx),
            Kind::S3 => self.s3_basic(cx),
            Kind::Ssh | Kind::Mosh => div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.field(tr!("Remote host *"), Field::Host)),
                )
                .child(
                    div()
                        .w(px(180.0))
                        .flex_none()
                        .child(self.field(tr!(ctx = "session editor", "Username"), Field::User)),
                )
                .child(
                    div()
                        .w(px(76.0))
                        .flex_none()
                        .child(self.field(tr!(ctx = "session editor", "Port"), Field::Port)),
                ),
            Kind::Local => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(self.field(tr!("Start directory"), Field::Workdir))
                .child(self.shell_picker(cx)),
            Kind::Serial => self.serial_basic(cx),
            Kind::Rlogin => self.rlogin_basic(cx),
            Kind::Telnet => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.field(tr!("Remote host *"), Field::Host)),
                        )
                        .child(
                            div()
                                .w(px(76.0))
                                .flex_none()
                                .child(self.field(tr!(ctx = "session editor", "Port"), Field::TelnetPort)),
                        ),
                )
                .child(self.via_row(cx))
                .child(
                    // The icon stays with the first line; the text takes the rest of the width and wraps.
                    div()
                        .flex()
                        .items_start()
                        .gap_1()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .child(div().flex_none().pt(px(2.0)).child(icon("lock", 12.0, color::WARN)))
                        .child(div().flex_1().min_w_0().child(
                            tr!("Telnet is unencrypted: everything you type, passwords included, crosses the network in clear text. Use SSH where the device supports it."),
                        )),
                ),
        };
        let picker = signs_in(self.kind, self.ftp_anonymous).then(|| self.credential_picker(cx));
        let protocol = self.protocol_shown().then(|| self.protocol_choice(cx));
        let basic = div()
            .flex()
            .flex_col()
            .gap_3()
            .children(protocol)
            .child(basic)
            .when(self.kind == Kind::Ssh, |d| {
                d.child(self.open_as_choices(cx))
            })
            .children(picker)
            .child(
                div()
                    .flex()
                    .gap_3()
                    .items_end()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.field(tr!("Session name"), Field::Name)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(Self::label(tr!("Environment")))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(self.env_chips(cx))
                                    .when(self.env_custom, |d| {
                                        d.child(
                                            div().w(px(112.0)).child(self.input(Field::EnvCustom)),
                                        )
                                    }),
                            )
                            .children(self.env_custom_note()),
                    ),
            )
            .child(self.folder_field(cx));
        let kind_items = KINDS
            .iter()
            .map(|&k| self.type_tile(k, !fit.type_labels, cx))
            .collect();
        let kind_row = self.choices(
            Group::Kind,
            div()
                .flex_none()
                .mx_5()
                .p(px(2.0))
                .rounded(px(size::R_LG))
                .bg(c(if theme::theme() == theme::Theme::Light {
                    color::HOVER
                } else {
                    color::APP
                }))
                .flex()
                .gap(px(2.0)),
            kind_items,
            cx,
        );
        let tab_items = pages_for(self.kind)
            .into_iter()
            .map(|(page, text)| self.page_tab(page, text, cx))
            .collect();
        let tabs = self.choices(
            Group::Pages,
            div()
                .flex()
                .flex_wrap()
                .border_b_1()
                .border_color(c(color::SEPARATOR)),
            tab_items,
            cx,
        );

        let footer_left = match (&self.error, preview) {
            (None, _) if self.confirm.is_some() => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::WARN))
                .child(env_plate("prod", true))
                .child(
                    // Wraps rather than cuts: every change listed must be readable before the second Save.
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(confirm_text(self.confirm.as_deref().unwrap_or_default())),
                ),
            (Some(e), _) => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(size::UI_TEXT))
                .text_color(c(color::ERROR))
                .child(crate::select_text::select_text(
                    "editor-error",
                    0,
                    e.clone(),
                )),
            (None, Some(p)) => {
                let p2 = p.clone();
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(p),
                    )
                    .child(
                        self.stop(Button::CopyCmd.into(), div().id("copy-cmd"), cx)
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_1()
                            .h(px(22.0))
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(p2.clone()));
                                this.copied = true;
                                cx.notify();
                            }))
                            .child(icon("copy", 12.0, color::TEXT_SECONDARY))
                            .child(if self.copied {
                                tr!("Copied")
                            } else {
                                tr!(ctx = "copy the command", "Copy")
                            }),
                    )
            }
            (None, None) => div().flex_1(),
        };

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::scrim())
            .occlude()
            .child(
                div()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key))
                    // Tab / Shift+Tab outside a text field arrive as the workspace's FocusNextControl /
                    // FocusPrevControl, which would walk the whole window: the sheet takes them and stays inside.
                    .on_action(
                        cx.listener(|this, _: &crate::FocusNextControl, window, cx| {
                            this.move_focus(true, window, cx)
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &crate::FocusPrevControl, window, cx| {
                            this.move_focus(false, window, cx)
                        }),
                    )
                    // DES-007 §5.9 / R2 #4: 680 wide, subtle border; RAISED in dark/HC, SURFACE in light.
                    .w(px(SHEET_W))
                    .max_w(gpui::relative(SHEET_MAX))
                    .max_h(gpui::relative(SHEET_MAX))
                    .bg(c(if theme::theme() == theme::Theme::Light {
                        color::SURFACE
                    } else {
                        color::RAISED
                    }))
                    .border_1()
                    .border_color(c(color::BORDER))
                    .rounded(px(size::R_XL))
                    .shadow(theme::elevation(3))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .font_family(theme::UI_FONT)
                    .children(band(self.env.as_deref(), false))
                    // Header
                    .child(
                        div()
                            .flex_none()
                            .px_5()
                            .pt_4()
                            .pb_3()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(color::TEXT))
                                    .child(title),
                            )
                            .children(self.env.as_deref().map(|e| env_plate(e, true)))
                            .child(
                                self.stop(Button::Close.into(), div().id("ed-close"), cx)
                                    .size(px(28.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(size::R_MD))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(color::HOVER)))
                                    .tooltip(crate::files_panel::tip(tr!("Close"), &["esc"]))
                                    .on_click(
                                        cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Cancel)),
                                    )
                                    .child(icon("close", 14.0, color::TEXT_TERTIARY)),
                            ),
                    )
                    // Everything between the header and the footer scrolls, so Save and Cancel stay visible
                    // on a short window (owner finding: the buttons were cut off until the window was resized).
                    .child(
                        self.body_scroll.wrap_in(
                            // The sheet is as tall as its content up to its limit: heights in % mean nothing here.
                            div().flex_1().min_h_0().flex().flex_col(),
                            div()
                                .id("ed-body")
                                .w_full()
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                // Owner review 2026-11-30: the wheel didn't move the body and the Advanced page's last
                                // hint hid behind the footer. The settings block had `min_h(200)`, which replaced its
                                // content-based minimum, so the column shrank it to fit and nothing was left to scroll.
                                // Every block of the body keeps its full height (`flex_none`); the body scrolls instead.
                                // Session type row
                                .child(kind_row)
                                .child(
                                    div()
                                        .flex_none()
                                        .mx_5()
                                        .mt(px(6.0))
                                        .text_size(px(size::UI_SECONDARY))
                                        .text_color(c(color::TEXT_TERTIARY))
                                        .child(kind_blurb(self.kind)),
                                )
                                // Basic settings: no inner panel (DES-007 §5.9), just the fields.
                                .child(
                                    div()
                                        .flex_none()
                                        .mx_5()
                                        .mt_4()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .child(basic),
                                )
                                // Settings pages
                                .child(
                                    div()
                                        .flex_none()
                                        .px_5()
                                        .pt_3()
                                        .pb_3()
                                        .min_h(px(200.0))
                                        .flex()
                                        .flex_col()
                                        .child(tabs)
                                        .child(self.page_body(cx)),
                                ),
                        ),
                    )
                    // Footer: preview / error, actions
                    .child(
                        div()
                            .flex_none()
                            .mt_3()
                            .px_5()
                            .py_3()
                            .border_t_1()
                            .border_color(c(color::SEPARATOR))
                            .bg(c(color::APP))
                            // Clipping is square: the sheet's round corners need a round footer.
                            .rounded_b(px(size::R_XL - 1.0))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().h(px(22.0)).flex().items_center().child(footer_left))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    // RC1 S13.05: the hints give way first (they shrink, then go in a small
                                    // window); the three buttons never shrink, so Save & connect stays whole.
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            // One line: a hint with no room left wraps out of sight as a whole.
                                            .h(px(22.0))
                                            .overflow_hidden()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .content_start()
                                            .gap_x_3()
                                            .gap_y_3()
                                            .text_size(px(size::UI_SECONDARY))
                                            .text_color(c(color::TEXT_TERTIARY))
                                            .when(fit.key_hints, |d| {
                                                d.child(
                                                    div()
                                                        .flex()
                                                        .flex_none()
                                                        .gap(px(2.0))
                                                        .items_center()
                                                        .child(keycap(crate::platform::SECONDARY))
                                                        .child(keycap("↩"))
                                                        .child(format!(
                                                            " {}",
                                                            tr!(
                                                                ctx =
                                                                    "keyboard hint after the keys",
                                                                "save"
                                                            )
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_none()
                                                        .gap(px(2.0))
                                                        .items_center()
                                                        .child(keycap("⇧"))
                                                        .child(keycap(crate::platform::SECONDARY))
                                                        .child(keycap("↩"))
                                                        .child(format!(
                                                            " {}",
                                                            tr!(
                                                                ctx =
                                                                    "keyboard hint after the keys",
                                                                "connect"
                                                            )
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_none()
                                                        .gap(px(2.0))
                                                        .items_center()
                                                        .child(keycap("tab"))
                                                        .child(format!(
                                                            " {}",
                                                            tr!(
                                                                ctx =
                                                                    "keyboard hint after the keys",
                                                                "next"
                                                            )
                                                        )),
                                                )
                                            }),
                                    )
                                    .child(
                                        self.stop(
                                            Button::Cancel.into(),
                                            Workspace::button_kind(
                                                "ed-cancel",
                                                "",
                                                cancel,
                                                crate::workspace::ButtonKind::Ghost,
                                            ),
                                            cx,
                                        )
                                        .flex_none()
                                        .on_click(
                                            cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Cancel)),
                                        ),
                                    )
                                    .child(
                                        self.stop(
                                            Button::Save.into(),
                                            Workspace::button(
                                                "ed-save",
                                                "",
                                                save_labels(self.confirm.is_some()).0,
                                                false,
                                            ),
                                            cx,
                                        )
                                        .flex_none()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.save(false, cx)),
                                        ),
                                    )
                                    .child(
                                        self.stop(
                                            Button::Connect.into(),
                                            Workspace::button(
                                                "ed-connect",
                                                "plug",
                                                save_labels(self.confirm.is_some()).1,
                                                true,
                                            ),
                                            cx,
                                        )
                                        .flex_none()
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.save(true, cx)),
                                        ),
                                    ),
                            ),
                    ),
            )
    }
}

/// Telnet / serial credential hint (VAULT_R1 §5).
fn telnet_saved_hint() -> &'static str {
    tr!(
        safety,
        "Never sent by itself. The tab shows Send saved password (one key press, one send) when the credential is marked \u{201c}May be sent unencrypted\u{201d} in Credentials and lists this host (for serial: serial: plus the port name, e.g. serial:ttyUSB0 or serial:COM3). Never on PROD sessions."
    )
}

/// Why VNC sessions have no "Remember this password" (the session editor's note).
/// Under "Open in" for a PROD VNC session that opens in the system app (VNC-DEFAULT B1).
fn prod_system_vnc_note() -> &'static str {
    tr!(
        safety,
        "PROD: MyXterm cannot check or require encryption in the system VNC app."
    )
}

fn vnc_remember_note() -> &'static str {
    match myxterm_vault::remember::offer(myxterm_vault::remember::Channel::NoSafePath, true, false)
    {
        myxterm_vault::remember::Offer::NotOffered(why) => why,
        myxterm_vault::remember::Offer::Offered { .. } => "",
    }
}

#[cfg(test)]
mod tests {
    /// APP-111: the hint reads exactly as before in English, and the rule syntax stays as typed in every language.
    #[test]
    fn the_forwards_hint_reads_as_before_and_keeps_the_syntax() {
        assert_eq!(
            super::forwards_hint(),
            "L local port \u{2192} host:port, R server port \u{2192} host:port, D SOCKS port; separated by `;`. They listen on this computer's loopback (127.0.0.1) unless a rule names another address and ends with allow-network, which also needs a second Save on this computer. They run over this tab's own connection, in the first tab of the session only. MyXterm's engine shows each forward's state in the tab menu; system ssh gets them as -L/-R/-D and reports problems in the terminal."
        );
        myxterm_l10n::with_lang(myxterm_l10n::Lang::Pseudo, || {
            let h = super::forwards_hint();
            for kept in ["allow-network", "-L/-R/-D", "`;`", "SOCKS", "MyXterm"] {
                assert!(h.contains(kept), "{kept} in {h}");
            }
        });
    }

    #[test]
    fn a_tags_other_spellings_are_the_same_chip() {
        assert!(super::same_env("prod", " PRODUCTION "));
        assert!(super::same_env("Staging", "stg"));
        assert!(super::same_env("Acme DR", " acme dr"));
        assert!(!super::same_env("prod", "Acme DR"));
        assert!(!super::same_env("lab", "staging"));
        // Production's other names are the PROD chip, never a chip or a custom label of their own.
        assert!(super::same_env("prod", " Live "));
        assert!(super::same_env("PRD", "production"));
        assert!(!super::same_env("prod", "preprod"));
    }

    /// SESS-002: a custom environment is the trimmed text (empty = none), at most 12 characters of letters, digits,
    /// spaces, `-`, `_` and `.`; a set tag with no chip (typed before, imported "qa") opens as "Custom…".
    #[test]
    fn a_custom_environment_is_short_plain_text_and_opens_as_custom() {
        use super::{check_custom_env, custom_env, opens_as_custom};
        assert_eq!(custom_env("  QA-2 "), Some("QA-2".to_string()));
        assert_eq!(custom_env("   "), None);
        assert!(check_custom_env("QA-2").is_ok());
        assert!(check_custom_env("dr site_1.b").is_ok());
        assert!(check_custom_env("Тест").is_ok());
        assert!(check_custom_env("abcdefghijkl").is_ok());
        let long = check_custom_env("abcdefghijklm").unwrap_err();
        assert!(
            long.contains("environment") && long.contains("12"),
            "{long}"
        );
        assert!(check_custom_env("qa/1").is_err());
        assert!(check_custom_env("a\u{1b}b").is_err());
        for env in ["qa", "dev", "QA-2", "Preprod"] {
            assert!(opens_as_custom(Some(env)), "{env}");
        }
        for env in [
            None,
            Some(""),
            Some("prod"),
            Some("PRODUCTION"),
            Some("live"),
            Some("prd"),
            Some("staging"),
            Some("stg"),
            Some("lab"),
        ] {
            assert!(!opens_as_custom(env), "{env:?}");
        }
    }

    /// SESS-002 safety: a custom environment named like production is PROD on every plate and in every guard, and a
    /// custom name can't quietly take the PROD mark away.
    #[test]
    fn a_custom_production_name_is_prod_and_a_custom_name_never_drops_prod_silently() {
        for env in ["live", "LIVE", " prd ", "Production"] {
            assert!(myxterm_sessions::is_prod_env(env), "{env}");
            assert_eq!(crate::workspace::env_label(env), "PROD", "{env}");
            assert_eq!(
                crate::workspace::env_style(Some(env)).map(|(c, _)| c),
                Some(color::PROD),
                "{env}"
            );
        }
        let mut old = myxterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        // PROD → a custom production word: still PROD, nothing to confirm.
        new.environment = Some("live".into());
        assert!(risky_changes(&old, &new, false).is_empty());
        // PROD → any other custom name: the second Save, naming the change.
        new.environment = Some("qa".into());
        assert_eq!(
            risky_changes(&old, &new, false),
            vec!["environment: prod → qa".to_string()]
        );
        // A session saved as "live" is PROD too: changing it to a custom name asks the same way.
        let mut live = old.clone();
        live.environment = Some("live".into());
        assert_eq!(
            risky_changes(&live, &new, false),
            vec!["environment: live → qa".to_string()]
        );
    }

    /// SESS-002: a custom (or imported) environment shows in capitals, in the neutral colour that is none of
    /// PROD / STG / LAB.
    #[test]
    fn a_custom_environment_shows_in_capitals_and_neutral() {
        for (env, label) in [("qa", "QA"), ("QA-2", "QA-2"), (" dr site ", "DR SITE")] {
            assert_eq!(crate::workspace::env_label(env), label);
            let (col, _) = crate::workspace::env_style(Some(env)).expect("a tag is styled");
            assert_eq!(col, color::TEXT_TERTIARY, "{env}");
            for builtin in ["prod", "staging", "lab"] {
                assert_ne!(
                    Some(col),
                    crate::workspace::env_style(Some(builtin)).map(|(c, _)| c),
                    "{env} vs {builtin}"
                );
            }
        }
    }

    use super::*;

    /// RC1 S13.05: from the smallest window (480 × 300, `window_min_size` in main.rs) up, every type tile and all
    /// three footer buttons fit inside the sheet; names and hints give way in that order and come back as the window
    /// widens. Fails while the row needs its seven names and the footer its hints at any width.
    #[test]
    fn the_editor_fits_every_window_from_the_smallest_up() {
        let inner = |w: f32| SHEET_W.min(w * SHEET_MAX) - SHEET_PAD;
        let mut last = editor_fit(480.0);
        assert_eq!(
            last,
            EditorFit {
                type_labels: false,
                key_hints: false
            },
            "480 px: compact type row, no hints"
        );
        for w in (480..3000).step_by(5) {
            let w = w as f32;
            let f = editor_fit(w);
            let row = if f.type_labels {
                TYPE_ROW_NAMED_W
            } else {
                TYPE_ROW_COMPACT_W
            };
            assert!(row <= inner(w), "{w}: type row {row} > {}", inner(w));
            let footer = FOOTER_BUTTONS_W + if f.key_hints { FOOTER_HINTS_W } else { 0.0 };
            assert!(footer <= inner(w), "{w}: footer {footer} > {}", inner(w));
            // Wider never shows less.
            assert!(f.type_labels >= last.type_labels && f.key_hints >= last.key_hints);
            last = f;
        }
        assert_eq!(
            editor_fit(1280.0),
            EditorFit {
                type_labels: true,
                key_hints: true
            },
            "a normal window shows everything"
        );
    }

    /// The render uses the fit: the sheet's width comes from the same constants, the hints are conditional and the
    /// buttons never shrink.
    #[test]
    fn the_editor_render_follows_the_fit() {
        let src = include_str!("session_editor.rs");
        let render = &src[src
            .find("fn render(&mut self, window: &mut Window")
            .unwrap()..];
        assert!(render.contains("let fit = editor_fit(f32::from(window.viewport_size().width));"));
        assert!(render.contains(".w(px(SHEET_W))"));
        assert!(render.contains("self.type_tile(k, !fit.type_labels, cx)"));
        assert!(render.contains(".when(fit.key_hints, |d| {"));
        for id in ["\"ed-cancel\"", "\"ed-save\"", "\"ed-connect\""] {
            let at = render.find(id).expect(id);
            let next = &render[at..at + 400];
            assert!(next.contains(".flex_none()"), "{id}");
        }
    }

    /// A new session of `kind` as the editor opens it: the type's first page, nothing chosen yet.
    fn new_shape(kind: Kind) -> Shape {
        Shape {
            kind,
            page: match kind {
                Kind::Ssh | Kind::Mosh => Page::Advanced,
                Kind::Serial => Page::Serial,
                Kind::Local
                | Kind::Telnet
                | Kind::Rlogin
                | Kind::Rdp
                | Kind::Vnc
                | Kind::Web
                | Kind::Ftp
                | Kind::S3 => Page::Bookmark,
            },
            ports_listed: false,
            protocol: false,
            rlogin: (false, false),
            via_search: true,
            pw_listed: false,
            use_folders: false,
            pw_fields: false,
            engine_hint: false,
            code: (false, false, false, false),
            x11: false,
            agent: false,
            agent_keys: false,
            own_x: OwnXShape::NotOffered,
            builtin: true,
            root: Default::default(),
            proxy: ProxyMode::None,
            folders: false,
            putty: false,
            raw_log: false,
            copy_cmd: false,
            env_custom: false,
            shell_other: false,
            vnc_tls: kind == Kind::Vnc,
            tls_forget: false,
            shares: Some((0, 0)),
            gateway: (false, false),
            mosh: (true, true),
            monitors: 0,
            layouts: false,
            term_other: false,
            tint_own: false,
            picture_own: false,
            agent_notes: false,
            anonymous: false,
            s3_server: true,
        }
    }

    const FOOTER: [Stop; 3] = [
        Stop::Button(Button::Cancel),
        Stop::Button(Button::Save),
        Stop::Button(Button::Connect),
    ];

    fn stops(v: &[Stop]) -> Vec<Stop> {
        let mut o = vec![Stop::Button(Button::Close), Stop::Group(Group::Kind)];
        o.extend_from_slice(v);
        o.extend(FOOTER);
        o
    }

    /// RC2 S14.01: from Remote host, Tab skipped Username and Port and then walked the Environment chips one by one,
    /// so a session couldn't be made without the mouse. Every type's form, as it first opens, in visual order.
    #[test]
    fn tab_visits_every_control_of_each_type_in_visual_order() {
        use Button as B;
        use Check as C;
        use Field as F;
        use Group as G;
        let f = Stop::Field;
        let g = Stop::Group;
        let c = Stop::Check;
        let b = Stop::Button;
        let cases: [(Kind, Vec<Stop>); 9] = [
            (
                Kind::S3,
                stops(&[
                    g(G::S3Service),
                    f(F::Host),
                    f(F::S3Port),
                    g(G::S3Security),
                    g(G::S3Addressing),
                    f(F::S3Region),
                    f(F::User),
                    f(F::S3Bucket),
                    f(F::S3Folder),
                    b(B::SignIn),
                    f(F::Name),
                    g(G::Env),
                    f(F::Folder),
                    g(G::Pages),
                    b(B::Icon),
                    f(F::Notes),
                    c(C::Favorite),
                ]),
            ),
            (
                Kind::Ftp,
                stops(&[
                    f(F::Host),
                    f(F::User),
                    f(F::FtpPort),
                    g(G::FtpMode),
                    c(C::Anonymous),
                    f(F::FtpFolder),
                    b(B::SignIn),
                    f(F::Name),
                    g(G::Env),
                    f(F::Folder),
                    g(G::Pages),
                    b(B::Icon),
                    f(F::Notes),
                    c(C::Favorite),
                ]),
            ),
            (
                Kind::Ssh,
                stops(&[
                    f(F::Host),
                    f(F::User),
                    f(F::Port),
                    g(G::OpenAs),
                    b(B::SignIn),
                    f(F::Key),
                    b(B::PickKey),
                    c(C::AskSignIn),
                    c(C::Monitor),
                    f(F::Name),
                    g(G::Env),
                    f(F::Folder),
                    g(G::Pages),
                    f(F::Certificate),
                    b(B::PickCertificate),
                    f(F::RemoteCmd),
                    g(G::Become),
                    f(F::SendEnv),
                    f(F::Keepalive),
                    c(C::Compress),
                    c(C::X11),
                    c(C::Agent),
                    c(C::NoAutoReconnect),
                    c(C::Engine),
                    g(G::FilesAuto),
                    f(F::Forwards),
                    c(C::LegacyKex),
                    c(C::LegacyGroup1),
                    c(C::LegacyHostKey),
                    c(C::LegacyCbc),
                    c(C::LegacyMac),
                    c(C::LegacyRsaSig),
                ]),
            ),
            (
                Kind::Mosh,
                stops(&[
                    f(F::Host),
                    f(F::User),
                    f(F::Port),
                    f(F::Name),
                    g(G::Env),
                    f(F::Folder),
                    g(G::Pages),
                    g(G::MoshClient),
                    f(F::Key),
                    b(B::PickKey),
                    f(F::MoshServer),
                    f(F::MoshPorts),
                ]),
            ),
            (
                Kind::Telnet,
                stops(&[
                    f(F::Host),
                    f(F::TelnetPort),
                    f(F::ViaQuery),
                    g(G::Via),
                    b(B::SignIn),
                    f(F::Name),
                    g(G::Env),
                    f(F::Folder),
                    g(G::Pages),
                    b(B::Icon),
                    f(F::Notes),
                    c(C::Favorite),
                ]),
            ),
            (
                Kind::Serial,
                stops(&[
                    f(F::SerialPort),
                    b(B::PortsRefresh),
                    g(G::Baud),
                    f(F::Baud),
                    g(G::DataBits),
                    g(G::Parity),
                    g(G::StopBits),
                    g(G::Flow),
                    b(B::SignIn),
                    f(F::Name),
                    g(G::Env),
                    f(F::Folder),
                    g(G::Pages),
                    g(G::Presets),
                    f(F::BreakMs),
                    c(C::LinesOff),
                ]),
            ),
            (
                Kind::Rdp,
                stops(&[
                    f(F::Host),
                    f(F::User),
                    f(F::RdpPort),
                    f(F::ViaQuery),
                    g(G::Via),
                    c(C::Gateway),
                    c(C::Fullscreen),
                    c(C::Tofu),
                    g(G::OpenIn),
                    c(C::RequireNla),
                    c(C::LegacyGraphics),
                    c(C::Sound),
                    g(G::Monitors),
                    g(G::Sharp),
                    g(G::RdpKeyboard),
                    g(G::KeepAlive),
                    b(B::ShareAdd),
                    b(B::SignIn),
                    c(C::Blank),
                    f(F::Name),
                    g(G::Env),
                    f(F::Folder),
                    g(G::Pages),
                    b(B::Icon),
                    f(F::Notes),
                    c(C::Favorite),
                ]),
            ),
            (
                Kind::Vnc,
                stops(&[
                    f(F::Host),
                    f(F::VncPort),
                    f(F::ViaQuery),
                    g(G::Via),
                    g(G::OpenIn),
                    c(C::RequireTls),
                    g(G::VncPicture),
                    g(G::VncClipboard),
                    g(G::KeepAlive),
                    f(F::Name),
                    g(G::Env),
                    f(F::Folder),
                    g(G::Pages),
                    b(B::Icon),
                    f(F::Notes),
                    c(C::Favorite),
                ]),
            ),
            (
                Kind::Local,
                stops(&[
                    f(F::Workdir),
                    b(B::Shell),
                    f(F::Name),
                    g(G::Env),
                    f(F::Folder),
                    g(G::Pages),
                    b(B::Icon),
                    f(F::Notes),
                    c(C::Favorite),
                ]),
            ),
        ];
        for (kind, want) in cases {
            assert_eq!(order_in(false, &new_shape(kind)), want, "{kind:?}");
        }
    }

    /// TERM-126: the Terminal page's choices map to what is stored: nothing for the default, the listed name, or a
    /// typed name that passes the same check the connection does; it is offered where TERM means something.
    #[test]
    fn the_terminal_page_stores_a_checked_terminal_type() {
        assert_eq!(term_pick_of(None), (TermPick::Preset(0), String::new()));
        assert_eq!(
            term_pick_of(Some("vt100")),
            (TermPick::Preset(3), String::new())
        );
        assert_eq!(
            term_pick_of(Some("screen-256color")),
            (TermPick::Other, "screen-256color".into())
        );
        assert_eq!(term_of_pick(TermPick::Preset(0), "ignored"), Ok(None));
        assert_eq!(
            term_of_pick(TermPick::Preset(3), ""),
            Ok(Some("vt100".into()))
        );
        assert_eq!(
            term_of_pick(TermPick::Other, " ansi "),
            Ok(Some("ansi".into()))
        );
        assert_eq!(term_of_pick(TermPick::Other, "xterm-256color"), Ok(None));
        for bad in [
            "",
            "   ",
            "xterm;rm -rf",
            "$(id)",
            "-xterm",
            "a b",
            &"x".repeat(65),
        ] {
            assert!(term_of_pick(TermPick::Other, bad).is_err(), "{bad:?}");
        }
        for k in [Kind::Ssh, Kind::Mosh, Kind::Telnet] {
            assert!(
                pages_for(k).iter().any(|(p, _)| *p == Page::Terminal),
                "{k:?}"
            );
        }
        for k in [Kind::Rdp, Kind::Vnc] {
            assert!(
                !pages_for(k).iter().any(|(p, _)| *p == Page::Terminal),
                "{k:?}"
            );
        }
        assert_eq!(has_term_type(Kind::Local), !cfg!(windows));
        // Serial has the page without the type: nothing asks for one there.
        let mut serial = new_shape(Kind::Serial);
        serial.page = Page::Terminal;
        let o = tab_order(&serial);
        assert!(o.contains(&Stop::Group(Group::Bell)));
        assert!(!o.contains(&Stop::Group(Group::TermType)));
        // In tab order: the chips, then the typed name while "Other…" is picked.
        let mut s = new_shape(Kind::Ssh);
        s.page = Page::Terminal;
        let o = tab_order(&s);
        let at = o
            .iter()
            .position(|x| *x == Stop::Group(Group::Pages))
            .unwrap();
        assert_eq!(o[at + 1], Stop::Group(Group::TermType));
        assert!(!o.contains(&Stop::Field(Field::TermOther)));
        assert_eq!(
            o[at + 2],
            Stop::Group(Group::Tint),
            "then Background tint (#330)"
        );
        s.term_other = true;
        let o = tab_order(&s);
        assert_eq!(o[at + 2], Stop::Field(Field::TermOther));
        assert_eq!(o[at + 3], Stop::Group(Group::Tint));
        assert_eq!(o[at + 4], Stop::Field(Field::CursorColour));
        s.tint_own = true;
        assert_eq!(tab_order(&s)[at + 4], Stop::Field(Field::TintColour));
    }

    /// The pages and the optional controls slot in where they are drawn.
    #[test]
    fn pages_and_optional_controls_take_their_drawn_place() {
        // The website's form; what the store's leaves out: the_store_forms_tab_order_has_only_what_it_shows.
        let tab_order = |s: &Shape| order_in(false, s);
        use Button as B;
        use Check as C;
        use Field as F;
        use Group as G;
        let after = |s: &Shape, from: Stop| -> Vec<Stop> {
            let o = tab_order(s);
            let i = o.iter().position(|x| *x == from).expect("from");
            o[i + 1..o.len() - FOOTER.len()].to_vec()
        };
        let pages = Stop::Group(G::Pages);

        let mut s = new_shape(Kind::Ssh);
        s.x11 = true;
        assert_eq!(
            after(&s, Stop::Check(C::Agent))[..3],
            [C::NoAutoReconnect, C::X11Trusted, C::Engine].map(Stop::Check)
        );
        s.own_x = OwnXShape::Off;
        assert_eq!(
            after(&s, Stop::Check(C::NoAutoReconnect))[..3],
            [C::X11Own, C::X11Trusted, C::Engine].map(Stop::Check)
        );
        s.own_x = OwnXShape::Asking;
        assert_eq!(
            after(&s, Stop::Check(C::NoAutoReconnect))[..5],
            [
                Stop::Check(C::X11Own),
                Stop::Check(C::X11Full),
                Stop::Button(B::X11FullYes),
                Stop::Button(B::X11FullNo),
                Stop::Check(C::Engine)
            ]
        );

        s.page = Page::Network;
        s.proxy = ProxyMode::Socks5;
        assert_eq!(
            after(&s, pages),
            vec![
                Stop::Field(F::Jump),
                Stop::Field(F::Timeout),
                Stop::Group(G::ProxyMode),
                Stop::Field(F::ProxyHost),
                Stop::Field(F::ProxyPort),
                Stop::Field(F::ProxyUser),
                Stop::Button(B::ProxyCred),
            ]
        );
        s.builtin = false;
        assert!(!tab_order(&s).contains(&Stop::Button(B::ProxyCred)));
        s.proxy = ProxyMode::Command;
        assert_eq!(
            after(&s, Stop::Group(G::ProxyMode)),
            vec![Stop::Field(F::ProxyCmd)]
        );

        s.page = Page::Logging;
        s.putty = true;
        assert_eq!(
            after(&s, pages),
            vec![
                Stop::Group(G::LogMode),
                Stop::Field(F::LogFolder),
                Stop::Button(B::PickLogFolder),
                Stop::Field(F::LogTemplate),
                Stop::Button(B::LogPutty),
                Stop::Group(G::LogExists),
                Stop::Group(G::LogFormat),
                Stop::Group(G::LogStamps),
            ]
        );
        s.raw_log = true;
        assert!(!tab_order(&s).contains(&Stop::Group(G::LogStamps)));

        // Sign-in: a stored credential's buttons, then the Change password fields in place of Change.
        let mut s = new_shape(Kind::Ssh);
        s.pw_listed = true;
        assert_eq!(
            after(&s, Stop::Check(C::Monitor))[..2],
            [Stop::Button(B::PwChange), Stop::Button(B::PwForget)]
        );
        s.pw_fields = true;
        assert_eq!(
            after(&s, Stop::Check(C::Monitor))[..5],
            [
                Stop::Button(B::PwForget),
                Stop::Field(F::PwSecret),
                Stop::Field(F::PwAgain),
                Stop::Button(B::PwSave),
                Stop::Button(B::PwCancel),
            ]
        );

        // A chosen tunnel host hides the search; found serial ports are one stop after Refresh.
        let mut s = new_shape(Kind::Vnc);
        s.via_search = false;
        assert_eq!(after(&s, Stop::Field(F::VncPort))[0], Stop::Group(G::Via));
        let mut s = new_shape(Kind::Serial);
        s.ports_listed = true;
        assert_eq!(
            after(&s, Stop::Button(B::PortsRefresh))[0],
            Stop::Group(G::SerialPorts)
        );
        // "Custom…" environment: its name field is the stop after the chips (SESS-002).
        let mut s = new_shape(Kind::Ssh);
        assert!(!tab_order(&s).contains(&Stop::Field(F::EnvCustom)));
        s.env_custom = true;
        assert_eq!(
            after(&s, Stop::Group(G::Env))[..2],
            [Stop::Field(F::EnvCustom), Stop::Field(F::Folder)]
        );
        // Folder suggestions and the copyable command preview.
        let mut s = new_shape(Kind::Local);
        s.folders = true;
        s.copy_cmd = true;
        let o = tab_order(&s);
        let at = |x: Stop| o.iter().position(|y| *y == x).unwrap();
        assert_eq!(at(Stop::Button(B::Folders)), at(Stop::Field(F::Folder)) + 1);
        assert_eq!(
            at(Stop::Button(B::CopyCmd)) + 1,
            at(Stop::Button(B::Cancel))
        );
    }

    /// Every combination of type, page and optional control: each stop once, the header first and the footer last,
    /// one stop per group (Environment included), and every control of the editor reachable somewhere.
    #[test]
    fn every_form_has_each_stop_once_and_every_control_is_reachable() {
        let mut seen = std::collections::HashSet::new();
        // rlogin has a form of its own, chosen under Telnet.
        for kind in KINDS.into_iter().chain([Kind::Rlogin]) {
            for (page, _) in pages_for(kind) {
                for proxy in [
                    ProxyMode::None,
                    ProxyMode::Socks5,
                    ProxyMode::Http,
                    ProxyMode::Command,
                ] {
                    for bits in 0u32..(1 << 12) {
                        let bit = |i: u32| bits & (1 << i) != 0;
                        let s = Shape {
                            kind,
                            page,
                            ports_listed: bit(0),
                            protocol: bit(7),
                            rlogin: (bit(8), bit(9)),
                            via_search: bit(1),
                            pw_listed: bit(2),
                            pw_fields: bit(3),
                            engine_hint: bit(4),
                            code: (bit(3), bit(4), bit(5), bit(6)),
                            x11: bit(5),
                            agent: bit(6),
                            // Only the Advanced page of SSH reads it; raw_log is not on that page.
                            agent_keys: bit(9),
                            own_x: [
                                OwnXShape::NotOffered,
                                OwnXShape::Off,
                                OwnXShape::On,
                                OwnXShape::Asking,
                            ][usize::from(bit(1)) + 2 * usize::from(bit(0))],
                            builtin: bit(6),
                            root: {
                                use root_choice::RootShape as R;
                                // On the system's ssh there is only the way to the built-in engine (bit 6).
                                let own = [R::Hidden, R::Pick, R::Asking, R::Unsure];
                                match (bit(6), usize::from(bit(7)) + 2 * usize::from(bit(8))) {
                                    (true, i) => own[i],
                                    (false, 0) => R::Hidden,
                                    (false, _) => R::Engine,
                                }
                            },
                            proxy,
                            folders: bit(7),
                            putty: bit(8),
                            raw_log: bit(9),
                            copy_cmd: bit(10),
                            env_custom: bit(11),
                            // Only SSH and RDP read it, on the first page: neither has the bit's own control there.
                            use_folders: bit(9),
                            // Only Local reads it; via_search is not on that form.
                            shell_other: bit(1),
                            // Only VNC reads these; the bits of controls VNC doesn't have are reused.
                            vnc_tls: bit(0),
                            tls_forget: bit(2),
                            // Only the Terminal page reads it (RDP/VNC, which use bit 1, have no such page).
                            term_other: bit(1),
                            tint_own: bit(0),
                            picture_own: bit(0),
                            // Only the Bookmark page of SSH reads it; pw_fields is not on that page.
                            agent_notes: bit(3),
                            // Only FTP reads it; via_search is not on that form.
                            anonymous: bit(1),
                            // Only S3 reads it, and has none of the above on its form.
                            s3_server: bit(1),
                            // Only RDP reads it, and not these bits.
                            shares: Some(
                                [(0, 0), (1, 0), (3, 2), (255, 255)]
                                    [usize::from(bit(10)) + 2 * usize::from(bit(8))],
                            ),
                            // Only RDP reads it, and not these bits.
                            gateway: (bit(6), bit(9)),
                            // Only Mosh reads it, and not these bits.
                            mosh: (bit(6), bit(9)),
                            monitors: [0, 1, 2, 16][usize::from(bit(5)) + 2 * usize::from(bit(4))],
                            layouts: bit(11),
                        };
                        let o = tab_order(&s);
                        let unique: std::collections::HashSet<_> = o.iter().collect();
                        assert_eq!(unique.len(), o.len(), "{s:?}: {o:?}");
                        assert_eq!(
                            o[..2],
                            [Stop::Button(Button::Close), Stop::Group(Group::Kind)]
                        );
                        assert_eq!(o[o.len() - 3..], FOOTER, "{s:?}");
                        for must in [
                            Stop::Field(Field::Name),
                            Stop::Group(Group::Env),
                            Stop::Group(Group::Pages),
                        ] {
                            assert!(o.contains(&must), "{s:?}: {must:?}");
                        }
                        seen.extend(o);
                    }
                }
            }
        }
        use Button as B;
        use Check as C;
        use Field as F;
        use Group as G;
        let all: Vec<Stop> = [
            F::Url,
            F::Host,
            F::User,
            F::Port,
            F::TelnetPort,
            F::RloginPort,
            F::RloginLocalUser,
            F::RloginCommand,
            F::RdpPort,
            F::GatewayHost,
            F::GatewayPort,
            F::GatewayUser,
            F::VncPort,
            F::FtpPort,
            F::FtpFolder,
            F::S3Port,
            F::S3Region,
            F::S3Bucket,
            F::S3Folder,
            F::Workdir,
            F::ShellPath,
            F::SerialPort,
            F::Baud,
            F::ViaQuery,
            F::PwSecret,
            F::PwAgain,
            F::Name,
            F::EnvCustom,
            F::Key,
            F::Certificate,
            F::AgentKeys,
            F::MoshServer,
            F::MoshPorts,
            F::RemoteCmd,
            F::SendEnv,
            F::Keepalive,
            F::Forwards,
            F::Jump,
            F::Timeout,
            F::ProxyCmd,
            F::ProxyHost,
            F::ProxyPort,
            F::ProxyUser,
            F::BreakMs,
            F::PasteLine,
            F::PasteBlock,
            F::PastePause,
            F::TermOther,
            F::TintColour,
            F::CursorColour,
            F::LogFolder,
            F::LogTemplate,
            F::Folder,
            F::Notes,
            F::AgentNotes,
            F::CodeKey,
        ]
        .map(Stop::Field)
        .into_iter()
        .chain(
            [
                G::Kind,
                G::Cleartext,
                G::RloginSize,
                G::FtpMode,
                G::S3Service,
                G::S3Security,
                G::S3Addressing,
                G::SerialPorts,
                G::Baud,
                G::DataBits,
                G::Parity,
                G::StopBits,
                G::Flow,
                G::Via,
                G::OpenIn,
                G::OpenAs,
                G::Become,
                G::AgentHow,
                G::AgentKeys,
                G::MoshClient,
                G::KeepAlive,
                G::VncPicture,
                G::VncClipboard,
                G::Monitors,
                G::Sharp,
                G::RdpKeyboard,
                G::Env,
                G::Pages,
                G::Presets,
                G::ProxyMode,
                G::TermType,
                G::LogMode,
                G::LogExists,
                G::LogFormat,
                G::LogStamps,
                G::FilesAuto,
                G::Tint,
                G::Picture,
                G::PictureFit,
                G::PictureStrength,
                G::Bell,
                G::PasteWait,
            ]
            .map(Stop::Group),
        )
        .chain(
            [
                C::Fullscreen,
                C::Tofu,
                C::Gateway,
                C::GatewaySame,
                C::RequireNla,
                C::LegacyGraphics,
                C::Sound,
                C::ShareChanges(0),
                C::ShareChanges(1),
                C::ShareChanges(2),
                C::ShareChanges(3),
                C::ShareChanges(4),
                C::ShareChanges(5),
                C::ShareChanges(6),
                C::ShareChanges(7),
                C::RequireTls,
                C::Compress,
                C::X11,
                C::Agent,
                C::X11Trusted,
                C::X11Own,
                C::X11Full,
                C::Engine,
                C::Favorite,
                C::LegacyKex,
                C::LegacyGroup1,
                C::LegacyHostKey,
                C::LegacyCbc,
                C::LegacyMac,
                C::LegacyRsaSig,
                C::NoAutoReconnect,
                C::AskSignIn,
                C::Monitor,
                C::Blank,
                C::LinesOff,
                C::Anonymous,
                C::RloginProd,
            ]
            .map(Stop::Check),
        )
        .chain(
            [
                B::Close,
                B::PortsRefresh,
                B::PwChange,
                B::PwForget,
                B::PwSave,
                B::PwCancel,
                B::CodeSet,
                B::CodeRemove,
                B::CodePicture,
                B::CodeClipboard,
                B::CodeSave,
                B::CodeCancel,
                B::CodeEmpty,
                B::TlsForget,
                B::EngineHint,
                B::PickKey,
                B::PickCertificate,
                B::X11FullYes,
                B::X11FullNo,
                B::Icon,
                B::Shell,
                B::RdpLayout,
                B::Folders,
                B::SignIn,
                B::UseFolders,
                B::ProxyCred,
                B::RootCred,
                B::RootAllow,
                B::RootDeny,
                B::RootAgain,
                B::RootEngine,
                B::PickLogFolder,
                B::PickPicture,
                B::LogPutty,
                B::ShareAdd,
                B::ShareRemove(0),
                B::ShareRemove(1),
                B::ShareRemove(2),
                B::ShareRemove(3),
                B::ShareRemove(4),
                B::ShareRemove(5),
                B::ShareRemove(6),
                B::ShareRemove(7),
                B::CopyCmd,
                B::Cancel,
                B::Save,
                B::Connect,
            ]
            .map(Stop::Button),
        )
        .chain((0..16).map(|i| Stop::Check(C::Screen(i))))
        .collect();
        // The controls of a kind and of an engine this edition doesn't have, and how the agent is forwarded: it forwards
        // none.
        let local = [
            Stop::Group(G::AgentHow),
            Stop::Group(G::AgentKeys),
            Stop::Field(F::AgentKeys),
            Stop::Field(F::Workdir),
            Stop::Field(F::ShellPath),
            Stop::Button(B::Shell),
            Stop::Check(C::Engine),
        ];
        let all: Vec<Stop> = all
            .into_iter()
            .filter(|s| !(crate::edition::STORE && local.contains(s)))
            .collect();
        for s in &all {
            assert!(seen.contains(s), "{s:?} is never reachable with Tab");
        }
        assert_eq!(seen.len(), all.len());
    }

    /// MAS-001: Tab never stops on a control the App Store edition doesn't show. X11 and agent forwarding show there only
    /// while an imported session has them on.
    #[test]
    fn the_store_forms_tab_order_has_only_what_it_shows() {
        let x = |s: &Shape, store| {
            let o = order_in(store, s);
            [Check::X11, Check::Agent, Check::Engine].map(|c| o.contains(&Stop::Check(c)))
        };
        let mut s = new_shape(Kind::Ssh);
        assert_eq!(x(&s, false), [true, true, true]);
        assert_eq!(x(&s, true), [false, false, false]);
        s.x11 = true;
        assert_eq!(x(&s, true), [true, false, false]);
        s.agent = true;
        assert_eq!(x(&s, true), [true, true, false]);
        // Everything else stays where it was. Which keys, and whether to ask, isn't there: this edition forwards none.
        let mut all = order_in(false, &s);
        let agent = [Stop::from(Group::AgentHow), Group::AgentKeys.into()];
        assert!(agent.iter().all(|s| all.contains(s)));
        all.retain(|s| *s != Stop::Check(Check::Engine) && !agent.contains(s));
        assert_eq!(order_in(true, &s), all);
    }

    /// PROTO-008: a web session's form is the address, the user, then name and environment; no
    /// sign-in group (no password in this step) and only the Bookmark page.
    #[test]
    fn a_web_session_form_in_visual_order() {
        let s = new_shape(Kind::Web);
        assert_eq!(pages_for(Kind::Web).len(), 1);
        assert_eq!(pages_for(Kind::Web)[0].0, Page::Bookmark);
        let o = tab_order(&s);
        assert_eq!(
            o[2..7],
            [
                Stop::Field(Field::Url),
                Stop::Field(Field::User),
                Stop::Field(Field::Name),
                Stop::Group(Group::Env),
                Stop::Field(Field::Folder),
            ]
        );
        assert!(!o.contains(&Stop::Button(Button::SignIn)));
        assert!(!o.contains(&Stop::Field(Field::Host)));
        assert!(!has_terminal_page(Kind::Web));
    }

    /// PROTO-008: a PROD web session's address change is confirmed like a host change, shown without its query.
    #[test]
    fn a_prod_web_address_change_needs_confirmation() {
        let mut old = Entry {
            kind: Kind::Web,
            environment: Some("prod".into()),
            ..Entry::default()
        };
        old.web.url = "https://a.example/?t=1".into();
        let mut new = old.clone();
        new.web.url = "https://b.example/?t=2".into();
        let r = risky_changes(&old, &new, false);
        assert!(
            r.iter()
                .any(|c| c == "address: https://a.example/ → https://b.example/"),
            "{r:?}"
        );
        new.web.url = old.web.url.clone();
        assert!(risky_changes(&old, &new, false).is_empty(), "unchanged");
    }

    /// VNC-UI-R4 B2/M2: Require TLS only where the tab can open the session; Forget right after it when shown.
    #[test]
    fn the_vnc_security_controls_take_their_drawn_place() {
        let mut s = new_shape(Kind::Vnc);
        s.tls_forget = true;
        let o = tab_order(&s);
        let at = |x: Stop| o.iter().position(|y| *y == x).expect("present");
        assert_eq!(
            at(Stop::Group(Group::OpenIn)) + 1,
            at(Stop::Check(Check::RequireTls))
        );
        assert_eq!(
            at(Stop::Check(Check::RequireTls)) + 1,
            at(Stop::Button(Button::TlsForget))
        );
        s.vnc_tls = false;
        s.tls_forget = false;
        let o = tab_order(&s);
        assert!(!o.contains(&Stop::Check(Check::RequireTls)));
        assert!(!o.contains(&Stop::Button(Button::TlsForget)));
        assert!(
            o.contains(&Stop::Group(Group::OpenIn)),
            "Open in is always there for VNC"
        );
    }

    /// Tab and Shift+Tab wrap inside the sheet; from the sheet itself they start at either end.
    #[test]
    fn tab_wraps_within_the_sheet() {
        assert_eq!(step(5, Some(0), true), Some(1));
        assert_eq!(step(5, Some(4), true), Some(0));
        assert_eq!(step(5, Some(0), false), Some(4));
        assert_eq!(step(5, Some(3), false), Some(2));
        assert_eq!(step(5, None, true), Some(0));
        assert_eq!(step(5, None, false), Some(4));
        assert_eq!(step(0, None, true), None);
    }

    /// Inside a group the arrow keys move the choice, wrapping like radio buttons; other keys pass through.
    #[test]
    fn arrow_keys_pick_inside_a_group() {
        assert_eq!(arrow_target("right", Some(0), 4), Some(1));
        assert_eq!(arrow_target("down", Some(3), 4), Some(0));
        assert_eq!(arrow_target("left", Some(0), 4), Some(3));
        assert_eq!(arrow_target("up", Some(2), 4), Some(1));
        assert_eq!(arrow_target("home", Some(2), 4), Some(0));
        assert_eq!(arrow_target("end", Some(0), 4), Some(3));
        // Nothing chosen (a tunnel host that no longer exists): → takes the first, ← the last.
        assert_eq!(arrow_target("right", None, 4), Some(0));
        assert_eq!(arrow_target("left", None, 4), Some(3));
        assert_eq!(arrow_target("tab", Some(0), 4), None);
        assert_eq!(arrow_target("space", Some(0), 4), None);
        assert_eq!(arrow_target("right", None, 0), None);
    }

    /// The wiring behind the order: Tab and the workspace's FocusNextControl / FocusPrevControl both go through
    /// `move_focus`, nothing in the editor uses GPUI's window-wide `focus_next`, every control has its own stop
    /// (no implicit `tab_index` chips), and the scroll follows the focus.
    #[test]
    fn tab_goes_through_the_explicit_order() {
        let src = include_str!("session_editor.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        assert!(
            !code.contains("window.focus_next("),
            "focus_next walks the whole window"
        );
        assert!(
            !code.contains("window.focus_prev("),
            "focus_prev walks the whole window"
        );
        assert!(
            !code.contains("workspace::focusable("),
            "a control without an explicit stop"
        );
        assert!(code.contains("\"tab\" => self.move_focus(!k.modifiers.shift, window, cx)"));
        let flat: String = code.split_whitespace().collect();
        assert!(
            flat.contains("_:&crate::FocusNextControl,window,cx|{this.move_focus(true,window,cx)")
        );
        assert!(
            flat.contains("_:&crate::FocusPrevControl,window,cx|{this.move_focus(false,window,cx)")
        );
        let mv = &code[code.find("fn move_focus(").unwrap()..];
        let mv = &mv[..mv.find("\n    }\n").unwrap()];
        assert!(mv.contains("tab_order(&self.shape(cx))"));
        assert!(mv.contains("self.reveal(next, cx);"));
        // Environment is one group, not one stop per chip.
        let env = &code[code.find("fn env_chips(").unwrap()..];
        let env = &env[..env.find("\n    }\n").unwrap()];
        assert!(env.contains("self.choices(Group::Env, envs, items, cx)"));
    }

    /// Owner review 2026-11-30: every block of the scrolling body keeps its content height, else the column
    /// squeezes the settings page (it had only `min_h(200)`) and the wheel has nothing to scroll.
    #[test]
    fn body_blocks_never_shrink() {
        let src = include_str!("session_editor.rs");
        let start = src.find(".id(\"ed-body\")").unwrap();
        let end = start + src[start..].find("// Footer").unwrap();
        let body = &src[start..end];
        assert!(src.contains("self.body_scroll.wrap_in("));
        assert_eq!(
            body.matches(".child(\n").count(),
            body.matches(".flex_none()").count(),
            "{body}"
        );
    }

    /// BUG-269: an ordinary button is translated; the same button of a safety question stays English until reviewed.
    #[test]
    fn ordinary_buttons_are_translated_and_questions_wait_for_review() {
        use myxterm_l10n::{Lang, with_lang};
        for lang in Lang::SHIPPED.into_iter().filter(|l| *l != Lang::En) {
            let (save, connect) = with_lang(lang, || save_labels(false));
            assert!(save != "Save" && connect != "Save & connect", "{lang:?}");
        }
        assert_eq!(
            with_lang(Lang::Ru, || save_labels(false)),
            ("Сохранить", "Сохранить и подключиться")
        );
    }

    /// S13.02 (BUG-044): removing PROD from a session is a deliberate two-step Save (UI_SPEC §5), and the editor
    /// says so: the first Save only asks, names the change, and turns the buttons into "Confirm save" /
    /// "Confirm & connect"; the second Save of the same change applies it; any edit in between asks again.
    #[test]
    fn removing_prod_takes_a_visible_second_save() {
        let mut old = myxterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.environment = None;
        let risky = risky_changes(&old, &new, false);
        assert_eq!(risky, vec!["environment: prod → (none)".to_string()]);
        // First Save: nothing shown yet, so it asks.
        assert!(needs_confirm(&risky, None));
        assert_eq!(save_labels(false), ("Save", "Save & connect"));
        // While it asks, the buttons and the footer say the next press applies it.
        assert_eq!(save_labels(true), ("Confirm save", "Confirm & connect"));
        let text = confirm_text(&risky);
        assert!(
            text.starts_with("Removes the PROD mark: environment: prod → (none)."),
            "{text}"
        );
        assert!(text.contains("Nothing is saved yet"), "{text}");
        assert!(text.contains("Confirm save"), "{text}");
        // Second Save of the same change: applied.
        assert!(!needs_confirm(&risky, Some(&risky)));
        // Picking another environment in between: asks again, with the new change.
        new.environment = Some("lab".into());
        let other = risky_changes(&old, &new, false);
        assert!(needs_confirm(&other, Some(&risky)));
        // A custom label is not PROD either.
        new.environment = Some("Acme DR".into());
        assert_eq!(
            risky_changes(&old, &new, false),
            vec!["environment: prod → Acme DR".to_string()]
        );
        // Non-environment PROD changes keep the general wording.
        let mut moved = old.clone();
        moved.host = "192.0.2.9".into();
        let r = risky_changes(&old, &moved, false);
        assert!(confirm_text(&r).starts_with("Changes a PROD session: host:"));
        // Nothing risky (or a non-PROD session): one Save applies.
        assert!(!needs_confirm(&[], None));
        let mut lab = old.clone();
        lab.environment = Some("lab".into());
        let mut none = lab.clone();
        none.environment = None;
        assert!(risky_changes(&lab, &none, false).is_empty());
    }

    /// #346: allowing legacy algorithms on a PROD session is confirmed, naming only the switches newly turned on;
    /// turning them off is not a widening.
    #[test]
    fn prod_legacy_algorithms_need_confirmation_and_are_tab_stops() {
        // The website's form; what the store's leaves out: the_store_forms_tab_order_has_only_what_it_shows.
        let tab_order = |s: &Shape| order_in(false, s);
        let mut old = myxterm_sessions::entry("sw", "192.0.2.9", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.ssh.legacy.hmac_sha1 = true;
        assert_eq!(
            risky_changes(&old, &new, false),
            vec!["legacy algorithms allowed: hmac-sha1".to_string()]
        );
        new.ssh.legacy.sha1_kex = true;
        let r = risky_changes(&new, &new, false);
        assert!(r.is_empty(), "{r:?}");
        assert!(
            risky_changes(&new, &old, false).is_empty(),
            "turning them off"
        );
        let mut s = new_shape(Kind::Ssh);
        s.page = Page::Advanced;
        let o = tab_order(&s);
        let at = |c: Check| {
            o.iter()
                .position(|x| *x == Stop::Check(c))
                .expect("a Tab stop")
        };
        assert!(at(Check::Engine) < at(Check::LegacyKex));
        assert!(at(Check::LegacyKex) < at(Check::LegacyRsaSig));
    }

    /// Issue #335 (M6.1, M6.3, M6.7): a forward with `allow-network` needs a second Save on this computer until it is
    /// allowed here (an imported session's included); a PROD session's forwards are part of its confirmation; the
    /// field is a Tab stop after "Open Files automatically".
    #[test]
    fn network_forwards_are_confirmed_on_this_computer_and_prod_forwards_are_risky() {
        let mut new = myxterm_sessions::entry("web", "192.0.2.7", Some("ops"), None);
        new.id = "s1".into();
        new.ssh.forwards = myxterm_sessions::parse_forward_lines(
            "L 8080 db:5432; R 0.0.0.0:9000 localhost:3000 allow-network",
        )
        .unwrap();
        let mut consent = crate::session_forwards::Consent::default();
        let r = new_network_listeners(&new, &consent);
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].contains("R 0.0.0.0:9000") && r[0].contains("network"));
        consent.set_session("s1", &new.ssh.forwards);
        assert!(new_network_listeners(&new, &consent).is_empty());
        // Another session with the same rules (an import) is not allowed by this one's record.
        new.id = "s2".into();
        assert_eq!(new_network_listeners(&new, &consent).len(), 1);
        // PROD: changing the forwards is confirmed like the host.
        let mut old = new.clone();
        old.environment = Some("prod".into());
        let mut changed = old.clone();
        changed.ssh.forwards.pop();
        let r = risky_changes(&old, &changed, false);
        assert!(r.iter().any(|l| l.starts_with("forwards:")), "{r:?}");
        assert!(risky_changes(&old, &old, false).is_empty());
        let mut s = new_shape(Kind::Ssh);
        s.page = Page::Advanced;
        let o = tab_order(&s);
        let at = |x: Stop| o.iter().position(|y| *y == x).expect("a Tab stop");
        assert_eq!(
            at(Stop::Field(Field::Forwards)),
            at(Stop::Group(Group::FilesAuto)) + 1
        );
    }

    #[test]
    fn prod_edits_that_change_the_target_need_confirmation() {
        let mut old = myxterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.notes = Some("renamed rack".into());
        new.name = "fw-renamed".into();
        assert!(
            risky_changes(&old, &new, false).is_empty(),
            "cosmetic edits pass"
        );
        new.host = "192.0.2.2".into();
        new.environment = Some("lab".into());
        new.ssh.agent_forwarding = true;
        let r = risky_changes(&old, &new, false);
        assert_eq!(r.len(), 3, "{r:?}");
        assert!(r[0].starts_with("host: 192.0.2.1 → 192.0.2.2"));
        let mut x = old.clone();
        x.ssh.x11 = true;
        assert!(
            risky_changes(&old, &x, false).is_empty(),
            "untrusted X11 isn't a widening worth a second Save"
        );
        x.ssh.x11_trusted = true;
        assert_eq!(
            risky_changes(&old, &x, false),
            vec!["X11 forwarding: off → trusted".to_string()]
        );
        let mut own = old.clone();
        own.ssh.x11 = true;
        own.ssh.x11_own = Some(myxterm_sessions::OwnXServer::Limited);
        assert_eq!(
            risky_changes(&old, &own, false),
            vec!["MyXterm's own X server: off → limited".to_string()]
        );
        assert!(
            risky_changes(&old, &new, true).is_empty(),
            "new sessions have nothing to diff"
        );
        old.environment = Some("lab".into());
        assert!(
            risky_changes(&old, &new, false).is_empty(),
            "non-PROD sessions edit freely"
        );
    }

    #[test]
    fn prod_proxy_changes_need_confirmation() {
        let mut old = myxterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.ssh.proxy = Some(Proxy {
            kind: ProxyKind::Socks5,
            host: "proxy.corp".into(),
            port: 1080,
            username: None,
            credential: None,
        });
        assert_eq!(
            risky_changes(&old, &new, false),
            vec!["proxy: (none) → socks5 proxy.corp:1080".to_string()]
        );
        new.ssh.proxy = None;
        new.ssh.proxy_command = vec!["aws".into(), "ssm".into(), "start-session".into()];
        let r = risky_changes(&old, &new, false);
        assert_eq!(r, vec!["proxy: (none) → aws ssm start-session".to_string()]);
    }

    /// APP-111: the list of risky PROD changes is a diff in English whatever the language (the editor compares it as
    /// text, and the confirmation names what changes in the words an audit log would use); only the sentence around
    /// it is translated, and the PROD notes of the form are safety text.
    #[test]
    fn the_risky_change_list_stays_english_in_every_language() {
        let mut old = myxterm_sessions::entry("core console", "", None, None);
        old.kind = Kind::Serial;
        old.serial.port = "/dev/cu.usbserial-1".into();
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.serial.port = "/dev/cu.usbserial-2".into();
        let english = risky_changes(&old, &new, false);
        myxterm_l10n::with_lang(myxterm_l10n::Lang::Pseudo, || {
            assert_eq!(risky_changes(&old, &new, false), english);
            let text = confirm_text(&english);
            assert!(
                text.contains("serial port: /dev/cu.usbserial-1 \u{2192} /dev/cu.usbserial-2"),
                "{text}"
            );
            assert!(!text.starts_with("Changes a PROD session"), "{text}");
            assert_ne!(save_labels(true).0, "Confirm save");
        });
        assert!(confirm_text(&english).starts_with("Changes a PROD session: serial port:"));
    }

    #[test]
    fn prod_serial_port_and_type_changes_need_confirmation() {
        let mut old = myxterm_sessions::entry("core console", "", None, None);
        old.kind = Kind::Serial;
        old.serial.port = "/dev/cu.usbserial-1".into();
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.serial.port = "/dev/cu.usbserial-2".into();
        let r = risky_changes(&old, &new, false);
        assert_eq!(
            r,
            ["serial port: /dev/cu.usbserial-1 → /dev/cu.usbserial-2"]
        );
        new.serial.port = old.serial.port.clone();
        new.kind = Kind::Telnet;
        assert_eq!(risky_changes(&old, &new, false), ["type: Serial → Telnet"]);
    }

    /// SESSION_LOGGING_R1 M8: on PROD, turning automatic logging off or moving or renaming the log is a risky change.
    #[test]
    fn prod_log_changes_need_confirmation() {
        let mut old = myxterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        old.environment = Some("prod".into());
        let mut new = old.clone();
        new.log.format = Some(LogFormat::Raw);
        new.log.timestamps = Some(LogStamps::Utc);
        new.log.mode = LogMode::Always;
        assert!(
            risky_changes(&old, &new, false).is_empty(),
            "more logging is not risky"
        );
        new.log.mode = LogMode::Never;
        new.log.folder = Some("Elsewhere".into());
        new.log.template = Some("{host}.log".into());
        new.log.if_exists = Some(LogIfExists::Append);
        let r = risky_changes(&old, &new, false);
        assert_eq!(r.len(), 4, "{r:?}");
        assert!(
            r[0].starts_with("log automatically: app setting → never"),
            "{r:?}"
        );
        assert!(
            r.iter()
                .any(|x| x == "log folder: (app setting) → Elsewhere"),
            "{r:?}"
        );
        assert!(
            r.iter()
                .any(|x| x == "if the log exists: (app setting) → append"),
            "{r:?}"
        );
        old.environment = None;
        assert!(risky_changes(&old, &new, false).is_empty());
    }
}

/// MCP-001: "Notes for AI agents" shows only for SSH with agents on, sits after Notes in the Tab order, and Save
/// writes it only where it shows (off, what is stored stays).
#[cfg(test)]
mod agent_notes_ui_tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn open(
        cx: &mut TestAppContext,
        allowed: bool,
    ) -> (Entity<SessionEditor>, &mut VisualTestContext) {
        let mut e = myxterm_sessions::entry("web", "192.0.2.1", Some("admin"), None);
        e.agent_notes = Some("stored".into());
        let (ed, cx) = cx.add_window_view(|window, cx| {
            let mut ed =
                SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx);
            ed.set_agent_notes_allowed(allowed);
            ed.page = Page::Bookmark;
            ed
        });
        cx.run_until_parked();
        (ed, cx)
    }

    #[gpui::test]
    fn shown_with_agents_on_and_saved_from_the_field(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, true);
        let order = ed.read_with(cx, |ed, cx| tab_order(&ed.shape(cx)));
        let notes = order
            .iter()
            .position(|s| *s == Stop::from(Field::Notes))
            .unwrap();
        assert_eq!(order.get(notes + 1), Some(&Stop::from(Field::AgentNotes)));
        ed.update(cx, |ed, cx| {
            ed.agent_notes
                .update(cx, |i, cx| i.set_text("restart with systemctl", cx))
        });
        let e = ed.read_with(cx, |ed, cx| ed.build(cx)).unwrap();
        assert_eq!(e.agent_notes.as_deref(), Some("restart with systemctl"));
        assert_eq!(e.notes, None, "never the ordinary notes");
    }

    #[gpui::test]
    fn hidden_with_agents_off_and_what_is_stored_stays(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, false);
        let order = ed.read_with(cx, |ed, cx| tab_order(&ed.shape(cx)));
        assert!(!order.contains(&Stop::from(Field::AgentNotes)));
        let e = ed.read_with(cx, |ed, cx| ed.build(cx)).unwrap();
        assert_eq!(e.agent_notes.as_deref(), Some("stored"));
    }
}

/// SSH-006: the session's own certificate file.
#[cfg(test)]
mod certificate_tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn the_certificate_file_is_shown_kept_and_cleared(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("web", "192.0.2.1", Some("admin"), None);
        e.ssh.certificate_file = Some("~/certs/work-cert.pub".into());
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        let built = ed.read_with(cx, |ed, cx| ed.build(cx)).unwrap();
        assert_eq!(built.ssh.certificate_file, e.ssh.certificate_file);
        ed.update(cx, |ed, cx| {
            ed.certificate.update(cx, |i, cx| i.set_text(" ", cx))
        });
        let built = ed.read_with(cx, |ed, cx| ed.build(cx)).unwrap();
        assert_eq!(built.ssh.certificate_file, None);
    }
}

/// Issue #456 in the real editor: the list of shells and a typed path, by keyboard, and what Save keeps.
// Paths of this shape are absolute on Unix only.
#[cfg(all(test, unix))]
mod shell_ui_tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn open<'a>(
        cx: &'a mut TestAppContext,
        shell: Option<&str>,
        gone: bool,
    ) -> (Entity<SessionEditor>, &'a mut VisualTestContext) {
        let e = Entry {
            kind: Kind::Local,
            name: "mine".into(),
            shell: shell.map(Into::into),
            ..Entry::default()
        };
        let (ed, cx) = cx.add_window_view(|window, cx| {
            let mut ed =
                SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx);
            // This computer's shells must not decide the test.
            ed._shell_scan = None;
            ed
        });
        let profile = |name: &str, path: &str| crate::shells::Profile {
            name: name.into(),
            path: path.into(),
            wsl_distro: None,
        };
        let mut found: Vec<_> = (0..30)
            .map(|i| profile(&format!("sh{i}"), &format!("/opt/s/sh{i}")))
            .collect();
        found.push(profile("tcsh", "/opt/s/tcsh"));
        ed.update(cx, |e, cx| e.shells_found(found, gone, cx));
        cx.run_until_parked();
        (ed, cx)
    }

    fn saved(
        ed: &Entity<SessionEditor>,
        cx: &mut VisualTestContext,
    ) -> Result<Option<String>, String> {
        cx.update(|_, cx| ed.read(cx).build(cx)).map(|e| e.shell)
    }

    fn focus(ed: &Entity<SessionEditor>, stop: Stop, cx: &mut VisualTestContext) {
        let h = ed
            .read_with(cx, |e, cx| e.stop_handle(stop, cx))
            .expect("handle");
        cx.update(|window, cx| window.focus(&h, cx));
        cx.run_until_parked();
    }

    #[test]
    fn an_address_in_the_host_field_is_taken_apart() {
        let of = |t: &str| typed_address(t).map(|a| (a.user, a.host, a.port));
        let some = |u: Option<&str>, h: &str, p| Some((u.map(str::to_owned), h.to_owned(), p));
        assert_eq!(of("web-1.example"), None);
        assert_eq!(of("2001:db8::1"), None);
        assert_eq!(
            of(" ops@web-1:2222 "),
            some(Some("ops"), "web-1", Some(2222))
        );
        assert_eq!(of("web-1:22"), some(None, "web-1", Some(22)));
        assert_eq!(of("ssh://ops@web-1/"), some(Some("ops"), "web-1", None));
        assert_eq!(
            of("ops@[2001:db8::1]:22"),
            some(Some("ops"), "2001:db8::1", Some(22))
        );
        assert_eq!(of("[2001:db8::1]"), some(None, "2001:db8::1", None));
        for t in [
            "",
            "@web-1",
            "web-1:",
            "web-1:0",
            "web-1:70000",
            "a@b@web-1",
            "-x@web-1",
            "ops@",
            "web-1:22:33@",
        ] {
            assert_eq!(of(t), None, "{t}");
        }
    }

    #[gpui::test]
    fn a_pasted_address_fills_host_user_and_port(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None, false);
        // Leaving a field is only said in the active window.
        cx.update(|window, _| window.activate_window());
        ed.update(cx, |e, cx| e.set_kind(Kind::Ssh, cx));
        cx.run_until_parked();
        let fields = |cx: &mut VisualTestContext| {
            ed.read_with(cx, |e, cx| {
                [&e.host, &e.user, &e.port].map(|f| f.read(cx).text())
            })
        };
        focus(&ed, Field::Host.into(), cx);
        cx.simulate_input("ops@web-1.example:2222");
        assert_eq!(
            fields(cx)[0],
            "ops@web-1.example:2222",
            "not while it is typed"
        );
        focus(&ed, Field::Name.into(), cx);
        assert_eq!(fields(cx), ["web-1.example", "ops", "2222"]);

        // Another name or port that is there already is never replaced, and Save says that the host can't be used.
        let host = ed.read_with(cx, |e, _| e.host.clone());
        host.update(cx, |f, cx| f.set_text("root@web-1.example", cx));
        focus(&ed, Field::Host.into(), cx);
        focus(&ed, Field::Name.into(), cx);
        assert_eq!(fields(cx), ["root@web-1.example", "ops", "2222"]);
        ed.update(cx, |e, cx| e.save(false, cx));
        cx.run_until_parked();
        assert!(ed.read_with(cx, |e, _| e.error.is_some()));

        // Enter in the host field: taken apart first, then saved.
        host.update(cx, |f, cx| f.set_text("ops@db-1.example", cx));
        cx.run_until_parked();
        let saved = std::rc::Rc::new(std::cell::RefCell::new(None));
        let seen = saved.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&ed, move |_, ev: &EditorEvent, _| {
                if let EditorEvent::Save { entry, .. } = ev {
                    *seen.borrow_mut() = Some((entry.host.clone(), entry.user.clone(), entry.port));
                }
            })
        });
        ed.update(cx, |e, cx| e.save(false, cx));
        cx.run_until_parked();
        assert_eq!(
            saved.borrow_mut().take(),
            Some(("db-1.example".into(), Some("ops".into()), Some(2222)))
        );
    }

    #[gpui::test]
    fn a_shell_is_found_by_typing_or_its_path_is_typed(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None, false);
        assert_eq!(saved(&ed, cx), Ok(None), "the default");
        // The 31st shell is there too (24 were shown before).
        focus(&ed, Stop::Button(Button::Shell), cx);
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        cx.simulate_input("tcsh");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(ed.read_with(cx, |e, _| e.shell_menu.is_none()));
        assert_eq!(saved(&ed, cx), Ok(Some("/opt/s/tcsh".into())));

        // Another shell: the keyboard goes to its path, which starts from the last one.
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        cx.simulate_keystrokes("end enter");
        cx.run_until_parked();
        let field = ed.read_with(cx, |e, cx| e.stop_handle(Field::ShellPath.into(), cx));
        assert!(cx.update(|window, _| field.expect("handle").is_focused(window)));
        assert_eq!(saved(&ed, cx), Ok(Some("/opt/s/tcsh".into())));
        cx.simulate_input("-6");
        assert_eq!(saved(&ed, cx), Ok(Some("/opt/s/tcsh-6".into())));
        let path = ed.read_with(cx, |e, _| e.shell_path.clone());
        path.update(cx, |i, cx| i.set_text("fish", cx));
        assert!(saved(&ed, cx).is_err(), "not a full path");
        path.update(cx, |i, cx| i.set_text(" ", cx));
        assert!(saved(&ed, cx).is_err(), "empty is not the default");

        // Escape changes nothing and keeps the editor open; the default takes the path away.
        focus(&ed, Stop::Button(Button::Shell), cx);
        cx.simulate_keystrokes("down escape");
        cx.run_until_parked();
        assert!(ed.read_with(cx, |e, _| e.shell_other && e.shell_menu.is_none()));
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        cx.simulate_keystrokes("home enter");
        cx.run_until_parked();
        assert_eq!(saved(&ed, cx), Ok(None));
    }

    #[gpui::test]
    fn a_saved_shell_the_list_lacks_is_kept(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, Some("/home/me/bin/xsh"), true);
        assert!(ed.read_with(cx, |e, _| e.shell_other && e.shell_gone));
        assert_eq!(saved(&ed, cx), Ok(Some("/home/me/bin/xsh".into())));
        let (ed, cx) = open(cx, Some("/opt/s/tcsh"), false);
        assert!(!ed.read_with(cx, |e, _| e.shell_other), "a listed one");
        assert_eq!(saved(&ed, cx), Ok(Some("/opt/s/tcsh".into())));
    }

    /// TOOL-105: MyXterm's own shell is a word, not a path. On a computer without it the choice stays as it is, and
    /// "Another shell" doesn't start from it.
    #[gpui::test]
    fn the_unix_shell_is_kept_where_there_is_none(cx: &mut TestAppContext) {
        let own = myxterm_unix_shell::SAVED_AS;
        let (ed, cx) = open(cx, Some(own), true);
        assert!(!ed.read_with(cx, |e, _| e.shell_other || e.shell_gone));
        assert_eq!(saved(&ed, cx), Ok(Some(own.into())));
        ed.update(cx, |e, cx| e.pick_shell("other", cx));
        assert!(saved(&ed, cx).is_err(), "no path yet");
        ed.update(cx, |e, cx| e.pick_shell(own, cx));
        assert_eq!(saved(&ed, cx), Ok(Some(own.into())));
    }
}

/// SESS-002 in the real editor: the "Custom…" chip and its name field by keyboard, and what Save keeps.
#[cfg(test)]
mod env_custom_ui_tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn open<'a>(
        cx: &'a mut TestAppContext,
        env: Option<&str>,
    ) -> (Entity<SessionEditor>, &'a mut VisualTestContext) {
        let mut e = myxterm_sessions::entry("fw", "192.0.2.1", Some("admin"), None);
        e.environment = env.map(str::to_string);
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (ed, cx)
    }

    fn focused(ed: &Entity<SessionEditor>, stop: Stop, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            ed.read(cx)
                .stop_handle(stop, cx)
                .is_some_and(|h| h.is_focused(window))
        })
    }

    fn focus(ed: &Entity<SessionEditor>, stop: Stop, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let h = ed.read(cx).stop_handle(stop, cx).expect("a stop");
            window.focus(&h, cx);
        });
        cx.run_until_parked();
    }

    fn saved_env(ed: &Entity<SessionEditor>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| ed.read(cx).build(cx))
            .expect("the form is valid")
            .environment
    }

    /// Review VNC-VIEW-R1 round 2, E1: Require TLS is offered only where the MyXterm tab can open the session.
    #[gpui::test]
    fn require_tls_shows_only_where_the_tab_opens_the_session(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("vnc", "192.0.2.9", None, None);
        e.kind = Kind::Vnc;
        e.environment = Some("prod".into());
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.run_until_parked();
        let shows = |ed: &Entity<SessionEditor>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let s = ed.read(cx).shape(cx);
                tab_order(&s).contains(&Stop::Check(Check::RequireTls))
            })
        };
        assert!(
            !shows(&ed, cx),
            "the system app (default setting) decides its own encryption"
        );
        ed.update(cx, |e, cx| {
            e.set_vnc_tab_possible(true);
            cx.notify();
        });
        assert!(shows(&ed, cx));
        ed.update(cx, |e, _| e.embed = Some(false));
        assert!(!shows(&ed, cx), "Open in: System app");
        assert!(
            !cx.update(|_, cx| ed.read(cx).tls_forget_shown(cx)),
            "never for a saved PROD session"
        );
    }

    /// TERM-109: a serial session has the page too, and its own bell is saved only when it is chosen.
    #[gpui::test]
    fn a_session_picks_its_own_bell(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("console", "", None, None);
        e.kind = Kind::Serial;
        e.serial.port = if cfg!(windows) {
            "COM3"
        } else {
            "/dev/ttyUSB0"
        }
        .into();
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        ed.update(cx, |e, cx| {
            e.page = Page::Terminal;
            cx.notify();
        });
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| ed.read(cx).build(cx))
                .expect("the form is valid")
                .terminal
        };
        assert!(saved(cx).is_default());
        // TERM-104: numbers with a limit; 0 is nothing.
        let type_in = |f: Field, text: &str, cx: &mut VisualTestContext| {
            ed.update(cx, |e, cx| {
                e.entity(f)
                    .expect("shown")
                    .clone()
                    .update(cx, |i, cx| i.set_text(text, cx))
            });
        };
        type_in(Field::PasteLine, "250", cx);
        type_in(Field::PasteBlock, "0", cx);
        type_in(Field::PastePause, "10001", cx);
        let err = cx
            .update(|_, cx| ed.read(cx).build(cx))
            .expect_err("too long");
        assert_eq!(err, "Pause after them (ms): at most 10000");
        type_in(Field::PastePause, "", cx);
        assert_eq!(
            (saved(cx).paste_line_ms, saved(cx).paste_block),
            (Some(250), None)
        );
        type_in(Field::PasteLine, "", cx);
        focus(&ed, Stop::Group(Group::Bell), cx);
        cx.simulate_keystrokes("right");
        assert_eq!(saved(cx).bell, Some(BellMode::Off));
        cx.simulate_keystrokes("end");
        assert_eq!(saved(cx).bell, Some(BellMode::Sound));
        cx.simulate_keystrokes("home");
        assert!(saved(cx).is_default());
    }

    /// APP-123: a session's own picture: as in Settings, none, or a file, with its size and strength.
    #[gpui::test]
    fn a_session_picks_its_own_picture(cx: &mut TestAppContext) {
        let e = myxterm_sessions::entry("sw1", "192.0.2.7", None, None);
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        ed.update(cx, |e, cx| {
            e.page = Page::Terminal;
            cx.notify();
        });
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| ed.read(cx).build(cx))
                .map(|e| e.terminal.picture)
        };
        assert_eq!(saved(cx), Ok(None));
        focus(&ed, Stop::Group(Group::Picture), cx);
        cx.simulate_keystrokes("right");
        assert_eq!(saved(cx), Ok(Some(Picture::default())), "none here");
        cx.simulate_keystrokes("right");
        assert!(saved(cx).is_err(), "no file yet");
        let file = std::env::temp_dir().join("myxterm-no-such-picture.png");
        let file = file.display().to_string();
        ed.update(cx, |e, cx| {
            e.picture.file = file.clone();
            cx.notify();
        });
        cx.run_until_parked();
        focus(&ed, Stop::Group(Group::PictureFit), cx);
        cx.simulate_keystrokes("end");
        focus(&ed, Stop::Group(Group::PictureStrength), cx);
        cx.simulate_keystrokes("home");
        let own = saved(cx).expect("valid").expect("own");
        assert_eq!(own.file, file);
        assert_eq!(own.fit, crate::term_picture::Fit::Tile);
        assert_eq!(own.strength, crate::term_picture::Strength::Faint);
        focus(&ed, Stop::Group(Group::Picture), cx);
        cx.simulate_keystrokes("home");
        assert_eq!(saved(cx), Ok(None));
    }

    /// Issue #330: Edit session > Terminal > Background tint: Follow environment by default; None is saved in the
    /// session's look, picked with the arrow keys, and Follow clears it again.
    #[gpui::test]
    fn background_tint_none_is_picked_and_saved(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, Some("prod"));
        ed.update(cx, |e, cx| {
            e.page = Page::Terminal;
            cx.notify();
        });
        cx.run_until_parked();
        let saved = |ed: &Entity<SessionEditor>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| ed.read(cx).build(cx))
                .expect("the form is valid")
                .look
        };
        assert!(saved(&ed, cx).is_empty(), "nothing written by default");
        focus(&ed, Stop::Group(Group::Tint), cx);
        cx.simulate_keystrokes("right");
        assert!(saved(&ed, cx).tint_off());
        cx.simulate_keystrokes("left");
        assert!(saved(&ed, cx).is_empty());
        // Issue #442: the session's own colours.
        focus(&ed, Stop::Group(Group::Tint), cx);
        cx.simulate_keystrokes("end");
        let set = |f: Field, text: &str, cx: &mut VisualTestContext| {
            let input = ed.read_with(cx, |e, _| e.entity(f).expect("field").clone());
            input.update(cx, |i, cx| i.set_text(text, cx));
        };
        set(Field::TintColour, "3366ff", cx);
        set(Field::CursorColour, " #00FF00 ", cx);
        let look = saved(&ed, cx);
        assert_eq!(
            (look.tint_off(), look.background(), look.cursor()),
            (false, Some(0x3366FF), Some(0x00FF00))
        );
        set(Field::CursorColour, "green", cx);
        assert!(
            cx.update(|_, cx| ed.read(cx).build(cx)).is_err(),
            "said, not dropped"
        );
        set(Field::CursorColour, "", cx);
        focus(&ed, Stop::Group(Group::Tint), cx);
        cx.simulate_keystrokes("home");
        assert!(saved(&ed, cx).is_empty(), "all cleared");
    }

    /// "Sign in with" and the proxy's password list every saved login, with a search.
    #[gpui::test]
    fn a_login_is_chosen_from_a_list_of_all(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        ed.update(cx, |e, cx| {
            e.credentials = (0..40)
                .map(|i| (format!("c-{i}"), format!("ops@web{i}")))
                .collect();
            e.host.update(cx, |h, cx| h.set_text("192.0.2.1", cx));
            (e.engine, e.page) = (Engine::Builtin, Page::Network);
            e.proxy_mode = ProxyMode::Socks5;
            e.proxy_host.update(cx, |h, cx| h.set_text("192.0.2.2", cx));
            cx.notify();
        });
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            let e = cx.update(|_, cx| ed.read(cx).build(cx)).expect("valid");
            (e.credential, e.ssh.proxy.expect("a proxy").credential)
        };
        let open = |cx: &mut VisualTestContext| ed.read_with(cx, |e, _| e.login_list.is_some());
        let choose = |which: Button, search: &str, key: &str, cx: &mut VisualTestContext| {
            focus(&ed, Stop::Button(which), cx);
            cx.simulate_keystrokes("down");
            cx.run_until_parked();
            assert!(open(cx), "Down opens it");
            cx.simulate_input(search);
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert!(!open(cx));
            assert!(focused(&ed, Stop::Button(which), cx), "back on its button");
        };
        choose(Button::SignIn, "web39", "enter", cx);
        assert_eq!(saved(cx), (Some("c-39".into()), None), "the last of 40");
        choose(Button::ProxyCred, "web17", "enter", cx);
        let both = (Some("c-39".into()), Some("c-17".into()));
        assert_eq!(saved(cx), both);
        choose(Button::SignIn, "web3", "escape", cx);
        assert_eq!(saved(cx), both, "Escape changes nothing");
        // The first row means no login.
        choose(Button::SignIn, "keys", "enter", cx);
        assert_eq!(saved(cx), (None, Some("c-17".into())));
        choose(Button::ProxyCred, "no pass", "enter", cx);
        assert_eq!(saved(cx), (None, None));
        // A click on its button opens it, and the next one closes it.
        for opens in [true, false, true] {
            let at = cx.debug_bounds("se-login").expect("drawn").center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
            assert_eq!(open(cx), opens);
        }
    }

    /// Issue #343: Edit session > Bookmark > Icon opens a searchable list from the keyboard; the pick is saved in the
    /// session's look, the keyboard goes back to the button, and "Connection type (default)" clears it again.
    #[gpui::test]
    fn the_icon_is_picked_from_the_keyboard_and_saved(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        ed.update(cx, |e, cx| {
            e.page = Page::Bookmark;
            cx.notify();
        });
        cx.run_until_parked();
        let saved = |ed: &Entity<SessionEditor>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| ed.read(cx).build(cx))
                .expect("the form is valid")
                .look
        };
        assert!(saved(&ed, cx).is_empty(), "nothing written by default");
        focus(&ed, Stop::Button(Button::Icon), cx);
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert!(
            ed.read_with(cx, |e, _| e.icon_picker.is_some()),
            "Down opens the list"
        );
        cx.simulate_input("fw");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(ed.read_with(cx, |e, _| e.icon_picker.is_none()));
        assert_eq!(
            saved(&ed, cx).session_icon(),
            Some(myxterm_sessions::icon::SessionIcon::Firewall)
        );
        let button = ed.read_with(cx, |e, cx| e.stop_handle(Stop::Button(Button::Icon), cx));
        assert!(
            cx.update(|window, _| button.expect("handle").is_focused(window)),
            "the keyboard is back on the button"
        );
        // Esc closes the list without a change and without closing the editor.
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(ed.read_with(cx, |e, _| e.icon_picker.is_none()));
        assert_eq!(
            saved(&ed, cx).session_icon(),
            Some(myxterm_sessions::icon::SessionIcon::Firewall)
        );
        // Back to the default: the look is empty again.
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        cx.simulate_keystrokes("home enter");
        cx.run_until_parked();
        assert!(saved(&ed, cx).is_empty());
    }

    #[test]
    fn an_own_icon_is_added_in_the_form() {
        crate::workspace::hosts_ui_tests::in_profile(
            "session_editor::env_custom_ui_tests::own_icon_child",
        );
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by an_own_icon_is_added_in_the_form"]
    fn own_icon_child(cx: &mut TestAppContext) {
        use crate::own_icons::tests::file;
        let (ed, cx) = open(cx, None);
        cx.update(|_, cx| crate::text_input::bind_keys(cx));
        ed.update(cx, |e, cx| {
            e.page = Page::Bookmark;
            cx.notify();
        });
        cx.run_until_parked();
        let mut add = |file: std::path::PathBuf| {
            focus(&ed, Stop::Button(Button::Icon), cx);
            cx.simulate_keystrokes("down");
            cx.run_until_parked();
            cx.simulate_input("own");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            cx.simulate_path_prompt_response(|_| Some(vec![file]));
            cx.run_until_parked();
            let look = cx
                .update(|_, cx| ed.read(cx).build(cx))
                .expect("the form is valid")
                .look;
            (look.own_icon(), ed.read_with(cx, |e, _| e.error.clone()))
        };
        let (own, error) = add(file("mine.png", 90, 90, [200, 30, 40, 255]));
        let own = own.expect("in the form");
        assert_eq!(error, None);
        assert_eq!(crate::own_icons::name(own).as_deref(), Some("mine"));
        // Something that is no picture: the reason is shown, the icon stays.
        let (same, error) = add(std::env::current_exe().expect("a file"));
        assert_eq!(same, Some(own));
        assert!(error.is_some());
        // Removed in the form's own list: the list stays open, and the form keeps the number, as saved sessions do.
        ed.update(cx, |e, _| {
            let uses = std::rc::Rc::new(move |i, _: &_| (usize::from(i == own), 0));
            e.set_icon_uses(uses, std::rc::Rc::new(|_, _| ()))
        });
        focus(&ed, Stop::Button(Button::Icon), cx);
        cx.simulate_keystrokes("down delete");
        cx.run_until_parked();
        let asked = ed.read_with(cx, |e, cx| {
            let (list, _) = e.icon_picker.as_ref().expect("open");
            list.read(cx).asked().map(str::to_string)
        });
        assert!(asked.expect("asked").contains("In use: 1 session."));
        cx.simulate_keystrokes("tab enter");
        cx.run_until_parked();
        assert!(!crate::own_icons::known(own));
        assert!(ed.read_with(cx, |e, _| e.icon_picker.is_some()));
        let look = cx
            .update(|_, cx| ed.read(cx).build(cx))
            .expect("valid")
            .look;
        assert_eq!(look.own_icon(), Some(own));
    }

    /// An icon id this build doesn't draw (a newer MyXterm's) is kept when the session is saved unchanged.
    #[gpui::test]
    fn an_unknown_icon_is_kept_on_save(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        ed.update(cx, |e, _| e.icon = Some("satellite".into()));
        let look = cx
            .update(|_, cx| ed.read(cx).build(cx))
            .expect("the form is valid")
            .look;
        assert_eq!(look.icon.as_deref(), Some("satellite"));
        assert_eq!(look.session_icon(), None);
    }

    /// Issue #292: Become root sets the remote command to `su -` or `sudo -i`; "No" clears only what it set.
    #[gpui::test]
    fn become_root_sets_the_remote_command(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        ed.update(cx, |e, cx| {
            // The platform's default engine: both run a remote command (the built-in one since issue #292's follow-up).
            e.page = Page::Advanced;
            cx.notify();
        });
        cx.run_until_parked();
        let saved = |ed: &Entity<SessionEditor>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| ed.read(cx).build(cx))
                .expect("the form is valid")
                .ssh
                .remote_command
        };
        assert_eq!(saved(&ed, cx), None);
        focus(&ed, Stop::Group(Group::Become), cx);
        cx.simulate_keystrokes("right");
        assert_eq!(saved(&ed, cx).as_deref(), Some("su -"));
        cx.simulate_keystrokes("right");
        assert_eq!(saved(&ed, cx).as_deref(), Some("sudo -i"));
        cx.simulate_keystrokes("home");
        assert_eq!(saved(&ed, cx), None, "No clears what Become root set");
        let field = ed.read_with(cx, |e, _| e.remote_cmd.clone());
        cx.update(|_, cx| field.update(cx, |t, cx| t.set_text("tmux attach", cx)));
        cx.simulate_keystrokes("end");
        assert_eq!(saved(&ed, cx).as_deref(), Some("sudo -i"));
        cx.update(|_, cx| field.update(cx, |t, cx| t.set_text("tmux attach", cx)));
        cx.run_until_parked();
        focus(&ed, Stop::Group(Group::Become), cx);
        cx.simulate_keystrokes("home");
        assert_eq!(
            saved(&ed, cx).as_deref(),
            Some("tmux attach"),
            "a custom command stays"
        );
    }

    /// SSH-103: the line in the editor is the session's list; what can't be sent is refused with the name, not the value.
    #[gpui::test]
    fn variables_for_the_server_are_one_line(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        let field = ed.read_with(cx, |e, _| e.send_env.clone());
        let mut build = |text: &str, builtin: bool| {
            cx.update(|_, cx| field.update(cx, |t, cx| t.set_text(text, cx)));
            ed.update(cx, |e, _| {
                e.engine = if builtin {
                    Engine::Builtin
                } else {
                    Engine::System
                }
            });
            cx.update(|_, cx| ed.read(cx).build(cx))
        };
        let good = "LANG=de_DE.UTF-8 'GREETING=hello there'";
        for builtin in [true, false] {
            let e = build(good, builtin).expect("valid");
            assert_eq!(e.ssh.env, ["LANG=de_DE.UTF-8", "GREETING=hello there"]);
            assert_eq!(connect::join_args(&e.ssh.env), good);
        }
        assert!(build("A=100%", true).is_ok());
        // `%` is the system client's limit; the App Store edition never uses that one.
        let system = (!crate::edition::STORE).then_some(("A=100%secret", false));
        for (text, builtin) in (system.into_iter()).chain([("A=1 'B", true), ("A", true)]) {
            let why = build(text, builtin).expect_err("refused");
            assert!(
                why.contains("environment variable") && !why.contains("secret"),
                "{why}"
            );
        }
    }

    /// Issue #288: RDP keep-alive is off for a new session, a chip saves the interval, Off clears it, and a session
    /// turned into VNC keeps it.
    #[gpui::test]
    fn rdp_keep_alive_is_picked_in_the_editor_and_saved(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("desk", "192.0.2.10", Some("admin"), None);
        e.kind = Kind::Rdp;
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let saved = |ed: &Entity<SessionEditor>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| ed.read(cx).build(cx))
                .expect("the form is valid")
                .desktop
                .keep_alive()
        };
        assert_eq!(saved(&ed, cx), None, "off by default");
        assert!(
            cx.update(|_, cx| tab_order(&ed.read(cx).shape(cx)))
                .contains(&Stop::Group(Group::KeepAlive))
        );
        focus(&ed, Stop::Group(Group::KeepAlive), cx);
        cx.simulate_keystrokes("right right right");
        assert_eq!(saved(&ed, cx), Some(9), "Off, 1, 4, 9");
        cx.simulate_keystrokes("end");
        assert_eq!(saved(&ed, cx), Some(29));
        cx.simulate_keystrokes("home");
        assert_eq!(saved(&ed, cx), None);
        ed.update(cx, |e, _| {
            e.keep_alive = Some(4);
            e.kind = Kind::Vnc;
            e.vnc_tab_possible = true;
        });
        assert_eq!(saved(&ed, cx), Some(4), "VNC has it too");
        assert!(
            cx.update(|_, cx| tab_order(&ed.read(cx).shape(cx)))
                .contains(&Stop::Group(Group::KeepAlive))
        );
    }

    /// Issue #422 and PROTO-114: the picture and the clipboard of a VNC session are picked with the keyboard and saved, for
    /// VNC only.
    #[gpui::test]
    fn vnc_picture_and_clipboard_are_picked_in_the_editor_and_saved(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("desk", "192.0.2.10", None, None);
        e.kind = Kind::Vnc;
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        ed.update(cx, |e, _| e.vnc_tab_possible = true);
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            let e = cx.update(|_, cx| ed.read(cx).build(cx)).expect("valid");
            let d = e.desktop;
            (d.fast_picture, d.clipboard, d.clipboard_on_click)
        };
        assert_eq!(saved(cx), (false, None, false));
        focus(&ed, Stop::Group(Group::VncPicture), cx);
        cx.simulate_keystrokes("right");
        focus(&ed, Stop::Group(Group::VncClipboard), cx);
        cx.simulate_keystrokes("right");
        assert_eq!(saved(cx), (true, Some(true), false));
        cx.simulate_keystrokes("right");
        assert_eq!(saved(cx), (true, Some(true), true));
        ed.update(cx, |e, _| e.kind = Kind::Rdp);
        assert_eq!(saved(cx), (false, None, false), "not for RDP");
        ed.update(cx, |e, _| e.kind = Kind::Vnc);
        cx.run_until_parked();
        focus(&ed, Stop::Group(Group::VncClipboard), cx);
        cx.simulate_keystrokes("right");
        assert_eq!(saved(cx), (true, Some(false), false));
    }

    /// Issue #354: a session's own answer to "sharp picture" is picked and saved, for RDP only.
    #[gpui::test]
    fn rdp_sharp_picture_is_picked_in_the_editor_and_saved(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("desk", "192.0.2.10", Some("admin"), None);
        e.kind = Kind::Rdp;
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            let e = cx.update(|_, cx| ed.read(cx).build(cx)).expect("valid");
            e.desktop.sharp_picture
        };
        assert_eq!(saved(cx), None);
        focus(&ed, Stop::Group(Group::Sharp), cx);
        cx.simulate_keystrokes("right");
        assert_eq!(saved(cx), Some(true));
        cx.simulate_keystrokes("right");
        assert_eq!(saved(cx), Some(false));
        ed.update(cx, |e, _| e.kind = Kind::Vnc);
        assert_eq!(saved(cx), None, "not for VNC");
    }

    /// PROTO-105: all or chosen monitors are picked with the keyboard and saved, for RDP only.
    #[gpui::test]
    fn rdp_monitors_are_picked_in_the_editor_and_saved(cx: &mut TestAppContext) {
        use myxterm_sessions::RdpMonitors;
        crate::rdp_view::two_monitors_for_test(cx);
        let mut e = myxterm_sessions::entry("desk", "192.0.2.10", Some("admin"), None);
        e.kind = Kind::Rdp;
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            let e = cx.update(|_, cx| ed.read(cx).build(cx)).expect("valid");
            e.desktop.monitors
        };
        let keys = cx.update(|_, cx| {
            let all = crate::rdp_view::displays(cx);
            all.into_iter().map(|d| d.key).collect::<Vec<_>>()
        });
        assert_eq!((keys.len(), saved(cx)), (2, None));
        focus(&ed, Stop::Group(Group::Monitors), cx);
        cx.simulate_keystrokes("right");
        assert_eq!(saved(cx), Some(RdpMonitors::One));
        if !myxterm_displays::SUPPORTED {
            // Linux: the choice ends there.
            cx.simulate_keystrokes("right");
            assert_eq!(saved(cx), None);
            return;
        }
        cx.simulate_keystrokes("right");
        assert_eq!(saved(cx), Some(RdpMonitors::All));
        cx.simulate_keystrokes("right");
        assert_eq!(saved(cx), Some(RdpMonitors::These(keys.clone())));
        cx.run_until_parked();
        // Tab reaches the choice and each monitor listed under it.
        let order = cx.update(|_, cx| tab_order(&ed.read(cx).shape(cx)));
        let at = |s: Stop| order.iter().position(|o| *o == s).expect("a Tab stop");
        let sound = at(Stop::Check(Check::Sound));
        for (n, stop) in [
            Stop::Group(Group::Monitors),
            Stop::Check(Check::Screen(0)),
            Stop::Check(Check::Screen(1)),
            Stop::Group(Group::Sharp),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(at(stop), sound + 1 + n);
        }
        focus(&ed, Stop::Check(Check::Screen(0)), cx);
        cx.simulate_keystrokes("space");
        let keystroke = gpui::Keystroke::parse("space").expect("key");
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        assert_eq!(saved(cx), Some(RdpMonitors::These(keys[1..].to_vec())));
        ed.update(cx, |e, _| e.kind = Kind::Vnc);
        assert_eq!(saved(cx), None, "not for VNC");
    }

    /// PROTO-107: sound is off until ticked, is saved, comes back ticked, and is for RDP only.
    #[gpui::test]
    fn rdp_sound_is_ticked_in_the_editor_and_saved(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("desk", "192.0.2.10", Some("admin"), None);
        e.kind = Kind::Rdp;
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| ed.read(cx).build(cx))
                .expect("valid")
                .desktop
        };
        assert!(!saved(cx).play_sound);
        focus(&ed, Stop::Check(Check::Sound), cx);
        cx.simulate_keystrokes("space");
        let keystroke = gpui::Keystroke::parse("space").expect("key");
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        assert!(saved(cx).play_sound);
        e.desktop = saved(cx);
        let again = cx.update(|window, cx| {
            cx.new(|cx| {
                SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
            })
        });
        assert!(again.read_with(cx, |e, _| e.play_sound));
        ed.update(cx, |e, _| e.kind = Kind::Vnc);
        assert!(!saved(cx).play_sound, "not for VNC");
    }

    /// Review MAS code R1, M7: a session of the website edition that is only looked at or renamed in the App Store edition
    /// keeps its engine: a shared folder brings it back there. A choice made in the form is saved.
    #[gpui::test]
    fn saving_a_session_keeps_the_engine_it_came_with(cx: &mut TestAppContext) {
        for saved in [None, Some(Engine::System), Some(Engine::Builtin)] {
            let mut e = myxterm_sessions::entry("web", "192.0.2.10", Some("ops"), None);
            e.ssh.engine = saved;
            let (ed, cx) = cx.add_window_view(|window, cx| {
                SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
            });
            let build =
                |cx: &mut VisualTestContext| cx.update(|_, cx| ed.read(cx).build(cx)).expect("ok");
            assert_eq!(build(cx).ssh.engine, saved);
            if !crate::edition::STORE {
                let other = match e.ssh.engine() {
                    Engine::System => Engine::Builtin,
                    Engine::Builtin => Engine::System,
                };
                ed.update(cx, |e, _| e.engine = other);
                assert_eq!(build(cx).ssh.engine, Some(other));
            }
        }
    }

    /// SSH-018: MyXterm's own X server is off by default; on it is Limited, Full only after its question; it needs our
    /// engine, takes the place of Trusted X11, and is not there on other systems.
    #[gpui::test]
    fn our_own_x_server_is_limited_until_the_question_is_answered(cx: &mut TestAppContext) {
        use myxterm_sessions::OwnXServer::{Full, Limited};
        let mut e = myxterm_sessions::entry("web", "192.0.2.10", Some("ops"), None);
        (e.ssh.x11, e.ssh.x11_trusted) = (true, true);
        e.ssh.engine = Some(Engine::Builtin);
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        ed.update(cx, |e, cx| {
            e.page = Page::Advanced;
            cx.notify();
        });
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            let s = cx.update(|_, cx| ed.read(cx).build(cx)).expect("valid").ssh;
            (s.x11_own, s.x11_trusted)
        };
        let has = |stop: Stop, cx: &mut VisualTestContext| {
            ed.read_with(cx, |e, cx| tab_order(&e.shape(cx)))
                .contains(&stop)
        };
        let press = |stop: Stop, cx: &mut VisualTestContext| {
            focus(&ed, stop, cx);
            cx.simulate_keystrokes("space");
            let keystroke = gpui::Keystroke::parse("space").expect("key");
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
            cx.run_until_parked();
        };
        assert!(!has(Check::X11Own.into(), cx), "no program beside a test");
        // The off-switch in the update data (gate R2, SHOULD 3): the editor says when it can't get here.
        assert!(ed.read_with(cx, |e, _| e.update_checks));
        ed.update(cx, |e, _| e.set_update_checks(false));
        ed.update(cx, |e, cx| {
            e.own_x_offered = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(saved(cx), (None, true), "off by default");
        press(Check::X11Own.into(), cx);
        assert_eq!(saved(cx), (Some(Limited), true), "kept for other computers");
        assert!(!has(Check::X11Trusted.into(), cx));
        press(Check::X11Full.into(), cx);
        assert_eq!(saved(cx).0, Some(Limited), "only asked");
        press(Button::X11FullNo.into(), cx);
        assert_eq!(saved(cx).0, Some(Limited));
        assert!(!has(Button::X11FullYes.into(), cx));
        press(Check::X11Full.into(), cx);
        press(Button::X11FullYes.into(), cx);
        assert_eq!(saved(cx).0, Some(Full));
        press(Check::X11Full.into(), cx);
        assert_eq!(saved(cx).0, Some(Limited), "back without a question");
        ed.update(cx, |e, _| e.engine = Engine::System);
        assert_eq!(saved(cx), (None, true), "not with system ssh");
        assert!(!has(Check::X11Own.into(), cx));
        ed.update(cx, |e, _| (e.engine, e.x11) = (Engine::Builtin, false));
        assert_eq!(saved(cx), (None, false), "not without X11 forwarding");
    }

    /// PROTO-107: a shared folder is read-only until "Allow changes" is ticked, saved for RDP only, and removed again.
    #[gpui::test]
    fn rdp_shared_folders_are_read_only_until_ticked(cx: &mut TestAppContext) {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        let mut e = myxterm_sessions::entry("desk", "192.0.2.10", Some("admin"), None);
        e.kind = Kind::Rdp;
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| ed.read(cx).build(cx))
                .expect("valid")
                .desktop
                .shared_folders
        };
        let space = |cx: &mut VisualTestContext| {
            cx.simulate_keystrokes("space");
            let keystroke = gpui::Keystroke::parse("space").expect("key");
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
            cx.run_until_parked();
        };
        assert!(saved(cx).is_empty(), "off by default");
        ed.update(cx, |e, cx| {
            e.shares.add("~");
            e.shares.add("~/Work");
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(saved(cx).iter().filter(|f| f.changes).count(), 0);
        focus(&ed, Stop::Check(Check::ShareChanges(1)), cx);
        space(cx);
        let now = saved(cx);
        assert_eq!((now[1].path.as_str(), now[1].changes), ("~/Work", true));
        let shape = ed.read_with(cx, |e, cx| tab_order(&e.shape(cx)));
        assert!(
            !shape.contains(&Stop::Check(Check::ShareChanges(0))),
            "home"
        );
        focus(&ed, Stop::Button(Button::ShareRemove(0)), cx);
        space(cx);
        assert_eq!(saved(cx), now[1..]);
        ed.update(cx, |e, _| e.kind = Kind::Vnc);
        assert!(saved(cx).is_empty(), "not for VNC");
    }

    /// Issue #471: "This account has no password" is saved for RDP only and excludes a saved credential both ways.
    #[gpui::test]
    fn a_blank_password_is_ticked_not_guessed(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("desk", "192.0.2.10", Some("lab"), None);
        e.kind = Kind::Rdp;
        let creds = vec![("c1".to_string(), "Lab".to_string())];
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), creds, window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let saved = |cx: &mut VisualTestContext| {
            let e = cx.update(|_, cx| ed.read(cx).build(cx)).expect("valid");
            (e.desktop.blank_password, e.credential)
        };
        let space = |cx: &mut VisualTestContext| {
            cx.simulate_keystrokes("space");
            let keystroke = gpui::Keystroke::parse("space").expect("key");
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
        };
        assert_eq!(saved(cx), (false, None));
        focus(&ed, Stop::Check(Check::Blank), cx);
        space(cx);
        assert_eq!(saved(cx), (true, None));
        focus(&ed, Stop::Button(Button::SignIn), cx);
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert_eq!(saved(cx), (false, Some("c1".into())));
        ed.update(cx, |e, _| e.pw_forget_armed = true);
        focus(&ed, Stop::Check(Check::Blank), cx);
        space(cx);
        assert_eq!(saved(cx), (true, None));
        cx.update(|_, cx| {
            let e = ed.read(cx);
            assert!(!e.pw_forget_armed && e.pw_change.is_none() && e.pw_notice.is_none());
        });
        ed.update(cx, |e, _| e.kind = Kind::Vnc);
        assert_eq!(saved(cx), (false, None));
    }

    /// GHSA-46cm-f6wh-mw2h: the new password is written at once, so it waits until the session's new address is saved.
    #[gpui::test]
    fn the_password_of_a_moved_session_waits_for_save(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("db", "192.0.2.10", Some("lab"), None);
        e.credential = Some("c1".into());
        let creds = vec![("c1".to_string(), "Lab".to_string())];
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), creds, window, cx)
        });
        cx.run_until_parked();
        let host = |to: &str, cx: &mut VisualTestContext| {
            let field = ed.read_with(cx, |e, _| e.host.clone());
            cx.update(|_, cx| field.update(cx, |f, cx| f.set_text(to, cx)));
        };
        let press = |cx: &mut VisualTestContext| {
            ed.update_in(cx, |e, window, cx| e.open_password_change(window, cx));
            ed.read_with(cx, |e, _| (e.pw_change.is_some(), e.pw_notice.is_some()))
        };
        host("192.0.2.66", cx);
        assert_eq!(press(cx), (false, true));
        host("192.0.2.10", cx);
        assert_eq!(press(cx), (true, false));
        // Edited while the fields are open: nothing is taken from them.
        host("192.0.2.66", cx);
        ed.update_in(cx, |e, window, cx| e.save_password(window, cx));
        ed.read_with(cx, |e, _| {
            assert!(e.pw_change.is_some() && e.pw_busy.is_none() && e.pw_notice.is_some())
        });
    }

    /// GHSA-46cm-f6wh-mw2h: with the system's ssh a session without a port takes it from ~/.ssh/config, so a written 22
    /// must not get lost.
    #[gpui::test]
    fn a_written_port_stays(cx: &mut TestAppContext) {
        for port in [None, Some(22), Some(2222)] {
            let e = myxterm_sessions::entry("db", "192.0.2.9", None, port);
            let (ed, cx) = cx.add_window_view(|window, cx| {
                SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
            });
            cx.run_until_parked();
            for kind in [Kind::Ssh, Kind::Mosh] {
                ed.update(cx, |ed, _| ed.kind = kind);
                let saved = cx.update(|_, cx| ed.read(cx).build(cx).expect("valid").port);
                assert_eq!(saved, port, "{kind:?}");
            }
        }
    }

    /// PROTO-112: the type says what the built-in client is before anyone relies on it.
    #[test]
    fn the_built_in_mosh_says_what_it_is() {
        let text = built_in_mosh();
        for word in [
            "Mosh-compatible",
            "preview",
            "ends when MyXterm closes",
            "no scrollback",
            "no log",
        ] {
            assert!(text.contains(word), "{word}: {text}");
        }
        assert!(kind_blurb(Kind::Mosh).contains("preview"));
    }

    /// A key picked on Windows has backslashes; "only letters, digits and /" kept the session from being saved.
    #[test]
    fn a_windows_key_path_doesnt_stop_a_mosh_session() {
        let mut e = myxterm_sessions::entry("m", "192.0.2.9", Some("ops"), None);
        e.kind = Kind::Mosh;
        e.identity_file = Some(r"C:\Users\ops\.ssh\id_ed25519".into());
        e.mosh.client = Some(MoshClient::BuiltIn);
        assert_eq!(check_mosh(&e), Ok(()));
        if crate::mosh_tab::CAN_START {
            e.mosh.client = Some(MoshClient::System);
            assert!(check_mosh(&e).is_err(), "mosh would split it");
            e.mosh.client = Some(MoshClient::BuiltIn);
        }
        e.host = "-oProxyCommand=x".into();
        assert!(check_mosh(&e).is_err(), "the host is still checked");
    }

    fn vnc_editor<'a>(
        cx: &'a mut TestAppContext,
        env: Option<&str>,
    ) -> (Entity<SessionEditor>, &'a mut VisualTestContext) {
        let mut e = myxterm_sessions::entry("vnc", "192.0.2.9", None, None);
        e.kind = Kind::Vnc;
        e.environment = env.map(Into::into);
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        cx.run_until_parked();
        (ed, cx)
    }

    /// TUN-101: the way in is saved with a Telnet session, and one ssh can't use is shown but never picked.
    #[gpui::test]
    fn a_telnet_session_keeps_the_ssh_session_it_goes_through(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("sw", "192.0.2.7", None, None);
        e.kind = Kind::Telnet;
        e.desktop.tunnel_via = Some("gate".into());
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        let mut proxied = tunnel_host("far", "192.0.2.3", 22);
        proxied.proxied = true;
        ed.update(cx, |ed, cx| {
            ed.set_tunnel_hosts(
                vec![tunnel_host("gate", "192.0.2.1", 22), proxied.clone()],
                cx,
            );
            let saved = ed.build(cx).expect("valid");
            assert_eq!(saved.desktop.tunnel_via.as_deref(), Some("gate"));
            assert!(ed.via_refused(&proxied) && ed.via_mark(&proxied).is_some());
            assert!(!ed.via_refused(&ed.tunnel_hosts[0]));
            ed.tunnel_via = None;
            assert_eq!(ed.build(cx).expect("valid").desktop.tunnel_via, None);
        });
    }

    fn tunnel_host(id: &str, host: &str, port: u16) -> TunnelHost {
        TunnelHost {
            id: id.into(),
            name: format!("ssh {id}"),
            via: myxterm_vnc::records::via_addr(host, port),
            proxied: false,
            jump: false,
            prod: false,
            system: false,
        }
    }

    fn set_host(ed: &Entity<SessionEditor>, host: &str, cx: &mut VisualTestContext) {
        let field = ed.read_with(cx, |e, _| e.host.clone());
        cx.update(|_, cx| field.update(cx, |t, cx| t.set_text(host, cx)));
    }

    /// Review VNC-TUNNEL-R1 B1: the editor locks Require TLS for PROD by the same path the tab uses. Through a
    /// tunnel only a loopback literal target leaves it free; the SSH server's own name and any other host lock it.
    #[gpui::test]
    fn require_tls_locks_for_prod_by_the_tunnel_path(cx: &mut TestAppContext) {
        const DIRECT: &str = "always on for PROD on a direct connection";
        const TUNNEL: &str =
            "always on for PROD unless the host is 127.0.0.1, ::1 or localhost on the SSH server";
        for prod in [false, true] {
            let (ed, cx) = vnc_editor(cx, prod.then_some("prod"));
            ed.update(cx, |e, cx| {
                e.set_tunnel_hosts(vec![tunnel_host("kvm", "kvm.lab", 22)], cx);
                // Nothing recorded for any of these identities: only PROD can lock the tick.
                e.vnc_tls_known = None;
            });
            // (via id, target) -> the PROD lock
            let cases: [(Option<&str>, &str, Option<&str>); 9] = [
                (None, "192.0.2.9", Some(DIRECT)),
                (None, "127.0.0.1", Some(DIRECT)),
                (Some("kvm"), "127.0.0.1", None),
                (Some("kvm"), "::1", None),
                (Some("kvm"), "LOCALHOST", None),
                (Some("kvm"), "KVM.lab", Some(TUNNEL)),
                (Some("kvm"), "db1.corp", Some(TUNNEL)),
                (Some("kvm"), "127.1", Some(TUNNEL)),
                // The tunnel session no longer exists: only the target can say loopback.
                (Some("gone"), "db1.corp", Some(TUNNEL)),
            ];
            for (via, target, lock) in cases {
                ed.update(cx, |e, _| e.tunnel_via = via.map(Into::into));
                set_host(&ed, target, cx);
                let got = cx.update(|_, cx| ed.read(cx).require_tls_lock(cx));
                let want = if prod { lock } else { None };
                assert_eq!(got, want, "prod {prod}, via {via:?}, {target}");
            }
            ed.update(cx, |e, _| e.tunnel_via = Some("gone".into()));
            set_host(&ed, "127.0.0.1", cx);
            let loopback = cx.update(|_, cx| ed.read(cx).vnc_path(cx));
            assert_eq!(loopback, myxterm_vnc::policy::Path::TunnelLoopback);
        }
    }

    /// Review VNC-TUNNEL-R1 §6 and M8/M9: through a tunnel in the VNC tab the security group shows, the note under
    /// the host says which part is not encrypted, and the picker marks a session with a proxy that the system's ssh would
    /// have to carry (never picked) or a PROD one.
    #[gpui::test]
    fn a_tunnel_in_the_vnc_tab_shows_security_and_says_what_is_encrypted(cx: &mut TestAppContext) {
        let (ed, cx) = vnc_editor(cx, None);
        let plain = tunnel_host("a", "198.51.100.7", 22);
        let mut proxied = tunnel_host("px", "198.51.100.8", 22);
        proxied.proxied = true;
        let mut prod = tunnel_host("pr", "198.51.100.9", 22);
        prod.prod = true;
        ed.update(cx, |e, cx| {
            e.vnc_tab_possible = true;
            e.set_tunnel_hosts(vec![plain.clone(), proxied.clone(), prod.clone()], cx);
            e.tunnel_via = Some("a".into());
        });
        assert!(
            ed.read_with(cx, |e, _| e.vnc_security_shown()),
            "Require TLS shows"
        );
        let note = |cx: &mut VisualTestContext| cx.update(|_, cx| ed.read(cx).vnc_host_note(cx));
        set_host(&ed, "127.0.0.1", cx);
        assert_eq!(note(cx), None);
        set_host(&ed, "198.51.100.7", cx);
        assert_eq!(
            note(cx).as_deref(),
            Some("Reached by name from the SSH server.")
        );
        set_host(&ed, "192.0.2.20", cx);
        assert_eq!(
            note(cx).as_deref(),
            Some(
                "From \u{201c}ssh a\u{201d} to this host the connection is not encrypted unless the server offers \
                 TLS."
            )
        );
        ed.read_with(cx, |e, _| {
            assert_eq!(e.via_mark(&plain), None);
            // PROTO-113: MyXterm's own engine goes through a proxy, the system's ssh doesn't.
            assert_eq!(e.via_mark(&proxied), None);
            assert!(!e.via_refused(&proxied));
            if !crate::edition::STORE {
                let mut proxied = proxied.clone();
                proxied.system = true;
                assert_eq!(e.via_mark(&proxied), Some("uses a proxy"));
                assert!(e.via_refused(&proxied));
            }
            assert_eq!(
                e.via_mark(&prod),
                Some("opens as PROD: its tunnel session is PROD")
            );
        });
        ed.update(cx, |e, _| e.tunnel_via = None);
        assert_eq!(note(cx), None, "direct");
    }

    /// Review VNC-TUNNEL-R1 B2: the editor's identity carries the via session's host and port (22 by default); a
    /// direct session has none; editing the via host, or picking another via, is a new identity with nothing
    /// recorded.
    #[gpui::test]
    fn the_editor_identity_carries_the_via(cx: &mut TestAppContext) {
        let (ed, cx) = vnc_editor(cx, None);
        set_host(&ed, "127.0.0.1", cx);
        let id = cx.update(|_, cx| ed.read(cx).vnc_identity(cx));
        assert_eq!(id, Some((None, "127.0.0.1".into(), 5900)), "direct");
        ed.update(cx, |e, cx| {
            e.tunnel_via = Some("a".into());
            e.set_tunnel_hosts(
                vec![
                    tunnel_host("a", "kvm-a.lab", 22),
                    tunnel_host("b", "kvm-b.lab", 2222),
                    tunnel_host("bad", "two words", 22),
                ],
                cx,
            );
        });
        let id = cx.update(|_, cx| ed.read(cx).vnc_identity(cx));
        assert_eq!(
            id,
            Some((Some("kvm-a.lab:22".into()), "127.0.0.1".into(), 5900))
        );
        // What was read for via a counts for via a only.
        let seen = crate::vnc_view::TlsKnown {
            tls: true,
            ..Default::default()
        };
        ed.update(cx, |e, _| e.vnc_tls_known = id.clone().map(|id| (id, seen)));
        assert!(cx.update(|_, cx| ed.read(cx).vnc_known(cx)).tls);
        ed.update(cx, |e, _| e.tunnel_via = Some("b".into()));
        assert!(
            !cx.update(|_, cx| ed.read(cx).vnc_known(cx)).any(),
            "another via"
        );
        ed.update(cx, |e, _| e.tunnel_via = None);
        assert!(
            !cx.update(|_, cx| ed.read(cx).vnc_known(cx)).any(),
            "direct"
        );
        // The via session's host was edited: a new identity.
        ed.update(cx, |e, cx| {
            e.tunnel_via = Some("a".into());
            e.set_tunnel_hosts(vec![tunnel_host("a", "kvm-a2.lab", 22)], cx);
            e.vnc_tls_known = id.clone().map(|id| (id, seen));
        });
        assert!(
            !cx.update(|_, cx| ed.read(cx).vnc_known(cx)).any(),
            "edited via host"
        );
        // A via that can't be keyed, or one that no longer exists: no identity, nothing looked up or forgotten.
        ed.update(cx, |e, _| e.tunnel_via = Some("gone".into()));
        assert_eq!(cx.update(|_, cx| ed.read(cx).vnc_identity(cx)), None);
        ed.update(cx, |e, cx| {
            e.set_tunnel_hosts(vec![tunnel_host("bad", "two words", 22)], cx);
            e.tunnel_via = Some("bad".into());
        });
        assert_eq!(cx.update(|_, cx| ed.read(cx).vnc_identity(cx)), None);
    }

    /// The folder is next to the session name for every type. Its list has a search; a new name can be typed.
    #[gpui::test]
    fn the_folder_is_chosen_from_a_list_or_typed(cx: &mut TestAppContext) {
        let folders = [vec!["DC-East"], vec!["DC-East", "Firewalls"], vec!["Lab"]]
            .map(|f| f.into_iter().map(str::to_string).collect::<Vec<_>>());
        let (ed, cx) = cx.add_window_view(|window, cx| {
            let here = vec!["Lab".to_string()];
            SessionEditor::new(None, here, folders.to_vec(), Vec::new(), window, cx)
        });
        cx.simulate_resize(gpui::size(px(800.0), px(600.0)));
        for kind in KINDS {
            ed.update(cx, |ed, cx| ed.set_kind(kind, cx));
            cx.run_until_parked();
            ed.read_with(cx, |ed, _| {
                let drawn = ed.rendered.borrow();
                let stops = [Field::Folder.into(), Button::Folders.into()];
                assert!(stops.iter().all(|s| drawn.contains(s)), "{kind:?}");
            });
        }
        let folder = |cx: &mut VisualTestContext| {
            ed.read_with(cx, |ed, cx| ed.text(&ed.folder, cx).to_string())
        };
        let open = |cx: &mut VisualTestContext| ed.read_with(cx, |ed, _| ed.folder_list.is_some());
        assert_eq!(folder(cx), "Lab");
        focus(&ed, Stop::Field(Field::Folder), cx);
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert!(open(cx), "Down opens the list from the field");
        cx.simulate_input("fire");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            (folder(cx).as_str(), open(cx)),
            ("DC-East/Firewalls", false)
        );
        let button = ed.read_with(cx, |e, cx| e.stop_handle(Button::Folders.into(), cx));
        assert!(cx.update(|window, _| button.expect("handle").is_focused(window)));
        // Escape closes only the list.
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert!(open(cx), "from the button, too");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(
            (folder(cx).as_str(), open(cx)),
            ("DC-East/Firewalls", false)
        );
        // The first row is the top level.
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        cx.simulate_input("no fol");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(folder(cx), "");
        // A click on its button opens it, and the next one closes it.
        for opens in [true, false, true] {
            let at = cx.debug_bounds("se-folders").expect("drawn").center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
            assert_eq!(open(cx), opens);
        }
    }

    /// End picks "Custom…" (the last chip), Tab goes to its name field, the typed name is the environment, Tab
    /// goes on to the folder and Shift+Tab comes back; Home (None) hides the field again.
    #[gpui::test]
    fn the_custom_chip_and_its_field_by_keyboard(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, None);
        let env = Stop::Group(Group::Env);
        let field = Stop::Field(Field::EnvCustom);
        focus(&ed, env, cx);
        cx.simulate_keystrokes("end");
        assert!(ed.read_with(cx, |e, _| e.env_custom));
        assert!(focused(&ed, env, cx), "arrow keys stay on the chips");
        assert_eq!(
            saved_env(&ed, cx),
            None,
            "an empty custom name is no environment"
        );
        cx.simulate_keystrokes("tab");
        assert!(focused(&ed, field, cx));
        cx.simulate_keystrokes("q a");
        assert_eq!(saved_env(&ed, cx).as_deref(), Some("qa"));
        cx.simulate_keystrokes("tab");
        assert!(focused(&ed, Stop::Field(Field::Folder), cx));
        cx.simulate_keystrokes("shift-tab");
        assert!(focused(&ed, field, cx));
        cx.simulate_keystrokes("shift-tab");
        assert!(focused(&ed, env, cx));
        cx.simulate_keystrokes("home");
        assert!(!ed.read_with(cx, |e, _| e.env_custom));
        assert_eq!(saved_env(&ed, cx), None);
        cx.simulate_keystrokes("tab");
        assert!(
            focused(&ed, Stop::Field(Field::Folder), cx),
            "no hidden field in the way"
        );
    }

    /// A session tagged with a value that has no chip (imported "qa") opens on "Custom…" with that value, and Save
    /// keeps it; "live" typed there is saved as typed and counts as PROD; a too-long name is refused.
    #[gpui::test]
    fn an_unknown_tag_opens_as_custom_and_save_keeps_what_was_typed(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, Some("qa"));
        assert!(ed.read_with(cx, |e, _| e.env_custom));
        assert_eq!(saved_env(&ed, cx).as_deref(), Some("qa"));
        let text = ed.read_with(cx, |e, _| e.env_text.clone());
        cx.update(|_, cx| text.update(cx, |t, cx| t.set_text("live", cx)));
        let saved = saved_env(&ed, cx).expect("an environment");
        assert_eq!(saved, "live");
        assert!(myxterm_sessions::is_prod_env(&saved));
        cx.update(|_, cx| text.update(cx, |t, cx| t.set_text("thirteen-char", cx)));
        let err = cx.update(|_, cx| ed.read(cx).build(cx)).unwrap_err();
        assert!(err.contains("environment"), "{err}");
    }

    /// A built-in tag in another spelling opens on its own chip, the custom field hidden, and Save keeps it as it is.
    #[gpui::test]
    fn a_builtin_spelling_opens_on_its_chip(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx, Some("PRODUCTION"));
        assert!(!ed.read_with(cx, |e, _| e.env_custom));
        assert_eq!(saved_env(&ed, cx).as_deref(), Some("PRODUCTION"));
    }
}

/// PROTO-007: the S3 form in a window.
#[cfg(test)]
mod s3_form_tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn open(cx: &mut TestAppContext) -> (Entity<SessionEditor>, &mut VisualTestContext) {
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(None, Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        ed.update(cx, |e, cx| e.set_kind(Kind::S3, cx));
        cx.run_until_parked();
        (ed, cx)
    }

    /// `server`, `port`, `region`, `bucket`, `folder` typed, then Save.
    fn save(
        ed: &Entity<SessionEditor>,
        [server, port, region, bucket, folder]: [&str; 5],
        cx: &mut VisualTestContext,
    ) -> Result<Entry, (Stop, String)> {
        ed.update(cx, |e, cx| {
            for (f, text) in [
                (&e.host, server),
                (&e.s3.port, port),
                (&e.s3.region, region),
                (&e.s3.bucket, bucket),
                (&e.s3.folder, folder),
            ] {
                f.update(cx, |f, cx| f.set_text(text, cx));
            }
        });
        ed.update(cx, |e, cx| {
            e.save(false, cx);
            match e.build(cx) {
                Ok(entry) => Ok(entry),
                Err(why) => {
                    let (at, text) = e.s3_parts(cx).unwrap_err();
                    assert_eq!((e.error.as_ref(), &why), (Some(&text), &text));
                    Err((at, text))
                }
            }
        })
    }

    /// What is wrong is said under its own control, and goes when that is typed again.
    #[gpui::test]
    fn an_error_is_shown_beside_its_field(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx);
        assert!(cx.debug_bounds("s3-field-error").is_none(), "nothing yet");
        for (typed, at) in [
            (["", "", "", "", ""], Stop::from(Field::Host)),
            (["nas/x", "", "", "", ""], Field::Host.into()),
            // The address and the choice below it disagree: neither wins silently.
            (["http://nas", "", "", "", ""], Field::Host.into()),
            (["nas:1", "2", "", "", ""], Field::Host.into()),
            (["nas", "0", "", "", ""], Field::S3Port.into()),
            (["nas", "", "eu central", "", ""], Field::S3Region.into()),
            (["nas", "", "", "No", ""], Field::S3Bucket.into()),
            (["nas", "", "", "", "a"], Field::S3Folder.into()),
        ] {
            let (stop, _) = save(&ed, typed, cx).unwrap_err();
            assert_eq!(stop, at, "{typed:?}");
            cx.run_until_parked();
            assert!(cx.debug_bounds("s3-field-error").is_some(), "{typed:?}");
        }
        save(&ed, ["nas", "", "", "", ""], cx).unwrap();
        cx.run_until_parked();
        assert!(cx.debug_bounds("s3-field-error").is_none());
    }

    #[gpui::test]
    fn a_new_session_is_never_amazon_by_leaving_a_field_empty(cx: &mut TestAppContext) {
        let (ed, cx) = open(cx);
        assert!(save(&ed, ["", "", "eu-central-1", "", ""], cx).is_err());
        let e = save(
            &ed,
            ["https://nas.example:9000/", "", "", "backups", "2026/"],
            cx,
        )
        .unwrap();
        assert_eq!((e.host.as_str(), e.port), ("nas.example", Some(9000)));
        assert_eq!(e.s3.service, S3Service::Custom);
        assert_eq!(e.s3.region, "us-east-1");
        assert_eq!(e.s3.folder.as_deref(), Some("2026"));
        // Chosen: no server, no port, a real region; what was typed for the server isn't kept.
        ed.update(cx, |e, _| e.s3.service = S3Service::Aws);
        assert_eq!(
            save(&ed, ["nas", "1", "", "", ""], cx).unwrap_err().0,
            Field::S3Region.into()
        );
        let e = save(&ed, ["nas", "1", "eu-central-1", "", ""], cx).unwrap();
        assert_eq!((e.host.as_str(), e.port), ("", None));
        assert_eq!(e.s3.service, S3Service::Aws);
        // Another type leaves nothing of S3 in the file.
        ed.update(cx, |e, cx| e.set_kind(Kind::Telnet, cx));
        let e = ed.read_with(cx, |e, cx| e.build(cx)).unwrap_or_default();
        assert!(e.s3.is_default());
    }

    /// PROD: another server, or http instead of https, is confirmed like any other change of what it reaches.
    #[test]
    fn a_prod_change_of_protection_is_shown_first() {
        let mut old = Entry {
            kind: Kind::S3,
            host: "nas.example".into(),
            environment: Some("prod".into()),
            ..Entry::default()
        };
        old.s3.service = S3Service::Custom;
        let mut new = old.clone();
        new.s3.security = S3Security::Plain;
        assert_eq!(risky_changes(&old, &new, false).len(), 1);
        new = old.clone();
        new.s3.bucket = Some("other".into());
        assert_eq!(risky_changes(&old, &new, false).len(), 1);
    }
}
